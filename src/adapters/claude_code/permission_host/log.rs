//! The decision log: one JSON line per request and one per decision.
//!
//! It is the host's only state. Claude Code starts the host again when it exits during a session,
//! and a resumed round starts another, so what earlier hosts granted has to come from here. The
//! runner reads the same file after each round, through [`read`].

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::PermissionHostError;
use super::policy::{PLAN_TOOL, PermissionRequest, users_words};
use crate::adapters::interaction::{Decision, DecisionReason, History, Outcome, ResponderNote};
use crate::sandbox::now_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Behavior {
    Allow,
    Deny,
}

/// One line of the log. `tool_use_id` joins a request to its decision and both to the transcript.
/// It is absent only when the request carried none.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
enum LogRecord {
    Request {
        #[serde(with = "iso_time")]
        timestamp: i64,
        round: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_use_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool: Option<String>,
        /// The names of the input's fields, sorted.
        input_keys: Vec<String>,
        /// The whole input, for questions and plans only. Another tool's input can hold file
        /// contents or secrets, so only its field names are kept.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<Value>,
    },
    Decision {
        #[serde(with = "iso_time")]
        timestamp: i64,
        round: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_use_id: Option<String>,
        behavior: Behavior,
        reason: DecisionReason,
        /// What the agent was told: the reply to a question or the text of a denial. Absent for
        /// an approval, which carries no text of the host's own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// How the responder came to the decision. Absent when it was not asked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        responder: Option<ResponderNote>,
    },
}

/// Unix milliseconds, written as an ISO 8601 time.
mod iso_time {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    use crate::sandbox::install::iso_millis;

    pub(super) fn serialize<S: Serializer>(ms: &i64, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&iso_millis(*ms))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
        chrono::DateTime::parse_from_rfc3339(&String::deserialize(deserializer)?)
            .map(|time| time.timestamp_millis())
            .map_err(D::Error::custom)
    }
}

/// One request the host received, with its decision if it got that far. Times are Unix
/// milliseconds.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Exchange {
    pub(crate) round: u32,
    pub(crate) requested_ms: i64,
    pub(crate) tool_use_id: Option<String>,
    pub(crate) tool: Option<String>,
    /// Kept for questions and plans only.
    pub(crate) input: Option<Value>,
    pub(crate) decision: Option<LoggedDecision>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LoggedDecision {
    pub(crate) decided_ms: i64,
    pub(crate) reason: DecisionReason,
    /// What the agent was told. Absent for an approval.
    pub(crate) message: Option<String>,
    pub(crate) responder: Option<ResponderNote>,
}

impl Exchange {
    /// The plan that was presented, if this was one.
    pub(crate) fn plan(&self) -> Option<&str> {
        if self.tool.as_deref() != Some(PLAN_TOOL) {
            return None;
        }
        self.input.as_ref()?.get("plan")?.as_str()
    }
}

impl LoggedDecision {
    /// What the user said to the agent: an answer or the feedback on a plan.
    pub(crate) fn users_words(&self) -> Option<&str> {
        users_words(self.reason, self.message.as_deref())
    }
}

/// An open log and what the decisions in it used up.
#[derive(Debug)]
pub(crate) struct DecisionLog {
    path: PathBuf,
    pub(super) file: File,
    history: History,
}

impl DecisionLog {
    /// Open the log at `path`, creating it if needed, and take up where its last decision left
    /// off. A log that cannot be read back in full is an error: guessing what it granted could
    /// grant it again.
    pub(crate) fn open(path: &Path) -> Result<Self, PermissionHostError> {
        let failed = |source| PermissionHostError::Log {
            path: path.to_path_buf(),
            source,
        };
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(failed)?;
        Ok(Self {
            path: path.to_path_buf(),
            file,
            history: replay(&read(path)?),
        })
    }

    pub(super) fn history(&self) -> &History {
        &self.history
    }

    pub(super) fn record_request(
        &mut self,
        round: u32,
        request: &PermissionRequest,
    ) -> Result<(), PermissionHostError> {
        let mut input_keys: Vec<String> = request
            .input
            .as_object()
            .map(|input| input.keys().cloned().collect())
            .unwrap_or_default();
        input_keys.sort();
        self.append(&LogRecord::Request {
            timestamp: now_ms(),
            round,
            tool_use_id: request.tool_use_id.clone(),
            tool: request.tool.clone(),
            input_keys,
            input: request.is_interactive().then(|| request.input.clone()),
        })
    }

