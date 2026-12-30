use super::observations::{ObservationCapture, ObservedRound};
use super::project_effects::EffectContext;
use super::*;
use std::io::Write;

use crate::adapters::capture_capabilities::codex_patch_uses_task_root;
use crate::adapters::claude_code::permission_host::InteractionLog;
use crate::adapters::transcript::TranscriptEvent;
use crate::adapters::{HarnessAdapter, TokenUsageAggregation};
use crate::core::capture_attempt::{CaptureAttempt, CaptureRound, PlanCapture};
use crate::core::fs::{artifact_path, fnv1a_hex};
use crate::core::{
    ConversationEvent, ConversationRecord, CoverageGapReason, PlanRecord, ToolInvocation,
    UsageTotals,
};

pub(super) struct TaskEvidence {
    pub summary: Option<TranscriptSummary>,
    pub conversation: ConversationRecord,
    pub transcripts_complete: bool,
    pub observations: ObservationCapture,
}

pub(super) fn for_task(task: &DispatchTask) -> Result<Option<ConversationRecord>, PipelineError> {
    let Some(path) = task.conversation_path.as_deref() else {
        return Ok(None);
    };
    let path = Path::new(path);
    if !path.exists() {
        return Ok(None);
    }
    let value = serde_json::from_str(&fs::read_to_string(path)?)?;
    Ok(Some(validate_against_schema(
        SchemaName::Conversation,
        &value,
        &path.to_string_lossy(),
    )?))
}

pub(super) struct RoundEvidence {
    pub summary: Option<TranscriptSummary>,
    pub events: Vec<ConversationEvent>,
    pub transcripts_complete: bool,
    pub observations: ObservationCapture,
}

struct RoundInput<'a> {
    number: u32,
    user_turns: Vec<&'a ConversationEvent>,
    source: RoundSource,
    bounded: bool,
    expected_session: Option<&'a str>,
    expected_attempt: Option<&'a str>,
    stderr: Option<Vec<u8>>,
}

enum RoundSource {
    Legacy(PathBuf),
    Captured { bytes: Vec<u8>, original: PathBuf },
    Missing,
}

/// Combine runner user turns with ordered transcript evidence. The completion
/// remains the authority for delivery and timing, independently of observations.
pub(super) fn evidence_for_task(
    adapter: &dyn HarnessAdapter,
    task: &DispatchTask,
    completion: &ConversationRecord,
    attempt: Option<&CaptureAttempt>,
    frozen: Option<&HarnessDescriptor>,
) -> TaskEvidence {
    let filename = adapter.cli_events_filename();
    let stderr = adapter.observation_support().host_abort_stderr;
    let rounds = (1..=completion.delivered_followups.saturating_add(1)).map(|number| {
        let entered = attempt.and_then(|attempt| attempt.rounds.get(number as usize - 1));
        let source = match (attempt, filename.as_deref()) {
            (Some(attempt), Some(filename)) if attempt.events_filename == filename => {
                captured_source(task, entered, filename, true)
            }
            (None, Some(filename)) => RoundSource::Legacy(events_path(task, number, filename)),
            _ => RoundSource::Missing,
        };
        RoundInput {
            number,
            user_turns: completion.events.iter().filter(|event| {
                matches!(event, ConversationEvent::UserMessage { round, .. } if *round == number)
            }).collect(),
            source,
            bounded: completion.timed_out_in_round != Some(number),
            expected_attempt: attempt.map(|attempt| attempt.attempt_id.as_str()),
            expected_session: entered.and_then(|round| round.expected_session.as_deref()),
            stderr: stderr.and_then(|source| captured_stderr(task, entered?, source.filename)),
        }
    });
    let draft = read_draft(adapter, task, attempt);
    let evidence = assemble(
        adapter,
        rounds,
        completion.plan.as_ref(),
        false,
        draft.as_ref(),
        task,
        frozen,
    );
    let mut conversation = completion.clone();
    conversation.duration_ms = None;
    conversation.responder_ms = None;
    conversation.events = evidence.events;
    TaskEvidence {
        summary: evidence.summary,
        conversation,
        transcripts_complete: evidence.transcripts_complete,
        observations: evidence.observations,
    }
}

