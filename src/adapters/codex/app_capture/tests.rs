use crate::adapters::{capabilities::TranscriptParser, observations::read_positioned_jsonl};
use crate::core::{ObservationKind::*, ObservationOutcome::*};
use serde_json::{Value, json};
use std::{io::Write, path::Path};

mod blocking;

fn parser() -> TranscriptParser {
    serde_json::from_str(r#""codex-app-server""#).unwrap()
}

fn capture(rows: &[Value]) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    writeln!(file, "{}", json!({"method":"thread/started","params":{"thread":{"id":"t","cwd":"/task"},"attemptId":"a","round":2}})).unwrap();
    writeln!(file, "{}", json!({"method":"turn/started","params":{"threadId":"t","turn":{"id":"v","status":"inProgress"}}})).unwrap();
    for row in rows {
        writeln!(file, "{row}").unwrap();
    }
    file
}

fn item(stage: &str, item: Value) -> Value {
    json!({"method":format!("item/{stage}"),"params":{"threadId":"t","turnId":"v","item":item}})
}

fn question(id: &str) -> Value {
    item(
        "completed",
        json!({"type":"agentMessage","phase":"final_answer","delivery":"async","id":id,
        "text":"Plan?\n- Yes","questions":[{"title":"Plan?","options":["Yes"]}]}),
    )
}

fn end(status: &str) -> Value {
    json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"v","status":status}}})
}

fn read(path: &Path) -> crate::adapters::observations::RoundObservations {
    parser().read_observations(&read_positioned_jsonl(path), 2)
}

#[test]
fn app_capture_preserves_interleaved_questions_and_actions() {
    let file = capture(&[
        question("q1"),
        item(
            "started",
            json!({"type":"commandExecution","id":"c","command":"echo yes > file","cwd":"/task"}),
        ),
        item(
            "started",
            json!({"type":"sleep","id":"s","durationMs":1000}),
        ),
        item(
            "completed",
            json!({"type":"commandExecution","id":"c","command":"echo yes > file","cwd":"/task","exitCode":0,"status":"completed","aggregatedOutput":"ok"}),
        ),
        question("q2"),
        end("completed"),
    ]);
    let native = read(file.path());
    assert!(native.gaps.is_empty(), "{:?}", native.gaps);
    assert!(native.terminal_seen);
    let events: Vec<_> = native
        .events
        .iter()
        .filter(|e| e.event.kind != AssistantMessage)
        .map(|e| {
            (
                e.event.kind,
                e.event.line.unwrap(),
                e.event.source_id.as_deref(),
                e.summary_index,
                e.event.outcome,
            )
        })
        .collect();
    assert_eq!(
        events,
        [
            (Question, 3, Some("q1"), None, None),
            (ToolCall, 4, Some("c"), Some(1), None),
            (Wait, 5, Some("s"), None, None),
            (ToolResult, 6, Some("c"), Some(1), Some(Succeeded)),
            (Question, 7, Some("q2"), None, None),
            (TurnEnd, 8, None, None, Some(Completed)),
        ]
    );
    let summary = parser().parse_full(file.path()).unwrap();
    assert_eq!(summary.tool_invocations.len(), 1);
    assert_eq!(summary.tool_invocations[0].result, Some(json!("ok")));
    assert_eq!(summary.session_id.as_deref(), Some("t"));
    assert!(
        !parser()
            .observation_support()
            .kinds
            .contains(&Acknowledgment)
    );
}

#[test]
fn app_capture_binds_the_thread_turn_and_round_and_keeps_the_prefix() {
    let mut late = end("completed");
    late["params"]["turn"]["id"] = json!("different");
    let mut other = question("wrong");
    other["params"]["threadId"] = json!("other");
    for row in [
        late,
        other,
        json!({"method":"item/completed","params":{"threadId":"t","turnId":"v","item":{"type":"commandExecution"}}}),
    ] {
        let file = capture(&[question("first"), row, end("completed")]);
        let native = read(file.path());
        assert_eq!(native.gaps[&Question].line, Some(4));
        assert!(!native.terminal_seen);
        assert_eq!(
            native
                .events
                .iter()
                .filter(|e| e.event.kind == Question)
                .count(),
            1
        );
        let stale = parser().read_observations(&read_positioned_jsonl(file.path()), 1);
        assert!(stale.events.is_empty());
        assert_eq!(stale.gaps[&TurnEnd].line, Some(1));
    }
}

