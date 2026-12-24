//! Read the filtered app-server stream for one launch. Reuse Codex's CLI summary,
//! tool pairing and effect classification at the original physical positions.

use std::{collections::BTreeSet, io, path::Path};

use crate::adapters::{
    PermissionDenial, TranscriptSummary,
    capabilities::ObservationReader,
    observations::{
        LocatedObservation, ObservationGap, ObservationSupport, PositionedInput, PositionedRecord,
        RoundObservations, read_positioned_jsonl,
    },
};
use crate::core::{
    CoverageGapReason::{self, Malformed, Uncorrelated},
    ObservationActor::{Agent, Runner},
    ObservationEvent,
    ObservationKind::{self, *},
    ObservationOrder, ObservationOutcome, ObservationSource, ObservationTimestamp,
};
use serde_json::{Value, json};

use super::{observations, transcript};

mod blocking;
mod delivery;
mod review;
#[cfg(test)]
mod tests;

#[derive(Debug, Default)]
pub(crate) struct Audit {
    pub review: Option<review::Review>,
    pub records: Vec<super::questions::Record>,
    pub waited: std::time::Duration,
    pub overlap: std::time::Duration,
}

pub(crate) fn audit(path: &Path, attempt: &str, round: u32) -> anyhow::Result<Audit> {
    Projection::load(path)?.validate(attempt, round)
}

/// Return confirmed waiting time and overlapping work for this attempt only.
pub(crate) fn partial_responder_time(
    path: &Path,
    attempt: &str,
    round: u32,
    ended_ms: i64,
) -> (std::time::Duration, std::time::Duration) {
    let Ok(capture) = Projection::load(path) else {
        return Default::default();
    };
    if capture.extra.capture_identity != Some((attempt.into(), round)) {
        return Default::default();
    }
    let (waited, overlap) = capture.deliveries.timing();
    // A proposal review starts after Codex has ended its turn. The entire
    // consultation is a wait, even when dispatch stops before the verdict.
    let review = match (capture.review, capture.review_started_ms) {
        (Some(review), _) => std::time::Duration::from_millis(review.record.responder_ms),
        (None, Some(started)) => elapsed(started, ended_ms),
        (None, None) => std::time::Duration::ZERO,
    };
    (
        waited.saturating_add(review),
        overlap.saturating_add(capture.deliveries.open_time(ended_ms)),
    )
}

fn elapsed(started: i64, ended_ms: i64) -> std::time::Duration {
    std::time::Duration::from_millis(u64::try_from(ended_ms.saturating_sub(started)).unwrap_or(0))
}

const KINDS: &[ObservationKind] = &[
    AssistantMessage,
    ToolCall,
    ToolResult,
    TurnEnd,
    Question,
    Reply,
    Wait,
    PlanPresented,
    PlanApproved,
    ModeChange,
];

pub(crate) fn support() -> ObservationSupport {
    ObservationSupport {
        kinds: KINDS.iter().copied().collect(),
        owners: KINDS
            .iter()
            .map(|&kind| (kind, "codex-app-server".into()))
            .collect(),
        action_reader: Some(ObservationReader::CodexItems),
        requires_terminal: true,
        ..Default::default()
    }
}

pub(crate) fn summary(path: &Path) -> io::Result<TranscriptSummary> {
    let capture = Projection::load(path)?;
    let records = capture
        .actions
        .records
        .into_iter()
        .map(|r| Value::Object(r.object))
        .collect::<Vec<_>>();
    // Thread totals are cumulative. The last snapshot survives a failed or truncated turn.
    let mut summary = transcript::summarize(&records, capture.usage.as_ref());
    summary.duration_ms = capture.duration_ms;
    if let Some(review) = capture.review {
        summary.final_text = Some(review.proposal);
    }
    Ok(summary)
}

