//! Native positions and turn boundaries from the per-round Codex CLI stream.
//! A tool position locates its original item in the round's positioned input.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::adapters::extract::ExtractSpec;
use crate::adapters::observations::{
    LocatedObservation, ObservationGap, PositionedInput, RoundObservations,
};
use crate::core::{
    CoverageGapReason::{self, Interrupted, Malformed, Missing, Uncorrelated},
    ObservationActor::{Agent, Harness},
    ObservationEvent,
    ObservationKind::{self, AssistantMessage, ToolCall, ToolResult, TurnEnd},
    ObservationOrder, ObservationOutcome, ObservationSource, ObservationTimestamp,
};

pub(crate) const KINDS: &[ObservationKind] = &[AssistantMessage, ToolCall, ToolResult, TurnEnd];

pub(crate) fn read(
    input: &PositionedInput,
    round: u32,
    declarative: Option<&ExtractSpec>,
    primary: &RoundObservations,
) -> RoundObservations {
    let native_message_field = declarative
        .and_then(|spec| spec.assistant_messages.as_ref())
        .is_some_and(|pick| pick.field == "item.text");
    let native_tool_field = declarative
        .and_then(|spec| spec.tools.as_ref())
        .is_some_and(|tools| tools.item.as_deref() == Some("item") && tools.name_field == "type");
    let anchors: BTreeMap<_, _> = primary
        .events
        .iter()
        .filter(|item| match item.event.kind {
            AssistantMessage => native_message_field,
            ToolCall => native_tool_field,
            _ => false,
        })
        .filter_map(|item| Some(((item.event.line?, item.event.kind), item)))
        .collect();
    read_items(input, round, |line, kind, event| {
        let anchor = anchors.get(&(line, kind))?;
        match kind {
            AssistantMessage if anchor.event.text == event.text => anchor.summary_index,
            ToolCall if anchor.event.name == event.name => anchor.summary_index,
            _ => None,
        }
    })
}

/// App-server projection emits one summary event for each completed message or tool.
pub(super) fn read_projected(input: &PositionedInput, round: u32) -> RoundObservations {
    let mut index = 0..;
    read_items(input, round, |_, _, _| index.next())
}

