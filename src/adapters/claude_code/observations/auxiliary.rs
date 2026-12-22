//! Native mode history, interaction requests and launch facts.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{
    ResultEvent, TranscriptRecord, add_gap, decode, malformed_record, native_id, positioned_event,
    terminal_succeeded, transition_observations,
};
use crate::adapters::claude_code::transcript::classify_tool_result;
use crate::adapters::observations::{
    HostAbortSource, HostAbortStderr, HostPermissionAbort, LocatedObservation, ObservationGap,
    PositionedInput, PositionedRecord, RoundObservations, ToolInventory,
};
use crate::adapters::transcript::ToolResultOutcome;
use crate::core::{
    CoverageGapReason::{Malformed, Missing, Uncorrelated},
    ObservationActor, ObservationKind,
    ObservationKind::{InitialMode, ModeChange, Question, ToolCall, ToolResult, TurnEnd},
    ObservationOutcome,
};

const HOST_ABORT: &str = "Tool permission request failed: AbortError: Stream closed";

pub(crate) const HOST_ABORT_STDERR: HostAbortStderr = HostAbortStderr {
    filename: "claude-stderr.log",
    marker: HOST_ABORT.as_bytes(),
};

pub(crate) const AUXILIARY_KINDS: &[ObservationKind] = &[
    InitialMode,
    ModeChange,
    Question,
    TurnEnd,
    ObservationKind::PlanDraft,
    ObservationKind::PlanRevision,
    ObservationKind::TransitionAttempt,
    ObservationKind::TransitionOutcome,
];

pub(crate) fn auxiliary_observations(
    input: &PositionedInput,
    round: u32,
    primary: &RoundObservations,
) -> RoundObservations {
    let mut output = transition_observations(primary);
    if let Some(&gap) = primary.gaps.get(&ToolCall) {
        output.add_gap(Question, gap);
    }

    let mut modes = BTreeMap::new();
    let single_session = (primary.session_ids.len() == 1)
        .then(|| primary.session_ids.first())
        .flatten();
    let mut init_seen = false;
    let mut terminal_line = None;
    for record in &input.records {
        let field = |key| record.object.get(key).and_then(Value::as_str);
        match (field("type"), field("subtype")) {
            (Some("system"), Some("init" | "status")) => {
                let init = field("subtype") == Some("init");
                if !init && !record.object.contains_key("permissionMode") {
                    continue;
                }
                let kind = if init { InitialMode } else { ModeChange };
                if init && !init_seen {
                    output.launch_facts.tool_inventory = read_tool_inventory(record);
                }
                let mut event = positioned_event(record, round, kind, None);
                let current_mode = match field("permissionMode") {
                    Some("plan") => Some("plan"),
                    Some("acceptEdits" | "auto" | "bypassPermissions" | "default" | "dontAsk") => {
                        Some("act")
                    }
                    _ => None,
                };
                let session = event.session_id.as_ref().or(single_session);
                let previous = if session.is_some() || primary.session_ids.len() < 2 {
                    modes.insert(session.cloned(), current_mode).flatten()
                } else {
                    add_gap(&mut output, kind, Uncorrelated, Some(record.line), None);
                    None
                };
                let first_init = init && !std::mem::replace(&mut init_seen, true);
                if init && !first_init || current_mode.is_none() {
                    let reason = if init && !record.object.contains_key("permissionMode") {
                        Missing
                    } else {
                        Malformed
                    };
                    add_gap(&mut output, kind, reason, Some(record.line), None);
                    continue;
                }
                if !init && current_mode == previous {
                    continue;
                }
                event.mode = current_mode.map(str::to_owned);
                if !init {
                    event.name = Some("status".into());
                    event.outcome = Some(if previous.is_some() {
                        ObservationOutcome::Succeeded
                    } else {
                        ObservationOutcome::Unknown
                    });
                    if !init_seen {
                        add_gap(&mut output, InitialMode, Missing, Some(record.line), None);
                    }
                }
                output.events.push(LocatedObservation {
                    event,
                    summary_index: None,
                });
            }
            (Some("result"), _) => {
                terminal_line = None;
                let Some(outcome) = terminal_outcome(record) else {
                    add_gap(&mut output, TurnEnd, Malformed, Some(record.line), None);
                    continue;
                };
                if outcome == ObservationOutcome::Failed
                    && (record
                        .object
                        .get("errors")
                        .and_then(Value::as_array)
                        .is_some_and(|errors| errors.iter().any(has_abort_text))
                        || record.object.get("result").is_some_and(has_abort_text))
                {
                    note_host_abort(&mut output, record.line, None);
                }
                let mut event = positioned_event(record, round, TurnEnd, None);
                event.outcome = Some(outcome);
                terminal_line = Some(record.line);
                output.events.push(LocatedObservation {
                    event,
                    summary_index: None,
                });
            }
            (Some("assistant"), _) => read_questions(record, round, &mut output),
            (Some("user"), _) => {
                if let Ok(typed) = decode::<TranscriptRecord>(record) {
                    for (index, block) in typed.blocks().iter().enumerate() {
                        if block.get("type").and_then(Value::as_str) == Some("tool_result")
                            && classify_tool_result(block) == ToolResultOutcome::Failed
                            && let Some(content) = block.get("content")
                            && (has_abort_text(content)
                                || content.as_array().is_some_and(|parts| {
                                    parts
                                        .iter()
                                        .any(|part| part.get("text").is_some_and(has_abort_text))
                                }))
                        {
                            note_host_abort(&mut output, record.line, Some(index as u32));
                        }
                    }
                }
            }
            (None | Some(""), _) => malformed_record(&mut output, AUXILIARY_KINDS, record.line),
            _ => {}
        }
    }

    if !init_seen && !output.gaps.contains_key(&InitialMode) {
        add_gap(&mut output, InitialMode, Missing, input.next_line, None);
    }
    output.terminal_seen = terminal_line.is_some_and(|line| {
        primary
            .events
            .iter()
            .all(|item| item.event.line <= Some(line))
            && output
                .events
                .iter()
                .all(|item| item.event.line <= Some(line))
    });
    attribute_changes(input, primary, &mut output);
    output
}