#[test]
fn app_capture_distinguishes_questions_from_progress_and_cancellation_from_delivery() {
    let file = capture(&[
        json!({"method":"thread/settings/updated","params":{"threadId":"t","threadSettings":{"collaborationMode":{"mode":"plan"}}}}),
        item(
            "completed",
            json!({"type":"agentMessage","id":"message","text":"<proposed_plan>prose</proposed_plan>","delivery":"async","questions":[]}),
        ),
        json!({"method":"item/tool/requestUserInput","id":0,"params":{"threadId":"t","turnId":"v","itemId":"tool","isBlocking":true,"questions":[{"id":"scope","header":"Scope","question":"Small?"}]}}),
        json!({"method":"serverRequest/resolved","params":{"threadId":"t","requestId":0}}),
        item("completed", json!({"type":"plan","text":"Plan","id":"p"})),
        end("interrupted"),
    ]);
    let native = read(file.path());
    let events: Vec<_> = native.events.iter().map(|e| &e.event).collect();
    assert_eq!(
        events.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [
            ModeChange,
            AssistantMessage,
            Question,
            PlanPresented,
            TurnEnd
        ]
    );
    assert_eq!(events[0].actor, crate::core::ObservationActor::Runner);
    assert_eq!(events[2].source_id.as_deref(), Some("scope"));
    assert_eq!(events[2].interaction_id.as_deref(), Some("tool"));
    assert_eq!(events[3].plan_id.as_deref(), Some("p"));
    assert_eq!(events[4].outcome, Some(Interrupted));
    assert_eq!(
        native.gaps[&TurnEnd].reason,
        crate::core::CoverageGapReason::Interrupted
    );
}

fn usage(n: i64) -> Value {
    json!({"method":"thread/tokenUsage/updated","params":{"threadId":"t","turnId":"v",
        "tokenUsage":{"total":{"inputTokens":n,"cachedInputTokens":5,"outputTokens":5}}}})
}

#[test]
fn app_capture_keeps_the_latest_usage_even_without_successful_completion() {
    for status in [Some("interrupted"), Some("failed"), None] {
        let mut rows = vec![usage(40), usage(72)];
        if let Some(status) = status {
            let mut terminal = end(status);
            terminal["params"]["turn"]["durationMs"] = json!(89);
            rows.push(terminal);
        }
        let file = capture(&rows);
        let summary = parser().parse_full(file.path()).unwrap();
        assert_eq!(summary.total_tokens, Some(72), "{status:?}");
        let usage = summary.usage.unwrap();
        assert_eq!(usage.input_tokens, Some(67));
        assert_eq!(usage.cache_read_tokens, Some(5));
        assert_eq!(usage.output_tokens, Some(5));
        assert_eq!(summary.duration_ms, status.map(|_| 89));
    }
}

#[test]
fn app_capture_marks_every_signal_incomplete_from_an_unsuccessful_terminal() {
    for (status, outcome) in [("failed", Failed), ("interrupted", Interrupted)] {
        let file = capture(&[question("first"), end(status)]);
        let native = read(file.path());
        assert!(native.terminal_seen);
        assert!(
            native
                .events
                .iter()
                .any(|entry| entry.event.kind == Question && entry.event.line == Some(3))
        );
        let last = &native.events.last().unwrap().event;
        assert_eq!((last.kind, last.outcome), (TurnEnd, Some(outcome)));
        for kind in parser().observation_support().kinds {
            let gap = native
                .gaps
                .get(&kind)
                .unwrap_or_else(|| panic!("no gap for {kind:?} on {status}"));
            assert_eq!(gap.reason, crate::core::CoverageGapReason::Interrupted);
            assert_eq!(gap.line, Some(4));
        }
    }
}

#[test]
fn app_capture_preserves_dynamic_tool_failures_even_when_the_call_completed() {
    for (status, success, outcome) in [
        ("completed", false, Failed),
        ("completed", true, Succeeded),
        ("failed", true, Failed),
    ] {
        let call =
            json!({"type":"dynamicToolCall","id":"call","tool":"lookup","status":"inProgress"});
        let mut result = call.clone();
        result["status"] = json!(status);
        result["success"] = json!(success);
        let file = capture(&[
            item("started", call),
            item("completed", result),
            end("completed"),
        ]);
        let native = read(file.path());
        assert!(native.gaps.is_empty());
        let result = &native.events[1].event;
        assert_eq!(result.kind, ToolResult);
        assert_eq!(result.outcome, Some(outcome));
    }
}