fn read_items(
    input: &PositionedInput,
    round: u32,
    mut anchor: impl FnMut(u32, ObservationKind, &ObservationEvent) -> Option<usize>,
) -> RoundObservations {
    let mut output = RoundObservations::default();
    let mut thread = None;
    let mut turn = None;
    let mut started = false;
    let mut actions: BTreeMap<&str, Vec<_>> = BTreeMap::new();

    for record in &input.records {
        let line = Some(record.line);
        let fields = &record.object;
        let Some(kind) = string(fields, "type") else {
            gap(&mut output, KINDS, Malformed, line);
            continue;
        };
        if !matches!(
            kind,
            "thread.started"
                | "turn.started"
                | "turn.completed"
                | "turn.failed"
                | "item.started"
                | "item.completed"
        ) {
            continue;
        }

        let reported_thread = string(fields, "thread_id");
        if let Some(id) = reported_thread {
            output.session_ids.insert(id.to_owned());
        }
        let reported_turn = string(fields, "turn_id");
        if output.terminal_seen {
            let terminal_line = output.events.last().and_then(|item| item.event.line);
            gap(&mut output, KINDS, Uncorrelated, terminal_line);
            output.terminal_seen = false;
            break;
        }
        if (kind == "thread.started" && (thread.is_some() || started || !output.events.is_empty()))
            || (kind == "turn.started" && (started || !output.events.is_empty()))
            || thread
                .zip(reported_thread)
                .is_some_and(|(known, reported)| known != reported)
            || turn
                .zip(reported_turn)
                .is_some_and(|(known, reported)| known != reported)
        {
            gap(&mut output, KINDS, Uncorrelated, line);
            break;
        }
        thread = thread.or(reported_thread);
        turn = turn.or(reported_turn);
        if kind == "thread.started" {
            if reported_thread.is_none() {
                gap(&mut output, KINDS, Malformed, line);
            }
            continue;
        }
        if kind == "turn.started" {
            started = true;
            continue;
        }

        let positioned = |kind, actor| {
            let mut event =
                ObservationEvent::new(round, ObservationSource::Transcript, kind, actor);
            event.order = ObservationOrder::Known;
            event.line = line;
            event.session_id = thread.map(str::to_owned);
            event.turn_id = turn.map(str::to_owned);
            event.timestamp = fields.get("timestamp").and_then(|value| match value {
                Value::String(text) => Some(ObservationTimestamp::String(text.clone())),
                Value::Number(number) => Some(ObservationTimestamp::Number(number.clone())),
                _ => None,
            });
            event
        };
        if matches!(kind, "turn.completed" | "turn.failed") {
            let failed = kind == "turn.failed";
            let payload = if failed { "error" } else { "usage" };
            if fields.get(payload).is_some_and(|value| !value.is_object()) {
                gap(&mut output, KINDS, Malformed, line);
                continue;
            }
            if !started {
                gap(&mut output, KINDS, Missing, None);
            }
            let mut event = positioned(TurnEnd, Harness);
            event.outcome = Some(if failed {
                gap(&mut output, KINDS, Interrupted, line);
                ObservationOutcome::Failed
            } else {
                ObservationOutcome::Completed
            });
            output.events.push(LocatedObservation {
                event,
                summary_index: None,
            });
            output.terminal_seen = true;
            continue;
        }

        let Some((item, name)) = fields
            .get("item")
            .and_then(Value::as_object)
            .and_then(|item| Some((item, string(item, "type")?)))
        else {
            gap(
                &mut output,
                &[AssistantMessage, ToolCall, ToolResult],
                Malformed,
                line,
            );
            continue;
        };
        let completed = kind == "item.completed";
        let id = string(item, "id");
        let (event, summary_index) = if name == "agent_message" && completed {
            let Some(text) = item.get("text").and_then(Value::as_str) else {
                gap(&mut output, &[AssistantMessage], Malformed, line);
                continue;
            };
            let mut event = positioned(AssistantMessage, Agent);
            event.text = Some(text.to_owned());
            event.phase = string(item, "phase").map(str::to_owned);
            if item
                .get("phase")
                .is_some_and(|phase| !phase.is_null() && event.phase.is_none())
            {
                gap(&mut output, &[AssistantMessage], Malformed, line);
            }
            let index = anchor(record.line, AssistantMessage, &event);
            (event, index)
        } else if super::transcript::is_tool_item(name) && !matches!(name, "plan" | "todo_list") {
            let mut event = if completed {
                positioned(ToolResult, Harness)
            } else {
                positioned(ToolCall, Agent)
            };
            event.name = Some(name.to_owned());
            event.call_id = id.map(str::to_owned);
            if let Some(id) = id {
                actions
                    .entry(id)
                    .or_default()
                    .push((output.events.len(), item));
            } else {
                gap(&mut output, &[ToolCall, ToolResult], Malformed, line);
            }
            // The start inherits the completion's index only after a unique join.
            let index = completed
                .then(|| anchor(record.line, ToolCall, &event))
                .flatten();
            if completed {
                let outcome = tool_outcome(item).unwrap_or_else(|| {
                    gap(&mut output, &[ToolResult], Malformed, line);
                    ObservationOutcome::Unknown
                });
                event.outcome = Some(outcome);
            }
            (event, index)
        } else {
            continue;
        };
        let mut event = event;
        event.source_id = id.map(str::to_owned);
        output.events.push(LocatedObservation {
            event,
            summary_index,
        });
    }

    for occurrences in actions.values() {
        match *occurrences.as_slice() {
            [(index, _)] if output.events[index].event.kind == ToolCall => {
                let line = output.events[index].event.line;
                gap(&mut output, &[ToolResult], Uncorrelated, line);
            }
            [_] => gap(&mut output, &[ToolCall], Uncorrelated, None),
            [(start, start_item), (end, end_item)]
                if compatible(&output.events[start].event, &output.events[end].event)
                    && inputs_agree(start_item, end_item)
                    && input
                        .gap
                        .is_none_or(|gap| gap.line > output.events[end].event.line) =>
            {
                output.events[start].summary_index = output.events[end].summary_index;
            }
            _ => {
                let line = output.events[occurrences[0].0].event.line;
                gap(&mut output, &[ToolCall, ToolResult], Uncorrelated, line);
                // Keep each item's source ID and position while withholding the ambiguous join.
                for &(index, _) in occurrences {
                    output.events[index].event.call_id = None;
                }
            }
        }
    }
    output
}

