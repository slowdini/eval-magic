use super::*;

#[test]
fn codex_cli_reports_missing_typed_interaction_coverage() {
    use crate::core::{ObservationKind::*, SignalCoverageStatus};
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "early-request",
            condition: "with_skill",
        }],
    );
    write_transcript_file(
        &paths[0].outputs_dir.join("turn-1"),
        "codex-events.jsonl",
        jsonl(&[
            json!({"type":"thread.started","thread_id":"s"}),
            json!({"type":"turn.started"}),
            json!({"type":"item.completed","item":{"id":"a","type":"agent_message","phase":"final_answer","text":"Please switch to Plan Mode."}}),
            json!({"type":"item.started","item":{"id":"c","type":"command_execution","command":"cat README"}}),
            json!({"type":"item.completed","item":{"id":"c","type":"command_execution","command":"cat README","status":"completed","exit_code":0,"aggregated_output":"ok"}}),
            json!({"type":"item.completed","item":{"id":"p","type":"plan_update","items":[]}}),
            json!({"type":"item/completed","item":{"id":"client","type":"plan","text":"Plan selected by client"}}),
            json!({"type":"item.completed","item":{"id":"b","type":"agent_message","phase":"final_answer","text":"Done."}}),
            json!({"type":"turn.completed","usage":{}}),
        ]),
    );
    record_runs(&iter, 1, Harness::resolve("codex").unwrap(), false).unwrap();
    let run = read_run(&iter, "early-request", "with_skill");
    assert_eq!(run.final_message, "Done.");
    let observed = run.observations.unwrap();
    assert_eq!(
        observed.reader.observation_reader.as_deref(),
        Some("codex-items")
    );
    let coverage = &observed.rounds[0].coverage;
    for kind in [
        Question,
        Acknowledgment,
        Reply,
        Wait,
        InitialMode,
        TransitionAttempt,
        TransitionOutcome,
        ModeChange,
        PlanDraft,
    ] {
        assert_eq!(coverage[&kind].status, SignalCoverageStatus::Unsupported);
        assert!(observed.events.iter().all(|event| event.kind != kind));
    }
    assert_eq!(
        observed
            .events
            .iter()
            .filter_map(|event| event.line.map(|line| (
                event.kind,
                line,
                event.conversation_ordinal
            )))
            .collect::<Vec<_>>(),
        [
            (AssistantMessage, 3, Some(1)),
            (ToolCall, 4, Some(2)),
            (ToolResult, 5, Some(2)),
            (AssistantMessage, 8, Some(3)),
            (TurnEnd, 9, None)
        ]
    );
    assert_eq!(
        observed
            .events
            .iter()
            .filter(|event| event.kind == ToolCall)
            .count(),
        1
    );
    assert_eq!(coverage[&ToolCall].status, SignalCoverageStatus::Complete);
    assert_eq!(coverage[&TurnEnd].status, SignalCoverageStatus::Complete);
    assert_eq!(
        run.tool_invocations[0].args,
        Some(json!({"command":"cat README","exit_code":0}))
    );
}