pub(super) fn evidence_for_partial(
    adapter: &dyn HarnessAdapter,
    task: &DispatchTask,
    attempt: &CaptureAttempt,
    frozen: Option<&HarnessDescriptor>,
) -> RoundEvidence {
    let stderr = adapter.observation_support().host_abort_stderr;
    let rounds = attempt.rounds.iter().filter_map(|entered| {
        Some(RoundInput {
            number: entered.number()?,
            user_turns: vec![&entered.opening],
            source: captured_source(task, Some(entered), &attempt.events_filename, false),
            bounded: entered.completed,
            expected_attempt: Some(&attempt.attempt_id),
            expected_session: entered.expected_session.as_deref(),
            stderr: stderr.and_then(|source| captured_stderr(task, entered, source.filename)),
        })
    });
    let draft = read_draft(adapter, task, Some(attempt));
    assemble(adapter, rounds, None, true, draft.as_ref(), task, frozen)
}

struct CapturedDraft {
    metadata: PlanCapture,
    artifact: Option<String>,
}

fn read_draft(
    adapter: &dyn HarnessAdapter,
    task: &DispatchTask,
    attempt: Option<&CaptureAttempt>,
) -> Option<CapturedDraft> {
    adapter.plan_file()?;
    let attempt = attempt?;
    let metadata = attempt.read_draft(
        Path::new(task.eval_root.as_deref()?),
        Path::new(&task.outputs_dir),
    )?;
    let artifact = metadata
        .selected
        .as_ref()
        .and_then(|selected| attempt.verified_draft_path(selected))
        .map(|path| artifact_path(&path));
    Some(CapturedDraft { metadata, artifact })
}

fn events_path(task: &DispatchTask, round: u32, filename: &str) -> PathBuf {
    Path::new(&task.outputs_dir)
        .join(format!("turn-{round}"))
        .join(filename)
}

fn captured_source(
    task: &DispatchTask,
    entered: Option<&CaptureRound>,
    filename: &str,
    full: bool,
) -> RoundSource {
    let captured = entered.and_then(|round| {
        let original = events_path(task, round.number()?, filename);
        let bytes =
            round.attributable_bytes(Path::new(task.eval_root.as_deref()?), &original, full)?;
        Some(RoundSource::Captured { bytes, original })
    });
    captured.unwrap_or(RoundSource::Missing)
}

fn captured_stderr(task: &DispatchTask, round: &CaptureRound, filename: &str) -> Option<Vec<u8>> {
    let path = events_path(task, round.number()?, filename);
    round.attributable_stderr(Path::new(task.eval_root.as_deref()?), &path)
}