fn compatible(first: &ObservationEvent, second: &ObservationEvent) -> bool {
    first.kind == ToolCall && second.kind == ToolResult && first.name == second.name
}

fn inputs_agree(start: &Map<String, Value>, end: &Map<String, Value>) -> bool {
    ["command", "cwd", "changes"].into_iter().all(|key| {
        start
            .get(key)
            .filter(|value| !value.is_null())
            .zip(end.get(key).filter(|value| !value.is_null()))
            .is_none_or(|(a, b)| a == b)
    })
}

fn tool_outcome(item: &Map<String, Value>) -> Option<ObservationOutcome> {
    use ObservationOutcome::{Failed, Succeeded, Unknown};
    let status = match item.get("status").filter(|value| !value.is_null()) {
        Some(value) => Some(value.as_str()?),
        None => None,
    };
    let exit = match item.get("exit_code").filter(|value| !value.is_null()) {
        Some(value) => Some(value.as_i64()?),
        None => None,
    };
    Some(match (status, exit) {
        (Some("failed"), _) | (None | Some("completed"), Some(..=-1 | 1..)) => Failed,
        (None, Some(0)) | (Some("completed"), _) => Succeeded,
        (None, None) => Unknown,
        _ => return None,
    })
}

fn gap(
    output: &mut RoundObservations,
    kinds: &[ObservationKind],
    reason: CoverageGapReason,
    line: Option<u32>,
) {
    for &kind in kinds {
        output.add_gap(
            kind,
            ObservationGap {
                reason,
                line,
                block: None,
            },
        );
    }
}

fn string<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
}
#[cfg(test)]
mod tests {
    use crate::adapters::adapter_for;
    use crate::adapters::observations::{
        PositionedInput, RoundObservations, read_positioned_jsonl,
    };
    use crate::core::{
        CoverageGapReason::{Interrupted, Uncorrelated},
        Harness,
        ObservationKind::*,
        ObservationOutcome::{Completed, Failed, Succeeded},
    };