fn read_tool_inventory(record: &PositionedRecord) -> Option<ToolInventory> {
    let entries = record.object.get("tools")?.as_array()?;
    let names: Vec<_> = entries
        .iter()
        .filter_map(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .collect();
    Some(ToolInventory {
        complete: names.len() == entries.len(),
        tools: names.into_iter().map(str::to_owned).collect(),
        line: record.line,
    })
}

fn has_abort_text(value: &Value) -> bool {
    value.as_str().is_some_and(|text| text.contains(HOST_ABORT))
}

fn note_host_abort(output: &mut RoundObservations, line: u32, block: Option<u32>) {
    output
        .launch_facts
        .host_permission_abort
        .get_or_insert(HostPermissionAbort {
            source: HostAbortSource::Transcript,
            line,
            block,
        });
}

fn terminal_outcome(record: &PositionedRecord) -> Option<ObservationOutcome> {
    use ObservationOutcome::{Completed, Failed};
    let event = decode::<ResultEvent>(record).ok()?;
    if terminal_succeeded(record, &event) {
        return Some(Completed);
    }
    let subtype = record.object.get("subtype").and_then(Value::as_str);
    let known_error = matches!(
        subtype,
        Some(
            "error_during_execution"
                | "error_max_turns"
                | "error_max_budget_usd"
                | "error_max_structured_output_retries"
        )
    );
    (event.is_error == Some(true) || known_error).then_some(Failed)
}

fn read_questions(record: &PositionedRecord, round: u32, output: &mut RoundObservations) {
    let Ok(typed) = decode::<TranscriptRecord>(record) else {
        return;
    };
    for (index, block) in typed.blocks().iter().enumerate() {
        if block.get("type").and_then(Value::as_str) != Some("tool_use")
            || block.get("name").and_then(Value::as_str) != Some("AskUserQuestion")
        {
            continue;
        }
        let mut event = positioned_event(record, round, Question, Some((index, block)));
        event.name = Some("AskUserQuestion".into());
        event.call_id = native_id(block.get("id"));
        if event.call_id.is_none() {
            add_gap(output, Question, Malformed, event.line, event.block);
            continue;
        }
        let questions = block
            .get("input")
            .and_then(|input| input.get("questions"))
            .and_then(Value::as_array)
            .filter(|questions| !questions.is_empty());
        let Some(questions) = questions else {
            add_gap(output, Question, Malformed, event.line, event.block);
            continue;
        };
        for question in questions {
            let text = question
                .get("question")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty());
            let Some(text) = text else {
                add_gap(output, Question, Malformed, event.line, event.block);
                continue;
            };
            event.text = Some(text.to_owned());
            output.events.push(LocatedObservation {
                event: event.clone(),
                summary_index: None,
            });
        }
    }
}

