//! Physical positions and observations in Claude stream-json.

mod auxiliary;

pub(crate) use auxiliary::{AUXILIARY_KINDS, HOST_ABORT_STDERR, auxiliary_observations};

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde::de::value::MapDeserializer;
use serde_json::Value;

use crate::adapters::observations::{
    LocatedObservation, ObservationGap, ObservationSupport, PositionedInput, PositionedRecord,
    RoundObservations,
};
use crate::adapters::transcript::ToolResultOutcome;
use crate::core::{
    CoverageGapReason, ObservationActor, ObservationEvent, ObservationKind, ObservationOrder,
    ObservationOutcome, ObservationSource, ObservationTimestamp,
};

use super::stream_json::ResultEvent;
use super::transcript::{AssistantBlock, TranscriptRecord, assistant_block, classify_tool_result};

use CoverageGapReason::{Malformed, Missing, Uncorrelated};
use ObservationKind::{AssistantMessage, InitialMode, ModeChange, ToolCall, ToolResult, TurnEnd};

const POSITIONABLE: [ObservationKind; 3] = [AssistantMessage, ToolCall, ToolResult];

pub(crate) fn support() -> ObservationSupport {
    ObservationSupport {
        kinds: POSITIONABLE.into(),
        action_reader: Some(crate::adapters::capabilities::ObservationReader::ClaudeStreamJson),
        requires_terminal: true,
        ..ObservationSupport::default()
    }
}

pub(crate) fn primary_positions(input: &PositionedInput, round: u32) -> RoundObservations {
    let mut output = RoundObservations::default();
    let mut summary_index = 0;
    let mut legacy_calls = BTreeMap::new();
    let mut terminal = None;

    for record in &input.records {
        let Some(rtype) = record
            .object
            .get("type")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
        else {
            malformed_record(&mut output, &POSITIONABLE, record.line);
            continue;
        };
        let kinds: &[_] = match rtype {
            "assistant" => &[AssistantMessage, ToolCall],
            "user" => &[ToolResult],
            "result" => &POSITIONABLE,
            _ => continue,
        };
        let Ok(typed) = decode::<TranscriptRecord>(record) else {
            malformed_record(&mut output, kinds, record.line);
            continue;
        };
        if rtype == "result" {
            terminal = decode::<ResultEvent>(record)
                .ok()
                .map(|event| (record, event));
            if terminal.is_none() {
                for &kind in kinds {
                    add_gap(&mut output, kind, Malformed, Some(record.line), None);
                }
            }
            continue;
        }
        let content = record
            .object
            .get("message")
            .and_then(|message| message.get("content"));
        if !content.is_some_and(|value| value.is_array() || rtype == "user" && value.is_string()) {
            malformed_record(&mut output, kinds, record.line);
        }

        for (index, block) in typed.blocks().iter().enumerate() {
            let block_number = Some(index as u32);
            let block_type = block.get("type").and_then(Value::as_str);
            if block_type.is_none() {
                for &kind in kinds {
                    add_gap(
                        &mut output,
                        kind,
                        Malformed,
                        Some(record.line),
                        block_number,
                    );
                }
            }
            if rtype == "assistant" {
                let (kind, text) = match assistant_block(block) {
                    Some(AssistantBlock::Text(text)) => (AssistantMessage, Some(text)),
                    Some(AssistantBlock::ToolUse) => (ToolCall, None),
                    None => {
                        if block_type == Some("text") {
                            add_gap(
                                &mut output,
                                AssistantMessage,
                                Malformed,
                                Some(record.line),
                                block_number,
                            );
                        }
                        continue;
                    }
                };
                let mut event = positioned_event(record, round, kind, Some((index, block)));
                event.text = text.map(str::to_owned);
                if kind == ToolCall {
                    event.name = block.get("name").and_then(Value::as_str).map(str::to_owned);
                    event.call_id = native_id(block.get("id"));
                    event.mode = record.object.get("permissionMode").map(|mode| {
                        mode.as_str()
                            .and_then(observed_mode)
                            .unwrap_or("unknown")
                            .to_owned()
                    });
                    if event.call_id.is_none() || event.name.is_none() {
                        add_gap(&mut output, ToolCall, Malformed, event.line, event.block);
                    }
                    if let Some(id) = block.get("id").and_then(Value::as_str) {
                        legacy_calls.insert(id.to_owned(), summary_index);
                    }
                }
                output.events.push(LocatedObservation {
                    event,
                    summary_index: Some(summary_index),
                });
                summary_index += 1;
            } else if block_type == Some("tool_result") {
                if let Some(index) = block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .and_then(|id| legacy_calls.get(id))
                {
                    output.covered_result_indices.insert(*index);
                }
                let mut event = positioned_event(record, round, ToolResult, Some((index, block)));
                event.call_id = native_id(block.get("tool_use_id"));
                let outcome = match classify_tool_result(block) {
                    ToolResultOutcome::Succeeded => ObservationOutcome::Succeeded,
                    ToolResultOutcome::Failed => ObservationOutcome::Failed,
                    ToolResultOutcome::Unknown => ObservationOutcome::Unknown,
                };
                if outcome == ObservationOutcome::Unknown || event.call_id.is_none() {
                    add_gap(&mut output, ToolResult, Malformed, event.line, event.block);
                }
                event.outcome = Some(outcome);
                output.events.push(LocatedObservation {
                    event,
                    summary_index: None,
                });
            }
        }
    }

    associate_results(input, &mut output);
    if let Some((record, result)) = terminal {
        let terminal_position = Some(record.line);
        output.terminal_seen = terminal_succeeded(record, &result)
            && output
                .events
                .last()
                .is_none_or(|item| item.event.line < terminal_position);
        // The terminal is the source only when its text creates the primary summary's
        // appended assistant event. Every actual message was linked by traversal above.
        if result.is_error != Some(true)
            && record
                .object
                .get("subtype")
                .is_none_or(|value| value.as_str() == Some("success"))
            && let Some(text) = result.result
            && output
                .events
                .iter()
                .rev()
                .find_map(|item| item.event.text.as_deref())
                != Some(text.as_str())
        {
            let mut event = positioned_event(record, round, AssistantMessage, None);
            event.text = Some(text);
            let index = output
                .events
                .partition_point(|item| item.event.line < terminal_position);
            output.events.insert(
                index,
                LocatedObservation {
                    event,
                    summary_index: Some(summary_index),
                },
            );
        }
    }
    output
}