#[test]
fn app_capture_uses_last_thread_total_and_carries_patch_targets() {
    let change = json!({"type":"fileChange","id":"patch","status":"completed","changes":[
        {"kind":{"type":"update","move_path":"b"},"path":"a"}]});
    let file = capture(&[
        usage(100),
        item("started", change.clone()),
        item("completed", change),
        usage(130),
        end("completed"),
    ]);
    let summary = parser().parse_full(file.path()).unwrap();
    assert_eq!(summary.total_tokens, Some(130));
    assert_eq!(summary.usage.unwrap().input_tokens, Some(125));
    let first = &summary.tool_invocations[0].args.as_ref().unwrap()["changes"][0];
    assert_eq!(first["kind"], "update");
    assert_eq!(first["move_path"], "b");
    let actions = read(file.path()).action_input.unwrap();
    for line in [4, 5] {
        let row = actions.records.iter().find(|r| r.line == line).unwrap();
        assert_eq!(row.object["item"]["cwd"], "/task");
    }
}

#[test]
fn app_capture_matches_stderr_once_per_hook_block_without_a_command_item() {
    let reason = "eval guard: blocked Bash (output redirection to a file)";
    let blocked = json!({"method":"hook/completed","params":{"threadId":"t","turnId":"v","run":{"eventName":"preToolUse","status":"blocked","entries":[{"kind":"feedback","text":reason}]}}});
    let file = capture(&[blocked.clone(), blocked, end("completed")]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("codex-events.jsonl");
    std::fs::copy(file.path(), &path).unwrap();
    std::fs::write(dir.path().join("codex-stderr.log"),format!(" ERROR codex_core::tools::router: error=Command blocked by PreToolUse hook: {reason}. Command: echo no > file\n")).unwrap();
    let denials = parser().parse_permission_denials(&path).unwrap();
    assert_eq!(denials.len(), 2);
    assert_eq!(denials.iter().filter(|d| d.command.is_some()).count(), 1);
}

#[test]
fn app_capture_live_fixture_pairs_overlapping_commands_by_id_in_source_order() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex/app-server-0.177.4.jsonl");
    let native = parser().read_observations(&read_positioned_jsonl(&path), 1);
    assert!(native.gaps.is_empty());
    let calls: Vec<_> = native
        .events
        .iter()
        .filter(|e| e.event.kind == ToolCall)
        .map(|e| (e.event.line, e.event.call_id.as_deref(), e.summary_index))
        .collect();
    assert_eq!(
        calls,
        [
            (Some(6), Some("call_read1"), Some(2)),
            (Some(7), Some("call_read2"), Some(1)),
            (Some(11), Some("call_edit"), Some(3))
        ]
    );
    assert_eq!(
        native
            .events
            .iter()
            .filter(|e| e.event.kind == Question)
            .count(),
        2
    );
    assert!(
        native
            .events
            .iter()
            .filter(|e| e.event.kind == ToolCall)
            .all(|e| e.event.timestamp.is_some())
    );
    let summary = parser().parse_full(&path).unwrap();
    assert_eq!(summary.final_text.as_deref(), Some("Done."));
    assert_eq!(summary.total_tokens, Some(60));
    assert_eq!(summary.duration_ms, Some(2233));
}

#[test]
fn app_capture_reconciles_colored_router_diagnostics_without_a_command_suffix() {
    let reason = "eval guard: blocked Bash (output redirection to a file) — use /task/tmp";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("codex-events.jsonl");
    let stderr = format!(
        "date \x1b[31mERROR\x1b[0m \x1b[2mcodex_core::tools::router\x1b[0m: error=Command blocked by PreToolUse hook: {reason}\n"
    );
    std::fs::write(dir.path().join("codex-stderr.log"), stderr).unwrap();
    for hook in [false, true] {
        let mut rows = Vec::new();
        if hook {
            rows.push(json!({"method":"hook/completed","params":{"threadId":"t","turnId":"v","run":{"eventName":"preToolUse","status":"blocked","entries":[{"kind":"feedback","text":format!("{reason}.")}]}}}));
        }
        rows.push(end("completed"));
        std::fs::copy(capture(&rows).path(), &path).unwrap();
        let denials = parser().parse_permission_denials(&path).unwrap();
        assert_eq!(denials.len(), 1);
        assert_eq!(denials[0].tool, "Bash");
    }
}