impl RoundInput<'_> {
    fn verified_git(&self, root: Option<&str>) -> bool {
        let (RoundSource::Captured { bytes, .. }, Some(attempt), Some(root)) =
            (&self.source, self.expected_attempt, root)
        else {
            return false;
        };
        crate::adapters::codex::git_profile::verified_header(
            bytes,
            root,
            attempt,
            self.number,
            self.expected_session,
        )
    }

    fn read(
        &self,
        adapter: &dyn HarnessAdapter,
        recover: bool,
        effects: &EffectContext<'_>,
        plan_round: Option<&crate::core::capture_attempt::PlanRound>,
    ) -> (ObservedRound, Option<TranscriptSummary>) {
        let missing = |reason| ObservedRound::missing(adapter, self.number, reason, effects);
        let attach_stderr = |mut observed: ObservedRound| {
            if let Some(stderr) = &self.stderr {
                observed.inspect_stderr(stderr);
            }
            observed
        };
        let temp;
        let path: &Path = match &self.source {
            RoundSource::Legacy(path) if path.exists() => path,
            RoundSource::Captured { bytes, .. } => {
                let Some(file) = snapshot(bytes).ok() else {
                    return (attach_stderr(missing(CoverageGapReason::Missing)), None);
                };
                temp = file;
                temp.path()
            }
            RoundSource::Legacy(_) | RoundSource::Missing => {
                return (attach_stderr(missing(CoverageGapReason::Missing)), None);
            }
        };
        let sidecar = adapter.permission_denials_parser()
            == Some(crate::adapters::capabilities::TranscriptParser::CodexItems);
        let denial_path = match &self.source {
            RoundSource::Captured { original, .. } if sidecar => {
                // Legacy Codex stderr has no freshness receipt. Preserve its warnings
                // from completed rounds without treating them as linked action evidence.
                (!recover && self.bounded).then_some(original.as_path())
            }
            _ => Some(path),
        };
        let denials = denial_path
            .map(|path| adapter.parse_permission_denials(path))
            .transpose();
        let summary = adapter.parse_cli_events_full(path);
        let repaired = if (!sidecar && denials.is_err()) || (recover && summary.is_err()) {
            repaired_snapshot(path)
        } else {
            None
        };
        let mut denials = denials
            .ok()
            .flatten()
            .or_else(|| {
                if sidecar {
                    return None;
                }
                adapter
                    .parse_permission_denials(repaired.as_ref()?.path())
                    .ok()
            })
            .unwrap_or_default();
        if adapter.permission_denials_parser()
            == Some(crate::adapters::capabilities::TranscriptParser::CodexAppServer)
            && let RoundSource::Captured { original, .. } = &self.source
            && self.bounded
            && !recover
        {
            // Snapshot names have no stderr sibling. Keep the same freshness boundary
            // as the CLI sidecar and preserve hook evidence if stderr is unavailable.
            let _ = crate::adapters::codex::app_capture::reconcile(&mut denials, original);
        }
        let summary = summary.ok().or_else(|| {
            adapter
                .parse_cli_events_full(repaired.as_ref().filter(|_| recover)?.path())
                .ok()
        });
        let observed = ObservedRound::read(
            adapter,
            path,
            self.number,
            self.bounded,
            effects,
            plan_round,
            denials,
        );
        if !observed.matches_capture(self.expected_attempt) {
            return (missing(CoverageGapReason::Uncorrelated), None);
        }
        if let Some(expected) = self.expected_session
            && (!observed.matches_session(expected)
                || summary
                    .as_ref()
                    .and_then(|summary| summary.session_id.as_deref())
                    .is_some_and(|actual| actual != expected))
        {
            return (missing(CoverageGapReason::Uncorrelated), None);
        }
        (attach_stderr(observed), summary)
    }
}

fn snapshot(bytes: &[u8]) -> std::io::Result<tempfile::NamedTempFile> {
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(bytes)?;
    Ok(file)
}

/// Recover summary and refusal facts from the parseable part of a torn stream.
/// Physical observation positions continue to come from the original bytes.
fn repaired_snapshot(path: &Path) -> Option<tempfile::NamedTempFile> {
    let input = crate::adapters::observations::read_positioned_jsonl(path);
    let mut file = tempfile::NamedTempFile::new().ok()?;
    for record in input.records {
        serde_json::to_writer(file.as_file_mut(), &record.object).ok()?;
        file.write_all(b"\n").ok()?;
    }
    Some(file)
}

