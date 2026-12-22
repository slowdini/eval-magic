use super::*;

#[test]
fn interleaved_results_keep_call_and_message_positions() {
    use crate::core::{ObservationKind, ObservationOutcome};

    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "interleaved",
            condition: "with_skill",
        }],
    );
    let outputs = &paths[0].outputs_dir;
    fs::write(
        outputs.join("conversation.json"),
        json!({
            "status": "completed", "delivered_followups": 1, "duration_ms": 240,
            "events": [
                {"type": "user_message", "round": 1, "ordinal": 0, "text": "Read it."},
                {"type": "user_message", "round": 2, "ordinal": 1, "text": "Try again.",
                 "origin": {"responder": "llm", "rationale": "Retry after failure."}}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let fixtures = [
        (1, true, "denied", "First response."),
        (2, false, "ok", "Second response."),
    ];
    for (round, is_error, content, answer) in fixtures {
        write_transcript_file(
            &outputs.join(format!("turn-{round}")),
            "claude-events.jsonl",
            jsonl(&[
                json!({"type": "system", "subtype": "init", "session_id": "native-session"}),
                json!({"type": "assistant", "uuid": "call-envelope", "timestamp": 20,
                "session_id": "native-session", "message": {"content": [
                    {"type": "tool_use", "id": "call-a", "name": "Read", "input": {"file_path": "a"}}
                ]}}),
                json!({"type": "assistant", "session_id": "native-session", "message": {
                    "content": [{"type": "text", "text": "Still checking."}]
                }}),
                json!({"type": "rate_limit_event"}),
                json!({"type": "user", "session_id": "native-session", "message": {"content": [
                    {"type": "tool_result", "tool_use_id": "call-a", "content": content, "is_error": is_error}
                ]}}),
                json!({"type": "result", "subtype": "success", "session_id": "native-session",
                   "is_error": false, "result": answer}),
            ]),
        );
    }
    let harness = Harness::resolve("claude-code").unwrap();
    record_runs(&iter, 1, harness, false).unwrap();
    let run = read_run(&iter, "interleaved", "with_skill");
    assert_eq!(run.final_message, "Second response.");
    assert_eq!(
        serde_json::to_value(run.conversation.unwrap()).unwrap(),
        json!({
            "status": "completed", "delivered_followups": 1, "events": [
                {"type": "user_message", "round": 1, "ordinal": 0, "text": "Read it."},
                {"type": "tool_invocation", "round": 1, "ordinal": 1, "name": "Read",
                 "args": {"file_path": "a"}, "result": "denied"},
                {"type": "assistant_message", "round": 1, "ordinal": 2, "text": "Still checking."},
                {"type": "assistant_message", "round": 1, "ordinal": 3, "text": "First response."},
                {"type": "user_message", "round": 2, "ordinal": 4, "text": "Try again.",
                 "origin": {"responder": "llm", "rationale": "Retry after failure."}},
                {"type": "tool_invocation", "round": 2, "ordinal": 5, "name": "Read",
                 "args": {"file_path": "a"}, "result": "ok"},
                {"type": "assistant_message", "round": 2, "ordinal": 6, "text": "Still checking."},
                {"type": "assistant_message", "round": 2, "ordinal": 7, "text": "Second response."}
            ]
        })
    );
    assert_eq!(
        run.tool_invocations
            .iter()
            .map(|tool| tool.ordinal)
            .collect::<Vec<_>>(),
        [1, 5]
    );
    let observed = run.observations.unwrap();
    let call = observed
        .events
        .iter()
        .find(|event| event.kind == ObservationKind::ToolCall)
        .unwrap();
    assert_eq!(
        call.timestamp,
        Some(crate::core::ObservationTimestamp::Number(20.into()))
    );
    assert_eq!(call.source_id.as_deref(), Some("call-envelope"));
    assert_eq!(
        observed.rounds[0].coverage[&ObservationKind::ToolResult].status,
        crate::core::SignalCoverageStatus::Complete
    );
    let first: Vec<_> = observed
        .events
        .iter()
        .filter(|event| {
            event.round == 1 && event.source == crate::core::ObservationSource::Transcript
        })
        .map(|event| {
            (
                event.kind,
                event.line,
                event.conversation_ordinal,
                event.outcome,
            )
        })
        .collect();
    assert_eq!(
        first,
        [
            (ObservationKind::ToolCall, Some(2), Some(1), None),
            (ObservationKind::AssistantMessage, Some(3), Some(2), None),
            (
                ObservationKind::ToolResult,
                Some(5),
                Some(1),
                Some(ObservationOutcome::Failed)
            ),
            (ObservationKind::AssistantMessage, Some(6), Some(3), None),
            (
                ObservationKind::TurnEnd,
                Some(6),
                None,
                Some(ObservationOutcome::Completed)
            ),
        ]
    );
    let result = observed
        .events
        .iter()
        .find(|event| event.round == 2 && event.kind == ObservationKind::ToolResult)
        .unwrap();
    assert_eq!(result.conversation_ordinal, Some(5));
    assert_eq!(result.outcome, Some(ObservationOutcome::Succeeded));
    assert_eq!(result.call_id.as_deref(), Some("call-a"));

    // The legacy parser still folds the last result into the call. Both physical
    // results remain visible, but neither is a verified link.
    let transcript = outputs.join("turn-1/claude-events.jsonl");
    let mut replay = fs::read_to_string(&transcript).unwrap();
    replay.push_str("{\"type\":\"user\",\"session_id\":\"native-session\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"call-a\",\"content\":\"duplicate\"}]}}\n");
    fs::write(transcript, replay).unwrap();
    record_runs(&iter, 1, harness, true).unwrap();
    let run = read_run(&iter, "interleaved", "with_skill");
    assert_eq!(run.tool_invocations[0].result, Some(json!("duplicate")));
    let observed = run.observations.unwrap();
    let results: Vec<_> = observed
        .events
        .iter()
        .filter(|event| event.round == 1 && event.kind == ObservationKind::ToolResult)
        .map(|event| (event.line, event.conversation_ordinal, event.outcome))
        .collect();
    assert_eq!(
        results,
        [
            (Some(5), None, Some(ObservationOutcome::Unknown)),
            (Some(7), None, Some(ObservationOutcome::Unknown))
        ]
    );
}