    pub(super) fn record_decision(
        &mut self,
        round: u32,
        request: &PermissionRequest,
        decision: &Decision,
    ) -> Result<(), PermissionHostError> {
        let behavior = match &decision.outcome {
            Outcome::Answer(_) | Outcome::Approve => Behavior::Allow,
            Outcome::Revise(_) | Outcome::Decline => Behavior::Deny,
        };
        let message = request.message(&decision.outcome);
        self.append(&LogRecord::Decision {
            timestamp: now_ms(),
            round,
            tool_use_id: request.tool_use_id.clone(),
            behavior,
            reason: decision.reason,
            message: message.clone(),
            responder: decision.responder.clone(),
        })?;
        self.history.record(
            round,
            request.tool_use_id.as_deref(),
            decision.reason,
            users_words(decision.reason, message.as_deref()),
            decision.responder.is_some(),
        );
        Ok(())
    }

    fn append(&mut self, record: &LogRecord) -> Result<(), PermissionHostError> {
        serde_json::to_vec(record)
            .map_err(io::Error::from)
            .and_then(|mut line| {
                line.push(b'\n');
                self.file.write_all(&line)
            })
            .map_err(|source| PermissionHostError::Log {
                path: self.path.clone(),
                source,
            })
    }
}

/// Every request in the log at `path`, in order. The host answers one at a time, so a decision
/// belongs to the request before it.
pub(crate) fn read(path: &Path) -> Result<Vec<Exchange>, PermissionHostError> {
    let contents = fs::read_to_string(path).map_err(|source| PermissionHostError::Log {
        path: path.to_path_buf(),
        source,
    })?;
    if !contents.is_empty() && !contents.ends_with('\n') {
        return Err(PermissionHostError::IncompleteLog {
            path: path.to_path_buf(),
        });
    }
    let mut exchanges: Vec<Exchange> = Vec::new();
    for (index, line) in contents.lines().enumerate() {
        let line_number = index + 1;
        let record =
            serde_json::from_str(line).map_err(|source| PermissionHostError::CorruptLog {
                path: path.to_path_buf(),
                line: line_number,
                source,
            })?;
        match record {
            LogRecord::Request {
                timestamp,
                round,
                tool_use_id,
                tool,
                input,
                ..
            } => exchanges.push(Exchange {
                round,
                requested_ms: timestamp,
                tool_use_id,
                tool,
                input,
                decision: None,
            }),
            LogRecord::Decision {
                timestamp,
                round,
                tool_use_id,
                reason,
                message,
                responder,
                ..
            } => {
                let request = exchanges
                    .last_mut()
                    .filter(|request| {
                        request.decision.is_none()
                            && request.round == round
                            && request.tool_use_id == tool_use_id
                    })
                    .ok_or(PermissionHostError::UnmatchedDecision {
                        path: path.to_path_buf(),
                        line: line_number,
                    })?;
                request.decision = Some(LoggedDecision {
                    decided_ms: timestamp,
                    reason,
                    message,
                    responder,
                });
            }
        }
    }
    Ok(exchanges)
}