    fn observe(records: &[&str], round: u32) -> (PositionedInput, RoundObservations) {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), records.join("\n")).unwrap();
        let input = read_positioned_jsonl(file.path());
        let adapter = adapter_for(Harness::resolve("codex").unwrap());
        let output = adapter.read_observations(&input, round);
        (input, output)
    }

    const THREAD: &str = r#"{"type":"thread.started","thread_id":"s"}"#;
    const TURN: &str = r#"{"type":"turn.started"}"#;
    const END: &str = r#"{"type":"turn.completed","usage":{}}"#;
    const REQUEST: &str = r#"{"type":"item.completed","item":{"id":"q","type":"agent_message","phase":"final_answer","text":"Please switch to Plan Mode."}}"#;
    const ANSWER: &str = r#"{"type":"item.completed","item":{"id":"a","type":"agent_message","phase":"final_answer","text":"Done."}}"#;
    const READ1_START: &str = r#"{"type":"item.started","item":{"id":"r1","type":"command_execution","status":"in_progress","command":"cat README","cwd":"/project"}}"#;
    const READ2_START: &str = r#"{"type":"item.started","item":{"id":"r2","type":"command_execution","command":"head README"}}"#;
    const READ1_END: &str = r#"{"type":"item.completed","item":{"id":"r1","type":"command_execution","status":"completed","exit_code":0,"command":"cat README","aggregated_output":"ok"}}"#;
    const READ2_END: &str = r#"{"type":"item.completed","item":{"id":"r2","type":"command_execution","status":"failed","exit_code":2}}"#;
    const CHANGE: &str = r#"{"type":"item.completed","item":{"id":"patch","type":"file_change","status":"completed","changes":[{"path":"README","kind":"update"}]}}"#;

    #[test]
    fn codex_final_answer_phase_does_not_end_turn() {
        let (_, read) = observe(
            &[
                THREAD,
                TURN,
                REQUEST,
                READ1_START,
                READ1_END,
                READ2_START,
                READ2_END,
                ANSWER,
                END,
            ],
            1,
        );
        assert_eq!(
            read.events
                .iter()
                .map(|item| (item.event.kind, item.event.line))
                .collect::<Vec<_>>(),
            [
                (AssistantMessage, Some(3)),
                (ToolCall, Some(4)),
                (ToolResult, Some(5)),
                (ToolCall, Some(6)),
                (ToolResult, Some(7)),
                (AssistantMessage, Some(8)),
                (TurnEnd, Some(9))
            ]
        );
        let first = &read.events[0].event;
        assert_eq!(first.text.as_deref(), Some("Please switch to Plan Mode."));
        assert_eq!(first.phase.as_deref(), Some("final_answer"));
        assert_eq!(read.events[5].event.phase, first.phase);
        assert_eq!(read.events[6].event.outcome, Some(Completed));
        assert!(read.terminal_seen && read.gaps.is_empty());
        assert!(
            read.events
                .iter()
                .all(|event| event.event.session_id.as_deref() == Some("s"))
        );

        for (later, terminal) in [
            (END, Some(Completed)),
            (CHANGE, None),
            (
                r#"{"type":"turn.failed","error":{"message":"aborted"}}"#,
                Some(Failed),
            ),
            (r#"{"type":"turn.completed""#, None),
        ] {
            let (input, read) = observe(&[THREAD, TURN, REQUEST, later], 1);
            assert_eq!(read.events[0].event.phase, first.phase);
            assert_eq!(
                read.events
                    .iter()
                    .find(|item| item.event.kind == TurnEnd)
                    .and_then(|item| item.event.outcome),
                terminal
            );
            if later == CHANGE {
                assert_eq!(read.events[1].event.kind, ToolResult);
                assert!(!read.terminal_seen);
            }
            if terminal == Some(Failed) {
                assert_eq!(read.gaps[&TurnEnd].reason, Interrupted);
            }
            if let Some(gap) = input.gap {
                assert_eq!(gap.line, Some(4));
                assert!(!read.terminal_seen);
            }
        }
    }

    #[test]
    fn codex_action_results_keep_distinct_native_positions() {
        let (input, read) = observe(
            &[
                THREAD,
                TURN,
                READ1_START,
                READ2_START,
                READ2_END,
                READ1_END,
                CHANGE,
                END,
            ],
            3,
        );
        let action = &read.events[0];
        assert_eq!(action.event.call_id.as_deref(), Some("r1"));
        assert_eq!(action.event.round, 3);
        assert_eq!(action.event.line, Some(3));
        assert_eq!(action.summary_index, Some(1));
        let close = &read.events[3];
        assert_eq!(close.event.line, Some(6));
        assert_eq!(close.event.call_id, action.event.call_id);
        assert_eq!(close.summary_index, action.summary_index);
        assert_eq!(close.event.outcome, Some(Succeeded));
        assert_eq!(read.events[2].event.outcome, Some(Failed));
        let raw = |event: &crate::core::ObservationEvent| {
            &input
                .records
                .iter()
                .find(|record| Some(record.line) == event.line)
                .unwrap()
                .object["item"]
        };
        assert_eq!(raw(&action.event)["cwd"], "/project");
        assert_eq!(raw(&close.event)["status"], "completed");
        assert_eq!(raw(&close.event)["exit_code"], 0);
        assert_eq!(raw(&read.events[4].event)["changes"][0]["path"], "README");
        assert_eq!(read.gaps[&ToolCall].reason, Uncorrelated);
        assert_eq!(read.gaps[&ToolCall].line, None);
        assert!(!read.gaps.contains_key(&ToolResult));
        assert_eq!(read.events[4].event.kind, ToolResult);
        assert_eq!(read.events[4].event.line, Some(7));

        let (_, resumed) = observe(&[THREAD, TURN, READ1_START, READ1_END, END], 4);
        assert_eq!(resumed.events[0].event.call_id, action.event.call_id);
        assert_eq!(resumed.events[0].event.round, 4);
        assert!(resumed.gaps.is_empty());
        let (_, ambiguous) = observe(
            &[
                THREAD,
                TURN,
                READ1_START,
                READ1_START,
                READ2_START,
                READ1_END,
                END,
            ],
            1,
        );
        assert_eq!(ambiguous.gaps[&ToolCall].reason, Uncorrelated);
        assert_eq!(ambiguous.gaps[&ToolResult].reason, Uncorrelated);
        assert_eq!(ambiguous.events[0].event.source_id.as_deref(), Some("r1"));
        assert_eq!(ambiguous.events[0].summary_index, None);
        assert_eq!(ambiguous.events[2].event.source_id.as_deref(), Some("r2"));
        assert_eq!(ambiguous.events[2].summary_index, None);
        assert!(!ambiguous.gaps.contains_key(&AssistantMessage));
    }
    #[test]
    fn codex_malformed_and_contradictory_actions_keep_independent_results() {
        use crate::core::{CoverageGapReason::Malformed, ObservationOutcome::Unknown};

        for bad in [
            r#"{"type":"item.completed","item":{"id":"r1","type":"command_execution","status":"completed","exit_code":"bad"}}"#,
            r#"{"type":"item.completed","item":{"id":"r1","type":"command_execution","status":42,"exit_code":0}}"#,
        ] {
            let (_, read) = observe(&[THREAD, TURN, READ1_START, bad, END], 1);
            assert_eq!(read.events[1].event.outcome, Some(Unknown));
            assert_eq!(read.gaps[&ToolResult].reason, Malformed);
            assert_eq!(read.gaps[&ToolResult].line, Some(4));
        }
        for conflict in [
            r#"{"type":"item.completed","item":{"id":"r1","type":"command_execution","command":"cat CHANGELOG","status":"completed","exit_code":0}}"#,
            r#"{"type":"item.completed","item":{"id":"r1","type":"file_change","status":"completed"}}"#,
        ] {
            let (_, read) = observe(&[THREAD, TURN, READ1_START, conflict, END], 1);
            assert_eq!(read.events[0].event.call_id, None);
            assert_eq!(read.events[0].summary_index, None);
            assert_eq!(read.events[1].event.line, Some(4));
            assert_eq!(read.events[1].event.source_id.as_deref(), Some("r1"));
            assert_eq!(read.gaps[&ToolResult].reason, Uncorrelated);
        }
    }

    #[test]
    fn codex_invalid_boundaries_leave_prefix_observable() {
        for end in [
            r#"{"type":"turn.completed","usage":[]}"#,
            r#"{"type":"turn.completed","turn_id":"foreign"}"#,
            r#"{"type":"turn.completed","thread_id":"foreign"}"#,
        ] {
            let (_, read) = observe(
                &[
                    THREAD,
                    r#"{"type":"turn.started","turn_id":"active"}"#,
                    REQUEST,
                    end,
                ],
                1,
            );
            assert_eq!(read.events[0].event.line, Some(3));
            assert_eq!(read.events[0].event.turn_id.as_deref(), Some("active"));
            assert!(!read.terminal_seen);
            assert!(read.events.iter().all(|item| item.event.kind != TurnEnd));
            assert_eq!(read.gaps[&TurnEnd].line, Some(4));
        }
        let (_, missing_start) = observe(&[THREAD, REQUEST, END], 1);
        assert_eq!(missing_start.events[1].event.outcome, Some(Completed));
        assert!(missing_start.gaps.contains_key(&TurnEnd));
        let (_, duplicated_end) = observe(&[THREAD, TURN, REQUEST, END, END], 1);
        assert_eq!(duplicated_end.events[1].event.outcome, Some(Completed));
        assert_eq!(duplicated_end.gaps[&TurnEnd].line, Some(4));
    }
}