fn transition_observations(primary: &RoundObservations) -> RoundObservations {
    use ObservationKind::{TransitionAttempt, TransitionOutcome};

    let mut output = RoundObservations {
        terminal_seen: primary.terminal_seen,
        session_ids: primary.session_ids.clone(),
        ..RoundObservations::default()
    };
    for kind in [TransitionAttempt, TransitionOutcome] {
        if let Some(&gap) = primary.gaps.get(&ToolCall) {
            output.add_gap(kind, gap);
        }
    }
    // Only the native join attaches an index to a result. It has already
    // checked the session, uniqueness and physical precedence of the call.
    let results: BTreeMap<_, _> = primary
        .events
        .iter()
        .filter_map(|item| {
            (item.event.kind == ToolResult).then_some((item.summary_index?, &item.event))
        })
        .collect();
    for call in primary
        .events
        .iter()
        .filter(|item| item.event.kind == ToolCall)
    {
        let mode = match call.event.name.as_deref() {
            Some("EnterPlanMode") => "plan",
            Some("ExitPlanMode") => "act",
            _ => continue,
        };
        let mut attempt = call.event.clone();
        attempt.kind = TransitionAttempt;
        attempt.mode = Some(mode.to_owned());
        attempt.initiator = Some(ObservationActor::Agent);
        output.events.push(LocatedObservation {
            event: attempt,
            summary_index: call.summary_index,
        });
        if let Some(result) = call.summary_index.and_then(|index| results.get(&index)) {
            let mut event = (*result).clone();
            event.kind = TransitionOutcome;
            event.mode = Some(mode.to_owned());
            event.initiator = Some(ObservationActor::Agent);
            if event.outcome == Some(ObservationOutcome::Unknown) {
                add_gap(
                    &mut output,
                    TransitionOutcome,
                    Malformed,
                    event.line,
                    event.block,
                );
            }
            output.events.push(LocatedObservation {
                event,
                summary_index: call.summary_index,
            });
        } else {
            add_gap(
                &mut output,
                TransitionOutcome,
                Uncorrelated,
                call.event.line,
                call.event.block,
            );
        }
    }
    output
}

fn decode<'a, T: Deserialize<'a>>(record: &'a PositionedRecord) -> serde_json::Result<T> {
    let fields = record
        .object
        .iter()
        .map(|(key, value)| (key.as_str(), value));
    T::deserialize(MapDeserializer::new(fields))
}