fn assemble<'a>(
    adapter: &dyn HarnessAdapter,
    rounds: impl Iterator<Item = RoundInput<'a>>,
    plan: Option<&PlanRecord>,
    partial: bool,
    draft: Option<&CapturedDraft>,
    task: &DispatchTask,
    frozen: Option<&HarnessDescriptor>,
) -> RoundEvidence {
    let mut events = Vec::new();
    let mut transcript_events = Vec::new();
    let mut summaries = Vec::new();
    let mut complete = true;
    let mut observations = ObservationCapture::default();
    let frozen = frozen.filter(|descriptor| descriptor.label == adapter.label());
    let roles = frozen.map_or_else(
        || adapter.tool_vocabulary(),
        |descriptor| descriptor.tools.vocabulary(),
    );
    let root = task.eval_root.as_deref().map(Path::new);
    let interaction = task
        .interaction
        .as_ref()
        .filter(|_| !frozen.is_some_and(|d| d.codex_interactive()))
        .and_then(|_| Path::new(&task.run_record_path).parent())
        .map(InteractionLog::of_cell);

    for input in rounds {
        let round = input.number;
        let round_start = events.len();
        for event in &input.user_turns {
            let ConversationEvent::UserMessage {
                text, origin, mode, ..
            } = event
            else {
                continue;
            };
            events.push(ConversationEvent::UserMessage {
                ordinal: events.len() as u32,
                round,
                text: text.clone(),
                origin: origin.clone(),
                mode: *mode,
            });
        }
        let captured = draft.and_then(|draft| {
            let RoundSource::Captured { bytes, .. } = &input.source else {
                return None;
            };
            let record = draft
                .metadata
                .rounds
                .iter()
                .find(|entry| entry.round == round)?;
            if record.transcript_digest != fnv1a_hex(bytes) {
                return None;
            }
            let artifact = draft
                .metadata
                .selected
                .as_ref()
                .filter(|selected| selected.round == round)
                .and_then(|selected| Some((selected.effect_index, draft.artifact.as_deref()?)));
            Some((record, artifact))
        });
        let effects = EffectContext {
            root,
            roles: &roles,
            codex_patch_cwd: root.filter(|_| {
                frozen.is_some_and(|descriptor| {
                    ((task.interaction.is_some() || task.private_app_server())
                        && descriptor.codex_interactive())
                        || codex_patch_uses_task_root(descriptor, round > 1)
                })
            }),
        };
        if task.private_app_server() && !input.verified_git(task.eval_root.as_deref()) {
            complete = false;
            continue;
        }
        let (mut observed, summary) =
            input.read(adapter, partial, &effects, captured.map(|(round, _)| round));
        observed.attach_draft(captured);
        if let Some(log) = &interaction {
            observed.attach_interaction(log);
        }
        let Some(summary) = summary else {
            complete = false;
            observed.append(&mut observations, &events[round_start..], &[], plan);
            continue;
        };

        let summary_start = events.len();
        let mut final_text_present = false;
        for event in &summary.events {
            let ordinal = events.len() as u32;
            match event {
                TranscriptEvent::AssistantMessage { text, .. } => {
                    final_text_present |= summary.final_text.as_deref() == Some(text);
                    events.push(ConversationEvent::AssistantMessage {
                        ordinal,
                        round,
                        text: text.clone(),
                    });
                    transcript_events.push(TranscriptEvent::AssistantMessage {
                        ordinal,
                        text: text.clone(),
                    });
                }
                TranscriptEvent::ToolInvocation {
                    name, args, result, ..
                } => {
                    events.push(ConversationEvent::ToolInvocation {
                        ordinal,
                        round,
                        name: name.clone(),
                        args: args.clone(),
                        result: result.clone(),
                    });
                    transcript_events.push(TranscriptEvent::ToolInvocation {
                        ordinal,
                        name: name.clone(),
                        args: args.clone(),
                        result: result.clone(),
                    });
                }
            }
        }
        let summary_end = events.len();
        if let Some(text) = &summary.final_text
            && !final_text_present
        {
            let ordinal = events.len() as u32;
            events.push(ConversationEvent::AssistantMessage {
                ordinal,
                round,
                text: text.clone(),
            });
            transcript_events.push(TranscriptEvent::AssistantMessage {
                ordinal,
                text: text.clone(),
            });
        }
        if summary.final_text.is_some() {
            observations.final_message_round = Some(round);
        }
        observed.append(
            &mut observations,
            &events[round_start..],
            &events[summary_start..summary_end],
            plan,
        );
        summaries.push(summary);
    }

    let summary = (!summaries.is_empty()).then(|| {
        let aggregation = adapter.conversation_token_usage_aggregation();
        let total_tokens = match aggregation {
            TokenUsageAggregation::Sum => {
                sum_some(summaries.iter().map(|summary| summary.total_tokens))
            }
            TokenUsageAggregation::Last => {
                summaries.last().and_then(|summary| summary.total_tokens)
            }
        };
        let usage = match aggregation {
            TokenUsageAggregation::Sum => sum_usage(summaries.iter().map(|summary| summary.usage)),
            TokenUsageAggregation::Last => summaries.last().and_then(|summary| summary.usage),
        };
        let duration_ms = sum_some(summaries.iter().map(|summary| summary.duration_ms));
        let final_text = summaries
            .iter()
            .rev()
            .find_map(|summary| summary.final_text.clone());
        TranscriptSummary {
            tool_outcomes: Default::default(),
            tool_result_boundaries: Default::default(),
            tool_invocations: tool_invocations(&events),
            events: transcript_events,
            session_id: None,
            total_tokens,
            usage,
            duration_ms,
            final_text,
        }
    });

    RoundEvidence {
        summary,
        events,
        transcripts_complete: complete,
        observations,
    }
}

