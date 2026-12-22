use super::observations::{ObservationCapture, ObservedRound};
use super::*;
use crate::adapters::transcript::TranscriptEvent;
use crate::adapters::{HarnessAdapter, TokenUsageAggregation};
use crate::core::{ConversationEvent, ConversationRecord, ToolInvocation, UsageTotals};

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

/// Combine runner-owned user-turn metadata with transcript-owned assistant and
/// tool events. Historical assistant/tool events in the completion artifact are
/// deliberately ignored so one source owns their bytes and ordering.
pub(super) fn evidence_for_task(
    adapter: &dyn HarnessAdapter,
    task: &DispatchTask,
    completion: &ConversationRecord,
) -> TaskEvidence {
    let rounds = completion.delivered_followups.saturating_add(1);
    let Some(filename) = adapter.cli_events_filename() else {
        let mut conversation = completion.clone();
        conversation.duration_ms = None;
        conversation
            .events
            .retain(|event| matches!(event, ConversationEvent::UserMessage { .. }));
        renumber(&mut conversation.events);
        return TaskEvidence {
            summary: None,
            conversation,
            transcripts_complete: false,
            observations: ObservationCapture::default(),
        };
    };

    let mut conversation = completion.clone();
    // `timing.json` is the canonical timing artifact. The runner measurement
    // travels through the standalone completion artifact only until ingest.
    conversation.duration_ms = None;
    conversation.events.clear();
    let mut transcript_events = Vec::new();
    let mut summaries = Vec::new();
    let mut complete = true;
    let mut observations = ObservationCapture::default();

    for round in 1..=rounds {
        let round_start = conversation.events.len();
        for event in completion.events.iter().filter(|event| {
            matches!(event, ConversationEvent::UserMessage { round: event_round, .. } if *event_round == round)
        }) {
            let ConversationEvent::UserMessage {
                text,
                origin,
                mode,
                ..
            } = event
            else {
                unreachable!("filter retains only user messages");
            };
            conversation.events.push(ConversationEvent::UserMessage {
                ordinal: conversation.events.len() as u32,
                round,
                text: text.clone(),
                origin: origin.clone(),
                mode: *mode,
            });
        }

        let path = Path::new(&task.outputs_dir)
            .join(format!("turn-{round}"))
            .join(&filename);
        let observed = ObservedRound::read(
            adapter,
            &path,
            round,
            completion.timed_out_in_round != Some(round),
        );
        let summary = path
            .exists()
            .then(|| adapter.parse_cli_events_full(&path).ok())
            .flatten();
        let Some(summary) = summary else {
            complete = false;
            observed.append(
                &mut observations,
                &conversation.events[round_start..],
                &[],
                completion.plan.as_ref(),
            );
            continue;
        };

        let summary_start = conversation.events.len();
        let mut final_text_present = false;
        for event in &summary.events {
            let ordinal = conversation.events.len() as u32;
            match event {
                TranscriptEvent::AssistantMessage { text, .. } => {
                    final_text_present |= summary.final_text.as_deref() == Some(text);
                    conversation
                        .events
                        .push(ConversationEvent::AssistantMessage {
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
                    conversation.events.push(ConversationEvent::ToolInvocation {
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
        let summary_end = conversation.events.len();
        if let Some(text) = &summary.final_text
            && !final_text_present
        {
            let ordinal = conversation.events.len() as u32;
            conversation
                .events
                .push(ConversationEvent::AssistantMessage {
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
            &conversation.events[round_start..],
            &conversation.events[summary_start..summary_end],
            completion.plan.as_ref(),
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
            tool_invocations: tool_invocations(&conversation),
            events: transcript_events,
            session_id: None,
            total_tokens,
            usage,
            duration_ms,
            final_text,
        }
    });

    TaskEvidence {
        summary,
        conversation,
        transcripts_complete: complete,
        observations,
    }
}

fn renumber(events: &mut [ConversationEvent]) {
    for (ordinal, event) in events.iter_mut().enumerate() {
        match event {
            ConversationEvent::UserMessage { ordinal: value, .. }
            | ConversationEvent::AssistantMessage { ordinal: value, .. }
            | ConversationEvent::ToolInvocation { ordinal: value, .. } => *value = ordinal as u32,
        }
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

pub(super) fn tool_invocations(conversation: &ConversationRecord) -> Vec<ToolInvocation> {
    conversation
        .events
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