/// Rebuild what the logged decisions used up.
fn replay(exchanges: &[Exchange]) -> History {
    let mut history = History::default();
    for exchange in exchanges {
        if let Some(decision) = &exchange.decision {
            history.record(
                exchange.round,
                exchange.tool_use_id.as_deref(),
                decision.reason,
                decision.users_words(),
                decision.responder.is_some(),
            );
        }
    }
    history
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::TempDir;

    use super::super::policy::{HostPolicy, decide};
    use super::*;
    use crate::adapters::interaction::{Ask, Step};
    use crate::core::ResponderStopCause;

    fn revise_once() -> HostPolicy {
        serde_json::from_value(json!({
            "interaction": {
                "answers": [{"reply": "French."}, {"reply": "Formal."}],
                "plan": {"type": "revise_once", "feedback": "Add a second line."}
            },
            "act_mode": "bypassPermissions",
            "round": 1
        }))
        .unwrap()
    }

    fn request(id: &str, tool: &str, input: Value) -> PermissionRequest {
        PermissionRequest::from_arguments(
            &json!({"tool_name": tool, "input": input, "tool_use_id": id}),
        )
    }

    fn question(id: &str) -> PermissionRequest {
        request(
            id,
            "AskUserQuestion",
            json!({"questions": [{"question": "Which one?"}]}),
        )
    }

    fn plan(id: &str) -> PermissionRequest {
        request(id, "ExitPlanMode", json!({"plan": "1. Write hello.py"}))
    }

    /// Log and decide one request the way the host does.
    fn handle(log: &mut DecisionLog, request: &PermissionRequest) -> DecisionReason {
        log.record_request(1, request).unwrap();
        let Step::Decided(decision) = decide(&revise_once(), &log.history, request) else {
            panic!("this policy has no responder");
        };
        log.record_decision(1, request, &decision).unwrap();
        decision.reason
    }

    /// The log's lines, with each timestamp checked and removed.
    fn lines(path: &Path) -> Vec<Value> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| {
                let mut record: Value = serde_json::from_str(line).unwrap();
                let timestamp = record.as_object_mut().unwrap().remove("timestamp").unwrap();
                chrono::DateTime::parse_from_rfc3339(timestamp.as_str().unwrap()).unwrap();
                record
            })
            .collect()
    }

    #[test]
    fn a_question_and_a_plan_are_logged_in_full_with_their_decisions() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("decisions.jsonl");
        let mut log = DecisionLog::open(&path).unwrap();
        handle(&mut log, &question("q1"));
        handle(&mut log, &plan("p1"));
        handle(&mut log, &plan("p2"));

        assert_eq!(
            lines(&path),
            [
                json!({"event": "request", "round": 1, "tool_use_id": "q1", "tool": "AskUserQuestion",
                    "input_keys": ["questions"], "input": {"questions": [{"question": "Which one?"}]}}),
                json!({"event": "decision", "round": 1, "tool_use_id": "q1", "behavior": "allow",
                    "reason": "scripted_answer", "message": "French."}),
                json!({"event": "request", "round": 1, "tool_use_id": "p1", "tool": "ExitPlanMode",
                    "input_keys": ["plan"], "input": {"plan": "1. Write hello.py"}}),
                json!({"event": "decision", "round": 1, "tool_use_id": "p1", "behavior": "deny",
                    "reason": "plan_revision_requested", "message": "The user has not approved this plan and asked for a revision: Add a second line."}),
                json!({"event": "request", "round": 1, "tool_use_id": "p2", "tool": "ExitPlanMode",
                    "input_keys": ["plan"], "input": {"plan": "1. Write hello.py"}}),
                json!({"event": "decision", "round": 1, "tool_use_id": "p2", "behavior": "allow",
                    "reason": "plan_approved"}),
            ]
        );
    }

    #[test]
    fn another_tools_input_is_logged_by_field_name_only() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("decisions.jsonl");
        let mut log = DecisionLog::open(&path).unwrap();
        handle(
            &mut log,
            &request(
                "w1",
                "Write",
                json!({"file_path": "/secret/path", "content": "secret text"}),
            ),
        );

        assert_eq!(
            lines(&path)[0],
            json!({"event": "request", "round": 1, "tool_use_id": "w1", "tool": "Write",
                "input_keys": ["content", "file_path"]})
        );
        assert!(!fs::read_to_string(&path).unwrap().contains("secret"));
    }

    #[test]
    fn a_request_without_an_id_or_tool_is_still_logged() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("decisions.jsonl");
        let mut log = DecisionLog::open(&path).unwrap();
        handle(&mut log, &PermissionRequest::from_arguments(&Value::Null));

        assert_eq!(
            lines(&path),
            [
                json!({"event": "request", "round": 1, "input_keys": []}),
                json!({"event": "decision", "round": 1, "behavior": "deny", "reason": "malformed_request",
                    "message": "The user denied permission for this tool call."}),
            ]
        );
    }

    /// Claude Code restarts a host that exits, so a second host must not ask for a second revision
    /// or hand out the same answer again.
    #[test]
    fn a_reopened_log_restores_what_was_used_and_decided() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("decisions.jsonl");
        let mut first = DecisionLog::open(&path).unwrap();
        assert_eq!(
            handle(&mut first, &question("q1")),
            DecisionReason::ScriptedAnswer
        );
        assert_eq!(
            handle(&mut first, &plan("p1")),
            DecisionReason::PlanRevisionRequested
        );
        drop(first);

        let mut second = DecisionLog::open(&path).unwrap();
        assert_eq!(
            handle(&mut second, &question("q1")),
            DecisionReason::DuplicateRequest
        );
        assert_eq!(
            handle(&mut second, &plan("p2")),
            DecisionReason::PlanApproved
        );
        handle(&mut second, &question("q2"));
        assert_eq!(lines(&path).last().unwrap()["message"], "Formal.");
        assert_eq!(lines(&path).len(), 10, "the first host's lines are kept");
    }

    #[test]
    fn replay_of_a_saved_revision_keeps_only_the_feedback_in_the_responder_prompt() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("decisions.jsonl");
        let request = json!({
            "event": "request", "timestamp": "2026-01-01T00:00:00Z", "round": 1,
            "tool_use_id": "p1", "tool": "ExitPlanMode",
            "input_keys": ["plan"], "input": {"plan": "Write a greeting."}
        });
        let decision = json!({
            "event": "decision", "timestamp": "2026-01-01T00:00:01Z", "round": 1,
            "tool_use_id": "p1", "behavior": "deny", "reason": "plan_revision_requested",
            "message": "The user has not approved this plan and asked for a revision:   Add tests.",
            "responder": {"capture": "turn-1-request-1"}
        });
        fs::write(&path, format!("{request}\n{decision}\n")).unwrap();

        let log = DecisionLog::open(&path).unwrap();
        let next = log.history().consult(1, Ask::Plan("Add a test.".into()));
        assert_eq!(next.said_this_round, ["Add tests."]);
        assert_eq!(next.capture, "turn-1-request-2");
    }

    /// A host that stopped before deciding leaves the request open, which is how a lost decision
    /// is found later. The request is not decided, so the same ID can still be answered.
    #[test]
    fn a_request_without_a_decision_uses_nothing_up() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("decisions.jsonl");
        let mut first = DecisionLog::open(&path).unwrap();
        first.record_request(1, &plan("p1")).unwrap();
        drop(first);

        let mut second = DecisionLog::open(&path).unwrap();
        assert_eq!(
            handle(&mut second, &plan("p1")),
            DecisionReason::PlanRevisionRequested
        );
    }

    #[test]
    fn a_log_that_cannot_be_read_back_in_full_is_an_error_naming_the_line() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("decisions.jsonl");
        let mut log = DecisionLog::open(&path).unwrap();
        handle(&mut log, &plan("p1"));
        let intact = fs::read_to_string(&path).unwrap();

        for (contents, expected) in [
            (format!("{intact}not json\n"), "decisions.jsonl:3"),
            (
                format!("{intact}{{\"event\":\"other\"}}\n"),
                "decisions.jsonl:3",
            ),
            (
                format!(
                    "{}\n",
                    json!({"event": "request", "timestamp": "today", "round": 1, "input_keys": []})
                ),
                "decisions.jsonl:1",
            ),
            (
                format!("{intact}{}\n", intact.lines().last().unwrap()),
                "decisions.jsonl:3",
            ),
            (intact.trim_end().to_string(), "incomplete"),
        ] {
            fs::write(&path, &contents).unwrap();
            let error = DecisionLog::open(&path).unwrap_err().to_string();
            assert!(
                error.contains(expected),
                "expected {expected:?} in {error:?}"
            );
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                contents,
                "a damaged log is left as it was"
            );
        }
    }

    #[test]
    fn a_log_in_a_missing_directory_is_an_error_naming_the_path() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("missing").join("decisions.jsonl");

        let error = DecisionLog::open(&path).unwrap_err().to_string();
        assert!(error.contains(&path.display().to_string()), "{error}");
    }

    /// What the responder said has to survive a restart too: the next consultation shows it, and a
    /// responder that failed is not asked again.
    #[test]
    fn a_consultation_reads_back_as_it_was_logged() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("decisions.jsonl");
        let mut log = DecisionLog::open(&path).unwrap();
        let note = |capture: &str, cause| ResponderNote {
            capture: capture.into(),
            cause,
            rationale: Some("because".into()),
        };
        let decisions = [
            Decision {
                reason: DecisionReason::ResponderAnswer,
                outcome: Outcome::Answer("French.".into()),
                responder: Some(note("turn-2-request-1", None)),
            },
            Decision {
                reason: DecisionReason::ResponderCannotAnswer,
                outcome: Outcome::Decline,
                responder: Some(note("turn-2-request-2", Some(ResponderStopCause::Declined))),
            },
        ];
        for (id, decision) in ["q1", "q2"].iter().zip(&decisions) {
            log.record_request(2, &question(id)).unwrap();
            log.record_decision(2, &question(id), decision).unwrap();
        }

        let exchanges = read(&path).unwrap();
        assert_eq!(
            exchanges
                .iter()
                .map(|exchange| (exchange.round, exchange.decision.as_ref().unwrap()))
                .map(|(round, decision)| (round, decision.reason, decision.responder.clone()))
                .collect::<Vec<_>>(),
            [
                (2, decisions[0].reason, decisions[0].responder.clone()),
                (2, decisions[1].reason, decisions[1].responder.clone()),
            ]
        );
        assert_eq!(
            exchanges[0].input,
            Some(json!({"questions": [{"question": "Which one?"}]}))
        );

        let reopened = DecisionLog::open(&path).unwrap();
        let next = reopened
            .history()
            .consult(2, Ask::Question("Another?".into()));
        assert_eq!(next.said_this_round, ["French."]);
        assert_eq!(next.capture, "turn-2-request-3");
        assert_eq!(
            decide(&revise_once(), reopened.history(), &question("q3")),
            Step::Decided(Decision {
                reason: DecisionReason::ResponderCannotAnswer,
                outcome: Outcome::Decline,
                responder: None,
            })
        );
    }
}