#[test]
fn only_an_echo_with_a_matching_decision_and_confirmation_stops_the_wait() {
    let decision = json!({"method":"evalMagic/decision","params":{"threadId":"t","turnId":"v","clientUserMessageId":"c",
        "record":{"id":"q","round":2,"reason":"scripted_answer","reply":"Yes","responder":null,"responder_ms":0}}});
    let echo = |id: &str| {
        item(
            "completed",
            json!({"id":"user","type":"userMessage","clientId":id,"content":[{"type":"text","text":"Yes"}]}),
        )
    };
    let delivered = json!({"method":"evalMagic/delivered","params":{"threadId":"t","turnId":"v","clientUserMessageId":"c","itemId":"q"}});
    for (rows, expected) in [
        (vec![decision.clone(), echo("c"), delivered.clone()], true),
        (
            vec![decision.clone(), echo("wrong"), delivered.clone()],
            false,
        ),
        (vec![decision.clone(), echo("c")], false),
        (
            vec![decision.clone(), echo("c"), echo("c"), delivered.clone()],
            false,
        ),
        (vec![decision, delivered], false),
    ] {
        let file = capture(&[vec![question("q")], rows, vec![end("completed")]].concat());
        let native = read(file.path());
        let reply = native.events.iter().find(|e| e.event.kind == Reply);
        assert_eq!(reply.is_some(), expected, "{native:?}");
        if let Some(reply) = reply {
            assert_eq!(reply.event.line, Some(5));
            assert_eq!(reply.event.interaction_id.as_deref(), Some("q"));
            assert_eq!(reply.event.outcome, Some(Completed));
        }
    }
}

#[test]
fn a_missed_answer_names_the_round_and_question_and_invalidates_the_attempt() {
    let file = capture(&[
        question("q1"),
        json!({"method":"evalMagic/missed","params":{"threadId":"t","turnId":"v","itemId":"q1"}}),
        end("completed"),
    ]);
    let error = super::audit(file.path(), "a", 2).unwrap_err().to_string();
    assert!(error.contains("round 2") && error.contains("q1"), "{error}");
    assert!(
        read(file.path())
            .events
            .iter()
            .all(|e| e.event.kind != Reply)
    );
    assert!(super::audit(file.path(), "old", 2).is_err());
}

#[test]
fn timeout_counts_only_started_consultations_and_uses_decisions_once() {
    let started = |id: &str, at: i64| {
        json!({"method":"evalMagic/responderStarted","params":{
            "threadId":"t","turnId":"v","itemId":id,"startedAtMs":at}})
    };
    let elapsed = |rows: &[Value]| {
        let file = capture(rows);
        super::partial_responder_time(file.path(), "a", 2, 100)
            .1
            .as_millis()
    };
    let mut rows = vec![question("q1")];
    assert_eq!(elapsed(&rows), 0);
    rows.extend([started("q1", 75), question("q2")]);
    assert_eq!(elapsed(&rows), 25);
    rows.push(
        json!({"method":"evalMagic/decision","params":{"threadId":"t","turnId":"v",
        "clientUserMessageId":"c","record":{"id":"q1","round":2,
            "reason":"responder_answer","reply":"Yes","responder":{"capture":"turn-2-request-1"},
            "responder_ms":7}}}),
    );
    assert_eq!(elapsed(&rows), 7);
    rows.push(started("q2", 90));
    assert_eq!(elapsed(&rows), 17);
    let file = capture(&rows);
    assert_eq!(
        super::partial_responder_time(file.path(), "other", 2, 100)
            .1
            .as_millis(),
        0
    );
    assert_eq!(
        super::partial_responder_time(file.path(), "a", 1, 100)
            .1
            .as_millis(),
        0
    );
    assert_eq!(elapsed(&[question("q"), started("other", 75)]), 0);
    assert_eq!(elapsed(&[question("q"), started("q", 101)]), 0);
}