fn sum_some(values: impl Iterator<Item = Option<i64>>) -> Option<i64> {
    values.fold(None, |sum, value| match (sum, value) {
        (None, None) => None,
        (Some(sum), None) => Some(sum),
        (None, Some(value)) => Some(value),
        (Some(sum), Some(value)) => Some(sum.saturating_add(value)),
    })
}

/// The rounds' usage figures added up; `None` when no round reported any.
fn sum_usage(values: impl Iterator<Item = Option<UsageTotals>>) -> Option<UsageTotals> {
    values.flatten().fold(None, |sum, value| {
        let mut sum = sum.unwrap_or_default();
        sum.add(&value);
        Some(sum)
    })
}

fn tool_invocations(events: &[ConversationEvent]) -> Vec<ToolInvocation> {
    events
        .iter()
        .filter_map(|event| match event {
            ConversationEvent::ToolInvocation {
                ordinal,
                name,
                args,
                result,
                ..
            } => Some(ToolInvocation {
                name: name.clone(),
                args: args.clone(),
                ordinal: *ordinal,
                result: result.clone(),
            }),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::{descriptor::load_descriptor, descriptor_adapter::DescriptorAdapter};

    #[test]
    fn app_capture_from_previous_attempt_cannot_supply_the_current_summary() {
        let descriptor = load_descriptor(
            r#"
label = "offline"
[tools]
shell = ["command_execution"]
write = ["file_change"]
[transcript]
events_filename = "codex-events.jsonl"
parser = "codex-app-server"
[dispatch]
exec_template = "offline <dispatch_prompt_path> > <outputs_dir>/codex-events.jsonl"
"#,
            "fixture",
        )
        .unwrap();
        let adapter = DescriptorAdapter::from_descriptor(descriptor);
        let roles = adapter.tool_vocabulary();
        let context = EffectContext {
            root: None,
            roles: &roles,
            codex_patch_cwd: None,
        };
        let bytes=br#"{"method":"thread/started","params":{"thread":{"id":"t"},"attemptId":"prior","round":1}}
{"method":"turn/started","params":{"threadId":"t","turn":{"id":"u"}}}
{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"u","status":"completed"}}}
"#;
        let dir = tempfile::tempdir().unwrap();
        for recover in [false, true] {
            let mut input = RoundInput {
                source: RoundSource::Captured {
                    bytes: bytes.to_vec(),
                    original: dir.path().join("codex-events.jsonl"),
                },
                number: 1,
                bounded: true,
                expected_session: Some("t"),
                expected_attempt: Some("current"),
                user_turns: vec![],
                stderr: None,
            };
            assert!(input.read(&adapter, recover, &context, None).1.is_none());
            input.expected_attempt = Some("prior");
            assert!(input.read(&adapter, recover, &context, None).1.is_some());
        }
    }
}