fn terminal_succeeded(record: &PositionedRecord, event: &ResultEvent) -> bool {
    match record.object.get("subtype") {
        Some(value) => value.as_str() == Some("success") && event.is_error != Some(true),
        None => event.is_error == Some(false),
    }
}

fn observed_mode(mode: &str) -> Option<&'static str> {
    match mode {
        "plan" => Some("plan"),
        "acceptEdits" | "auto" | "bypassPermissions" | "default" | "dontAsk" => Some("act"),
        _ => None,
    }
}

fn native_id(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(value) if !value.is_empty() => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    }
}

fn positioned_event(
    record: &PositionedRecord,
    round: u32,
    kind: ObservationKind,
    block: Option<(usize, &Value)>,
) -> ObservationEvent {
    let actor = if matches!(kind, ToolResult | InitialMode | ModeChange | TurnEnd) {
        ObservationActor::Harness
    } else {
        ObservationActor::Agent
    };
    let mut event = ObservationEvent::new(round, ObservationSource::Transcript, kind, actor);
    event.line = Some(record.line);
    event.block = block.map(|(index, _)| index as u32);
    event.order = ObservationOrder::Known;
    let message = record.object.get("message");
    let field = |name| {
        block
            .and_then(|(_, block)| block.get(name))
            .or_else(|| record.object.get(name))
            .or_else(|| message.and_then(|value| value.get(name)))
    };
    event.session_id = native_id(field("session_id"));
    event.source_id = native_id(field("uuid"))
        .or_else(|| native_id(record.object.get("id")))
        .or_else(|| native_id(message.and_then(|value| value.get("id"))));
    event.phase = field("phase").and_then(Value::as_str).map(str::to_owned);
    event.timestamp = match field("timestamp") {
        Some(Value::String(value)) => Some(ObservationTimestamp::String(value.clone())),
        Some(Value::Number(value)) => Some(ObservationTimestamp::Number(value.clone())),
        _ => None,
    };
    event
}

#[derive(Default)]
struct Association {
    calls: Vec<usize>,
    results: Vec<usize>,
}

fn associate_results(input: &PositionedInput, output: &mut RoundObservations) {
    let sessions: BTreeSet<_> = input
        .records
        .iter()
        .filter_map(|record| native_id(record.object.get("session_id")))
        .chain(
            output
                .events
                .iter()
                .filter_map(|item| item.event.session_id.clone()),
        )
        .collect();
    let single_session = (sessions.len() == 1).then(|| sessions.first()).flatten();
    let mut by_id = BTreeMap::<_, Association>::new();
    for index in 0..output.events.len() {
        let event = &mut output.events[index].event;
        if !matches!(event.kind, ToolCall | ToolResult) {
            continue;
        }
        let session = event.session_id.as_ref().or(single_session);
        let line = event.line;
        let block = event.block;
        if let Some(id) = event.call_id.clone()
            && (session.is_some() || sessions.len() < 2)
        {
            let matches = by_id.entry((session.cloned(), id)).or_default();
            let positions = if event.kind == ToolCall {
                &mut matches.calls
            } else {
                &mut matches.results
            };
            positions.push(index);
        } else {
            if event.kind == ToolResult {
                event.outcome = Some(ObservationOutcome::Unknown);
            }
            add_gap(output, ToolResult, Uncorrelated, line, block);
        }
    }

    for matches in by_id.values() {
        match (matches.calls.as_slice(), matches.results.as_slice()) {
            ([call], [result]) if call < result => {
                let call = &output.events[*call];
                let summary_index = call.summary_index;
                let name = call.event.name.clone();
                output.events[*result].summary_index = summary_index;
                output.events[*result].event.name = name;
            }
            (_, []) => add_gap(output, ToolResult, Missing, input.next_line, None),
            (_, results) => {
                for &index in results {
                    let event = &mut output.events[index].event;
                    event.outcome = Some(ObservationOutcome::Unknown);
                    let (line, block) = (event.line, event.block);
                    add_gap(output, ToolResult, Uncorrelated, line, block);
                }
            }
        }
    }
    output.session_ids = sessions;
}

fn malformed_record(output: &mut RoundObservations, kinds: &[ObservationKind], line: u32) {
    for &kind in kinds {
        add_gap(output, kind, Malformed, Some(line), None);
    }
}