pub(crate) fn denials(path: &Path) -> io::Result<Vec<PermissionDenial>> {
    let mut observed = Projection::load(path)?.denials;
    reconcile(&mut observed, path)?;
    Ok(observed)
}

fn router_denial(line: &str) -> Option<PermissionDenial> {
    static COLORS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap());
    let line = COLORS.replace_all(line, "");
    if let Some(denial) = transcript::parse_permission_denial_line(&line) {
        return Some(denial);
    }
    // The app server may omit both the command and the reason's last period.
    let (_, reason) = line.split_once(
        " ERROR codex_core::tools::router: error=Command blocked by PreToolUse hook: ",
    )?;
    let tool = reason
        .strip_prefix("eval guard: blocked ")?
        .split_whitespace()
        .next()?;
    Some(transcript::permission_denial(tool, reason, None))
}

/// Pair occurrences one for one, keeping command details available only on stderr.
pub(crate) fn reconcile(observed: &mut Vec<PermissionDenial>, path: &Path) -> io::Result<()> {
    let stderr = transcript::read_denials(path, router_denial)?;
    fn period(s: &str) -> &str {
        s.trim_end_matches('.')
    }
    let mut hooks = std::mem::take(observed);
    for denial in stderr {
        if let Some(index) = hooks.iter().position(|h| {
            h.tool == denial.tool
                && h.reason.as_deref().map(period) == denial.reason.as_deref().map(period)
        }) {
            hooks.remove(index);
        }
        observed.push(denial);
    }
    observed.append(&mut hooks);
    Ok(())
}

pub(crate) fn read(input: &PositionedInput, round: u32) -> RoundObservations {
    let mut capture = Projection::new(input, Some(round));
    let mut output = observations::read_projected(&capture.actions, round);
    if capture.interrupted
        && let Some(last) = output.events.last_mut()
        && last.event.kind == TurnEnd
    {
        last.event.outcome = Some(ObservationOutcome::Interrupted);
    }
    output.capture_identity = capture.extra.capture_identity;
    output.events.append(&mut capture.extra.events);
    output.events.sort_by_key(|item| item.event.line);
    let mut records = input.records.iter().peekable();
    for entry in &mut output.events {
        while records
            .peek()
            .is_some_and(|r| Some(r.line) < entry.event.line)
        {
            records.next();
        }
        if let Some(row) = records.peek().filter(|r| Some(r.line) == entry.event.line) {
            let params = &row.object["params"];
            entry.event.timestamp = params["completedAtMs"]
                .as_i64()
                .or_else(|| params["startedAtMs"].as_i64())
                .or_else(|| row.object.get("emittedAtMs")?.as_i64())
                .map(|ms| ObservationTimestamp::Number(ms.into()));
        }
    }
    for (kind, gap) in capture.extra.gaps {
        output.add_gap(kind, gap);
    }
    output.action_input = Some(capture.actions);
    output
}