fn attribute_changes(
    input: &PositionedInput,
    primary: &RoundObservations,
    output: &mut RoundObservations,
) {
    use ObservationKind::{TransitionAttempt, TransitionOutcome};
    use ObservationOutcome::Succeeded;

    if primary.session_ids.len() != 1 {
        return;
    }
    let earliest_gap = input
        .gap
        .into_iter()
        .chain(
            [ToolCall, ToolResult]
                .iter()
                .filter_map(|kind| primary.gaps.get(kind).copied()),
        )
        .chain(
            [
                TransitionAttempt,
                TransitionOutcome,
                InitialMode,
                ModeChange,
            ]
            .iter()
            .filter_map(|kind| output.gaps.get(kind).copied()),
        )
        .reduce(ObservationGap::earliest);
    let results: BTreeMap<_, _> = output
        .events
        .iter()
        .filter_map(|item| {
            (item.event.kind == TransitionOutcome && item.event.outcome == Some(Succeeded))
                .then_some((item.summary_index?, item.event.line?))
        })
        .collect();
    let attempts: Vec<_> = output
        .events
        .iter()
        .filter_map(|item| {
            (item.event.kind == TransitionAttempt).then_some((
                item.event.line?,
                item.summary_index,
                &item.event,
            ))
        })
        .collect();
    let boundaries: Vec<_> = output
        .events
        .iter()
        .filter(|item| matches!(item.event.kind, InitialMode | ModeChange | TurnEnd))
        .filter_map(|item| item.event.line)
        .collect();

    // Collect links before changing the status events. A result can arrive after the
    // status, provided no intervening transition or gap undermines the correlation.
    let links: BTreeMap<_, _> = boundaries
        .windows(2)
        .filter_map(|pair| {
            let [prior, current] = [pair[0], pair[1]];
            let start = attempts.partition_point(|(line, _, _)| *line <= prior);
            let (line, index, call) = attempts.get(start)?;
            let confirming_line = (*results.get(&(*index)?)?).max(current);
            let next_attempt = attempts.get(start + 1);
            let next_boundary = boundaries.get(boundaries.partition_point(|line| *line <= current));
            if *line >= current
                || next_attempt.is_some_and(|(line, _, _)| *line <= confirming_line)
                || next_boundary.is_some_and(|line| *line <= confirming_line)
                || earliest_gap.is_some_and(|gap| gap.line <= Some(confirming_line))
            {
                return None;
            }
            Some((current, (call.mode.clone(), call.call_id.clone())))
        })
        .collect();
    for item in &mut output.events {
        let event = &mut item.event;
        if event.kind == ModeChange
            && event.outcome == Some(Succeeded)
            && let Some((mode, id)) = event.line.and_then(|line| links.get(&line))
            && mode == &event.mode
        {
            event.initiator = Some(ObservationActor::Agent);
            event.call_id = id.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::descriptor::TranscriptSection;
    use crate::adapters::observations::read_positioned_jsonl;
    use crate::core::CoverageGapReason;
    use serde_json::json;
    use std::fs;

    fn read_auxiliary(records: &[Value]) -> RoundObservations {
        let transcript: TranscriptSection = serde_json::from_value(json!({
            "events_filename": "custom.jsonl",
            "parser": "claude-stream-json",
            "observation_reader": "claude-stream-json"
        }))
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("custom.jsonl");
        let raw = records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&path, raw).unwrap();
        transcript.read_observations(&read_positioned_jsonl(&path), 2)
    }

    #[test]
    fn claude_mode_changes_require_native_status_and_unique_attribution() {
        use crate::core::ObservationActor::{Agent, Harness};
        use ObservationKind::*;
        use ObservationOutcome::*;
        let init =
            json!({"type":"system","subtype":"init","session_id":"sid","permissionMode":"default"});
        let status =
            json!({"type":"system","subtype":"status","session_id":"sid","permissionMode":"plan"});
        let terminal =
            json!({"type":"result","subtype":"success","session_id":"sid","result":"Closing text"});
        let mut enter = call("enter", "sid");
        enter["message"]["content"][0]["name"] = json!("EnterPlanMode");
        let succeeded = result("enter", "sid", "ok", None);
        let failed = result("enter", "sid", "rejected", Some(json!(true)));
        let wrong_session = result("enter", "other", "ok", None);
        let mut duplicate = enter.clone();
        duplicate["message"]["content"][0]["id"] = json!("second");
        let malformed = json!({"type":"system","subtype":"status","session_id":"sid","permissionMode":"vendor-specific"});
        for (after_init, expected) in [
            (vec![enter.clone(), succeeded.clone()], None),
            (
                vec![
                    enter.clone(),
                    status.clone(),
                    succeeded.clone(),
                    status.clone(),
                ],
                Some((3, Succeeded, Some(Agent))),
            ),
            (vec![status.clone()], Some((2, Succeeded, None))),
            (
                vec![enter.clone(), failed, status.clone()],
                Some((4, Succeeded, None)),
            ),
            (
                vec![enter.clone(), duplicate, status.clone(), succeeded.clone()],
                Some((4, Succeeded, None)),
            ),
            (
                vec![enter.clone(), wrong_session, status.clone()],
                Some((4, Succeeded, None)),
            ),
            (
                vec![enter.clone(), malformed, status.clone(), succeeded.clone()],
                Some((4, Unknown, None)),
            ),
            (
                vec![
                    status.clone(),
                    enter.clone(),
                    succeeded.clone(),
                    status.clone(),
                ],
                Some((2, Succeeded, None)),
            ),
        ] {
            let records = [vec![init.clone()], after_init, vec![terminal.clone()]].concat();
            let native = read_auxiliary(&records);
            let events = |kind| {
                native
                    .events
                    .iter()
                    .filter(move |item| item.event.kind == kind)
            };
            let initial = &events(InitialMode).next().expect("native init mode").event;
            assert_eq!(
                (initial.mode.as_deref(), initial.actor, initial.initiator),
                (Some("act"), Harness, None)
            );
            let changes: Vec<_> = events(ModeChange).map(|item| &item.event).collect();
            assert_eq!(
                changes
                    .iter()
                    .map(|event| (event.line.unwrap(), event.outcome.unwrap(), event.initiator))
                    .collect::<Vec<_>>(),
                expected.into_iter().collect::<Vec<_>>(),
                "{records:?}"
            );
            for event in changes {
                assert_eq!(event.mode.as_deref(), Some("plan"));
                assert_eq!(event.call_id.as_deref(), event.initiator.map(|_| "enter"));
            }
            let end = &events(TurnEnd).next().expect("native terminal").event;
            assert_eq!(
                (end.line, end.outcome, end.actor),
                (Some(records.len() as u32), Some(Completed), Harness)
            );
            assert_eq!(events(ToolCall).count(), events(TransitionAttempt).count());
            assert!(events(TransitionOutcome).count() <= events(ToolResult).count());
            assert!(
                native
                    .events
                    .windows(2)
                    .all(|pair| pair[0].event.line <= pair[1].event.line)
            );
        }
        let native = read_auxiliary(&[status.clone(), status]);
        let report = &native
            .events
            .iter()
            .find(|item| item.event.kind == ModeChange)
            .unwrap()
            .event;
        assert_eq!(
            (report.name.as_deref(), report.outcome, report.initiator),
            (Some("status"), Some(Unknown), None)
        );
        assert_eq!(native.gaps[&InitialMode].reason, CoverageGapReason::Missing);
        assert!(!native.events.iter().any(|item| item.event.kind == TurnEnd));
    }

    #[test]
    fn claude_auxiliary_reader_keeps_native_questions_and_failed_ends() {
        use ObservationKind::*;
        let native = read_auxiliary(&[
            json!({"type":"system","subtype":"init","session_id":"sid","permissionMode":"plan"}),
            json!({"type":"assistant","message":{"content":[
                {"type":"text","text":"Should I continue?"},
                {"type":"tool_use","id":"question","name":"AskUserQuestion","input":{"questions":[
                    {"question":"Which format?","header":"Format","options":[{"label":"JSON","description":"Use JSON"},{"label":"TOML","description":"Use TOML"}],"multiSelect":false}
                ]}},
                {"type":"tool_use","id":"broken","name":"AskUserQuestion","input":{"questions":[{"header":"Missing question text"}]}},
                {"type":"tool_use","name":"AskUserQuestion","input":{"questions":[{"question":"Missing call id?"}]}}
            ]}}),
            json!({"type":"result","subtype":"error_max_turns","is_error":true,"errors":["Tool permission request failed: AbortError: Stream closed"]}),
        ]);
        let events = |kind| {
            native
                .events
                .iter()
                .filter(move |item| item.event.kind == kind)
        };
        let initial = &events(InitialMode).next().expect("initial plan mode").event;
        assert_eq!(
            (initial.mode.as_deref(), initial.initiator),
            (Some("plan"), None)
        );
        let question = &events(Question).next().expect("structured question").event;
        assert_eq!(
            (
                question.line,
                question.block,
                question.text.as_deref(),
                question.call_id.as_deref()
            ),
            (Some(2), Some(1), Some("Which format?"), Some("question"))
        );
        assert_eq!(events(Question).count(), 1);
        assert_eq!(native.gaps[&Question].block, Some(2));
        assert_eq!(events(Reply).count(), 0);
        let end = &events(TurnEnd)
            .next()
            .expect("explicit failed terminal")
            .event;
        assert_eq!(
            (end.line, end.outcome),
            (Some(3), Some(ObservationOutcome::Failed))
        );
    }

    #[test]
    fn claude_mode_baselines_do_not_cross_native_sessions() {
        let native = read_auxiliary(&[
            json!({"type":"system","subtype":"init","session_id":"original","permissionMode":"default"}),
            json!({"type":"system","subtype":"status","session_id":"different","permissionMode":"plan"}),
        ]);
        let change = &native
            .events
            .iter()
            .find(|item| item.event.kind == ModeChange)
            .unwrap()
            .event;
        assert_eq!(change.outcome, Some(ObservationOutcome::Unknown));
    }

    #[test]
    fn claude_duplicate_init_withholds_attribution() {
        use ObservationKind::*;
        let init =
            json!({"type":"system","subtype":"init","session_id":"sid","permissionMode":"default"});
        let mut enter = call("entry", "sid");
        enter["message"]["content"][0]["name"] = json!("EnterPlanMode");
        let native = read_auxiliary(&[
            init.clone(),
            enter,
            init,
            result("entry", "sid", "ok", None),
            json!({"type":"system","subtype":"status","session_id":"sid","permissionMode":"plan"}),
        ]);
        let change = &native
            .events
            .iter()
            .find(|item| item.event.kind == ModeChange)
            .unwrap()
            .event;
        assert_eq!(change.outcome, Some(ObservationOutcome::Succeeded));
        assert_eq!(change.initiator, None);
        assert_eq!(native.gaps[&InitialMode].line, Some(3));
    }

    #[test]
    fn claude_launch_facts_distinguish_open_rosters_and_bound_host_abort_evidence() {
        use crate::adapters::observations::{HostAbortSource, HostPermissionAbort};

        const ABORT: &str = "Tool permission request failed: AbortError: Stream closed";
        for (tools, expected) in [
            (Value::Null, None),
            (json!("Read"), None),
            (json!([]), Some((vec![], true))),
            (json!(["Read", "Bash"]), Some((vec!["Bash", "Read"], true))),
            (
                json!(["Read", "EnterPlanMode"]),
                Some((vec!["EnterPlanMode", "Read"], true)),
            ),
            (json!(["Read", null]), Some((vec!["Read"], false))),
        ] {
            let native = read_auxiliary(&[
                json!({"type":"system","subtype":"init","permissionMode":"default","tools":tools}),
                json!({"type":"assistant","message":{"content":[{"type":"text","text":ABORT}]}}),
                json!({"type":"result","subtype":"success","result": ABORT}),
            ]);
            assert_eq!(
                native
                    .launch_facts
                    .tool_inventory
                    .as_ref()
                    .map(|inventory| {
                        assert_eq!(inventory.line, 1);
                        (
                            inventory
                                .tools
                                .iter()
                                .map(String::as_str)
                                .collect::<Vec<_>>(),
                            inventory.complete,
                        )
                    }),
                expected
            );
            assert_eq!(native.launch_facts.host_permission_abort, None);
        }
        for (record, block) in [
            (result("request", "sid", ABORT, Some(json!(true))), Some(0)),
            (
                json!({"type":"result","subtype":"error_during_execution","errors":[ABORT]}),
                None,
            ),
        ] {
            let native = read_auxiliary(&[record]);
            assert_eq!(
                native.launch_facts.host_permission_abort,
                Some(HostPermissionAbort {
                    source: HostAbortSource::Transcript,
                    line: 1,
                    block,
                })
            );
        }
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
}