fn add_gap(
    output: &mut RoundObservations,
    kind: ObservationKind,
    reason: CoverageGapReason,
    line: Option<u32>,
    block: Option<u32>,
) {
    let gap = ObservationGap {
        reason,
        line,
        block,
    };
    output
        .gaps
        .entry(kind)
        .and_modify(|first| *first = first.earliest(gap))
        .or_insert(gap);
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::{Value, json};

    use crate::adapters::descriptor::TranscriptSection;
    use crate::adapters::observations::{RoundObservations, read_positioned_jsonl};
    use crate::core::{
        CoverageGapReason, ObservationKind, ObservationOutcome, ObservationTimestamp,
    };

    fn read(raw: &[u8]) -> RoundObservations {
        // Select the primary format independently of a harness label.
        let descriptor: TranscriptSection = serde_json::from_value(json!({
            "events_filename": "custom.jsonl",
            "parser": "claude-stream-json"
        }))
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("custom.jsonl");
        fs::write(&path, raw).unwrap();
        descriptor.read_observations(&read_positioned_jsonl(&path), 2)
    }

    #[test]
    fn claude_positions_retain_raw_offsets_and_native_metadata() {
        use ObservationKind::*;
        let native = read(concat!(
            "{\"type\":\"system\",\"session_id\":\"sid\"}\n",
            "\n",
            "{\"type\":\"assistant\",\"session_id\":\"sid\",\"uuid\":\"one\",\"timestamp\":12,\"phase\":\"commentary\",\"message\":{\"content\":[",
            "{\"type\":\"thinking\"},{\"type\":\"text\",\"text\":\"Repeated.\"},",
            "{\"type\":\"tool_use\",\"id\":\"a\",\"name\":\"Read\"},{\"type\":\"tool_use\",\"id\":\"b\",\"name\":\"Read\"}]}}\n",
            "not valid json\n",
            "{\"type\":\"assistant\",\"session_id\":\"sid\",\"message\":{\"id\":\"two\",\"content\":[{\"type\":\"text\",\"text\":\"Repeated.\"}]}}\n",
            "{\"type\":\"user\",\"session_id\":\"sid\",\"timestamp\":\"native-time\",\"message\":{\"content\":[",
            "{\"type\":\"tool_result\",\"tool_use_id\":\"b\",\"content\":\"ok\"},",
            "{\"type\":\"tool_result\",\"tool_use_id\":\"a\",\"content\":\"ok\"}]}}\n",
            "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"Repeated.\"}\n",
        ).as_bytes());
        assert!(native.terminal_seen);
        let positions: Vec<_> = native
            .events
            .iter()
            .map(|item| {
                let event = &item.event;
                (event.kind, event.line, event.block, item.summary_index)
            })
            .collect();
        assert_eq!(
            positions,
            [
                (AssistantMessage, Some(3), Some(1), Some(0)),
                (ToolCall, Some(3), Some(2), Some(1)),
                (ToolCall, Some(3), Some(3), Some(2)),
                (AssistantMessage, Some(5), Some(0), Some(3)),
                (ToolResult, Some(6), Some(0), Some(2)),
                (ToolResult, Some(6), Some(1), Some(1)),
            ]
        );
        let first = &native.events[0].event;
        assert_eq!(first.session_id.as_deref(), Some("sid"));
        assert_eq!(first.source_id.as_deref(), Some("one"));
        assert_eq!(
            first.timestamp,
            Some(ObservationTimestamp::Number(12.into()))
        );
        assert_eq!(first.phase.as_deref(), Some("commentary"));
        assert_eq!(native.events[3].event.source_id.as_deref(), Some("two"));
        assert_eq!(
            native.events[4].event.timestamp,
            Some(ObservationTimestamp::String("native-time".into()))
        );
    }

    fn call(id: &str, session: &str) -> Value {
        json!({"type": "assistant", "session_id": session, "message": {"content": [
            {"type": "tool_use", "id": id, "name": "Read"}
        ]}})
    }

    fn result(id: &str, session: &str, content: &str, flag: Option<Value>) -> Value {
        let mut block = json!({"type": "tool_result", "tool_use_id": id, "content": content});
        if let Some(flag) = flag {
            block["is_error"] = flag;
        }
        json!({"type": "user", "session_id": session, "message": {"content": [block]}})
    }

    #[test]
    fn ambiguous_claude_results_cannot_claim_success() {
        use CoverageGapReason::*;
        use ObservationOutcome::*;
        let invocation = call("a", "sid");
        let success = result("a", "sid", "ok", None);
        let malformed = result("a", "sid", "ok", Some(json!("false")));
        let failure = result("a", "sid", "<tool_use_error>bad</tool_use_error>", None);
        for (items, expected, gap, first_gap_line) in [
            (
                vec![invocation.clone(), invocation.clone(), success.clone()],
                vec![(None, Unknown)],
                Some(Uncorrelated),
                Some(3),
            ),
            (
                vec![invocation.clone(), success.clone(), success.clone()],
                vec![(None, Unknown), (None, Unknown)],
                Some(Uncorrelated),
                Some(2),
            ),
            (
                vec![success.clone()],
                vec![(None, Unknown)],
                Some(Uncorrelated),
                Some(1),
            ),
            (vec![invocation.clone()], vec![], Some(Missing), Some(2)),
            (
                vec![invocation.clone(), result("a", "elsewhere", "ok", None)],
                vec![(None, Unknown)],
                Some(Uncorrelated),
                Some(2),
            ),
            (
                vec![success.clone(), invocation.clone()],
                vec![(None, Unknown)],
                Some(Uncorrelated),
                Some(1),
            ),
            (
                vec![invocation.clone(), malformed],
                vec![(Some(0), Unknown)],
                Some(Malformed),
                Some(2),
            ),
            (
                vec![invocation.clone(), success],
                vec![(Some(0), Succeeded)],
                None,
                None,
            ),
            (
                vec![invocation, failure],
                vec![(Some(0), Failed)],
                None,
                None,
            ),
        ] {
            let raw = items
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            let native = read(raw.as_bytes());
            assert!(!native.terminal_seen);
            let results: Vec<_> = native
                .events
                .iter()
                .filter(|item| item.event.kind == ObservationKind::ToolResult)
                .map(|item| (item.summary_index, item.event.outcome.unwrap()))
                .collect();
            assert_eq!(results, expected, "{raw}");
            let seen_gap = native.gaps.get(&ObservationKind::ToolResult);
            assert_eq!(seen_gap.map(|gap| gap.reason), gap, "{raw}");
            assert_eq!(seen_gap.and_then(|gap| gap.line), first_gap_line, "{raw}");
        }
    }

    #[test]
    fn terminal_text_location_is_independent_of_complete_coverage() {
        let terminal = read(b"{\"type\":\"result\",\"result\":\"Terminal reply.\"}\n");
        assert!(!terminal.terminal_seen);
        let message = &terminal.events[0];
        assert_eq!(message.event.line, Some(1));
        assert_eq!(message.summary_index, Some(0));
        assert_eq!(message.event.text.as_deref(), Some("Terminal reply."));

        let errored = read(b"{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Earlier.\"}]}}\n{\"type\":\"result\",\"is_error\":true,\"result\":\"Host failed.\"}\n");
        assert!(!errored.terminal_seen);
        assert_eq!(errored.events.len(), 1);
        assert_eq!(errored.events[0].event.text.as_deref(), Some("Earlier."));
    }

    #[test]
    fn malformed_claude_envelopes_gap_each_signal_without_losing_neighbors() {
        use ObservationKind::*;
        for malformed in [
            json!({}),
            json!({"type": null}),
            json!({"type": 12}),
            json!({"type": ""}),
        ] {
            let raw = format!(
                "{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"Earlier.\"}}]}}}}\n{malformed}\n{{\"type\":\"result\",\"subtype\":\"success\",\"result\":\"Later.\"}}\n"
            );
            let observed = read(raw.as_bytes());
            assert!(observed.terminal_seen);
            for kind in [AssistantMessage, ToolCall, ToolResult] {
                let gap = observed
                    .gaps
                    .get(&kind)
                    .expect("malformed envelope leaves a gap");
                assert_eq!(gap.reason, CoverageGapReason::Malformed);
                assert_eq!(gap.line, Some(2));
            }
            let lines: Vec<_> = observed.events.iter().map(|item| item.event.line).collect();
            assert_eq!(lines, [Some(1), Some(3)]);
        }
    }

    #[test]
    fn physical_messages_survive_unreadable_legacy_summary() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("events.jsonl");
        fs::write(&path, b"{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Earlier.\"}]}}\n{\xc3\n{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Later.\"}]}}\n").unwrap();
        assert!(super::super::stream_json::parse_claude_stream_json_full(&path).is_err());
        let input = read_positioned_jsonl(&path);
        let native = super::primary_positions(&input, 1);
        assert_eq!(input.gap.unwrap().line, Some(2));
        assert_eq!(
            native
                .events
                .iter()
                .map(|item| item.event.line)
                .collect::<Vec<_>>(),
            [Some(1), Some(3)]
        );
    }
}