struct Projection {
    actions: PositionedInput,
    extra: RoundObservations,
    denials: Vec<PermissionDenial>,
    thread: Option<String>,
    thread_cwd: Option<String>,
    turn: Option<String>,
    usage: Option<Value>,
    duration_ms: Option<i64>,
    ended: bool,
    planning: bool,
    review: Option<review::Review>,
    review_started_ms: Option<i64>,
    interrupted: bool,
    requests: BTreeSet<String>,
    deliveries: delivery::Deliveries,
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

impl Projection {
    fn load(path: &Path) -> io::Result<Self> {
        let input = read_positioned_jsonl(path);
        let projection = Self::new(&input, None);
        if projection.thread.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "missing Codex app-server capture header",
            ));
        }
        Ok(projection)
    }

    fn new(input: &PositionedInput, round: Option<u32>) -> Self {
        let mut capture = Self {
            actions: PositionedInput {
                records: Vec::new(),
                gap: input.gap,
                next_line: input.next_line,
            },
            extra: RoundObservations::default(),
            denials: Vec::new(),
            thread: None,
            thread_cwd: None,
            turn: None,
            usage: None,
            duration_ms: None,
            ended: false,
            planning: false,
            review: None,
            review_started_ms: None,
            interrupted: false,
            requests: BTreeSet::new(),
            deliveries: delivery::Deliveries::default(),
        };
        // A review can only be the last record. Finalize question delivery
        // before deciding whether the review can authorize implementation.
        let (events, review) = match input.records.split_last() {
            Some((last, events))
                if last.object.get("method").and_then(text) == Some("evalMagic/planReview") =>
            {
                (events, Some(last))
            }
            _ => (input.records.as_slice(), None),
        };
        // A responder start immediately after the terminal belongs to
        // proposal review. In-turn starts belong to questions.
        let (events, start) = match events.split_last() {
            Some((last, preceding))
                if last.object.get("method").and_then(text)
                    == Some("evalMagic/responderStarted")
                    && preceding
                        .last()
                        .and_then(|r| r.object.get("method"))
                        .and_then(text)
                        == Some("turn/completed") =>
            {
                (preceding, Some(last))
            }
            _ => (events, None),
        };
        for row in events {
            if let Err(reason) = capture.consume(row, round) {
                capture.gap(KINDS, reason, row.line);
                break;
            }
        }
        capture.finish_deliveries();
        if let Err(reason) = capture.review_plan(start, review) {
            let line = review
                .or(start)
                .map_or_else(|| input.next_line.unwrap_or(1), |r| r.line);
            capture.gap(KINDS, reason, line);
        }
        capture
    }

    fn gap(&mut self, kinds: &[ObservationKind], reason: CoverageGapReason, line: u32) {
        for &kind in kinds {
            self.extra.add_gap(
                kind,
                ObservationGap {
                    reason,
                    line: Some(line),
                    block: None,
                },
            );
        }
    }

    fn project(&mut self, line: u32, mut value: Value) {
        let fields = value.as_object_mut().expect("projected object");
        if let Some(id) = &self.thread {
            fields.insert("thread_id".into(), json!(id));
        }
        if let Some(id) = &self.turn {
            fields.insert("turn_id".into(), json!(id));
        }
        self.actions.records.push(PositionedRecord {
            line,
            object: std::mem::take(fields),
        });
    }

    fn event(
        &mut self,
        line: u32,
        kind: ObservationKind,
        id: Option<&str>,
    ) -> &mut ObservationEvent {
        let round = self
            .extra
            .capture_identity
            .as_ref()
            .expect("validated capture")
            .1;
        let mut event = ObservationEvent::new(round, ObservationSource::Transcript, kind, Agent);
        event.order = ObservationOrder::Known;
        event.line = Some(line);
        event.session_id = self.thread.clone();
        event.turn_id = self.turn.clone();
        event.source_id = id.map(str::to_owned);
        self.extra.events.push(LocatedObservation {
            event,
            summary_index: None,
        });
        &mut self.extra.events.last_mut().unwrap().event
    }

    fn consume(
        &mut self,
        row: &PositionedRecord,
        expected: Option<u32>,
    ) -> Result<(), CoverageGapReason> {
        let line = row.line;
        let method = row.object.get("method").and_then(text).ok_or(Malformed)?;
        let p = row.object.get("params").ok_or(Malformed)?;
        if self.thread.is_none() {
            let round = p["round"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&n| n > 0)
                .ok_or(Malformed)?;
            let attempt = text(&p["attemptId"]).ok_or(Malformed)?;
            self.extra.capture_identity = Some((attempt.into(), round));
            if method != "thread/started" || expected.is_some_and(|r| r != round) {
                return Err(Uncorrelated);
            }
            self.planning = p["mode"] == "plan";
            self.thread = Some(text(&p["thread"]["id"]).ok_or(Malformed)?.into());
            self.thread_cwd = text(&p["thread"]["cwd"])
                .filter(|cwd| Path::new(cwd).is_absolute())
                .map(str::to_owned);
            self.project(line, json!({"type":"thread.started"}));
            return Ok(());
        }
        if self.thread.as_deref() != text(&p["threadId"]) {
            return Err(Uncorrelated);
        }
        if self.ended {
            return Err(Uncorrelated);
        }
        if method == "turn/started" {
            if self.turn.is_some() {
                return Err(Uncorrelated);
            }
            self.turn = Some(text(&p["turn"]["id"]).ok_or(Malformed)?.into());
            self.project(line, json!({"type":"turn.started"}));
            return Ok(());
        }
        if method == "thread/settings/updated" {
            let Some(mode @ ("plan" | "default")) =
                text(&p["threadSettings"]["collaborationMode"]["mode"])
            else {
                self.gap(&[ModeChange], Malformed, line);
                return Ok(());
            };
            let event = self.event(line, ModeChange, None);
            event.mode = Some(mode.into());
            event.actor = Runner;
            return Ok(());
        }
        // Session hooks carry no turn ID and can precede turn start.
        if matches!(method, "hook/started" | "hook/completed") && p["turnId"].is_null() {
            return Ok(());
        }
        let reported = if method == "turn/completed" {
            &p["turn"]["id"]
        } else {
            &p["turnId"]
        };
        if self.turn.is_none()
            || (text(reported) != self.turn.as_deref()
                && !(method == "serverRequest/resolved" && reported.is_null()))
        {
            return Err(Uncorrelated);
        }
        match method {
            "turn/completed" => {
                let terminal = match text(&p["turn"]["status"]) {
                    Some("completed") => json!({"type":"turn.completed"}),
                    Some(status @ ("failed" | "interrupted")) => {
                        self.interrupted = status == "interrupted";
                        self.gap(KINDS, CoverageGapReason::Interrupted, line);
                        json!({"type":"turn.failed"})
                    }
                    _ => return Err(Malformed),
                };
                self.duration_ms = p["turn"]["durationMs"].as_i64().filter(|&ms| ms >= 0);
                self.ended = true;
                self.project(line, terminal);
            }
            "thread/tokenUsage/updated" => {
                let total = &p["tokenUsage"]["total"];
                self.usage = total.is_object().then(|| {
                    json!({
                        "input_tokens":total["inputTokens"],"output_tokens":total["outputTokens"],
                        "cached_input_tokens":total["cachedInputTokens"]
                    })
                });
            }
            "item/started" | "item/completed" => {
                self.item(line, &p["item"], method == "item/completed")?
            }
            "hook/completed" => self.hook(&p["run"]),
            "hook/started" => {}
            _ => self.delivery(row, method, p)?,
        }
        Ok(())
    }

    fn hook(&mut self, run: &Value) {
        if run["status"] != "blocked" || run["eventName"] != "preToolUse" {
            return;
        }
        if let Some(reason) = run["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| entry["kind"] == "feedback")
            .find_map(|e| text(&e["text"]))
        {
            let tool = reason
                .strip_prefix("eval guard: blocked ")
                .and_then(|rest| rest.split_whitespace().next())
                .unwrap_or("PreToolUse");
            self.denials
                .push(transcript::permission_denial(tool, reason, None));
        }
    }

    fn questions(
        &mut self,
        line: u32,
        id: &str,
        questions: &Value,
        rpc: Option<&Value>,
        phase: Option<&str>,
    ) -> Result<(), CoverageGapReason> {
        let Some(group) = questions.as_array().filter(|v| !v.is_empty()) else {
            self.gap(&[Question], Malformed, line);
            return Ok(());
        };
        if !self.requests.insert(id.into()) {
            return Err(Uncorrelated);
        }
        for question in group {
            let key = if rpc.is_some() { "question" } else { "title" };
            let Some(title) = text(&question[key]) else {
                self.gap(&[Question], Malformed, line);
                continue;
            };
            let event = self.event(line, Question, Some(id));
            event.call_id = Some(id.into());
            event.interaction_id = Some(id.into());
            event.text = Some(title.into());
            event.phase = phase.map(str::to_owned);
            if let Some(request) = rpc {
                event.name = Some(format!("item/tool/requestUserInput {request}"));
                event.source_id = text(&question["id"]).map(str::to_owned);
            }
        }
        Ok(())
    }

    fn item(&mut self, line: u32, item: &Value, completed: bool) -> Result<(), CoverageGapReason> {
        let kind = text(&item["type"]).ok_or(Malformed)?;
        let id = text(&item["id"]).ok_or(Malformed)?;
        let stage = if completed {
            "item.completed"
        } else {
            "item.started"
        };
        let name = match kind {
            "userMessage" if completed => {
                if self.deliveries.echo(line, item).is_none() {
                    self.gap(&[Reply], Uncorrelated, line);
                }
                return Ok(());
            }
            "agentMessage" if completed => {
                if item["delivery"] == "async"
                    && !item["questions"].is_null()
                    && item["questions"] != json!([])
                {
                    self.questions(line, id, &item["questions"], None, text(&item["phase"]))?;
                }
                "agent_message"
            }
            "sleep" if !completed => {
                if let Some(ms) = item["durationMs"].as_u64() {
                    let event = self.event(line, Wait, Some(id));
                    event.name = Some("sleep".into());
                    event.text = Some(format!("Requested {ms} ms"));
                } else {
                    self.gap(&[Wait], Malformed, line);
                }
                return Ok(());
            }
            "plan" if completed => {
                if let Some(plan) = text(&item["text"]) {
                    let event = self.event(line, PlanPresented, Some(id));
                    event.plan_id = Some(id.into());
                    event.text = Some(plan.into());
                } else {
                    self.gap(&[PlanPresented], Malformed, line);
                }
                return Ok(());
            }
            "agentMessage" | "sleep" | "plan" | "userMessage" | "reasoning"
            | "contextCompaction" => return Ok(()),
            "commandExecution" => "command_execution",
            "fileChange" => "file_change",
            "webSearch" => "web_search",
            "mcpToolCall" => "mcp_tool_call",
            "dynamicToolCall" => "dynamic_tool_call",
            "collabAgentToolCall" => "collab_agent_tool_call",
            "imageView" => "image_view",
            "imageGeneration" => "image_generation",
            _ => return Err(Malformed),
        };
        let mut projected = item.clone();
        let fields = projected.as_object_mut().ok_or(Malformed)?;
        fields.insert("type".into(), json!(name));
        // A dynamic tool can finish normally and still report a failed operation.
        if completed && kind == "dynamicToolCall" && item["success"].as_bool() == Some(false) {
            fields.insert("status".into(), json!("failed"));
        }
        // File changes carry paths relative to the thread's workspace. Commands can run
        // elsewhere and must supply their own working directory.
        if kind == "fileChange"
            && item["cwd"].is_null()
            && let Some(cwd) = &self.thread_cwd
        {
            fields.insert("cwd".into(), json!(cwd));
        }
        for (wire, key) in [
            ("aggregatedOutput", "aggregated_output"),
            ("exitCode", "exit_code"),
        ] {
            if let Some(value) = fields.remove(wire) {
                fields.insert(key.into(), value);
            }
        }
        if let Some(changes) = fields.get_mut("changes").and_then(Value::as_array_mut) {
            for change in changes {
                if change["kind"].is_object() {
                    if let Some(path) = change["kind"]
                        .get("move_path")
                        .or_else(|| change["kind"].get("movePath"))
                        .filter(|p| !p.is_null())
                    {
                        change["move_path"] = path.clone();
                    }
                    change["kind"] = change["kind"]["type"].take();
                }
            }
        }
        self.project(line, json!({"type":stage,"item":projected}));
        Ok(())
    }
}
