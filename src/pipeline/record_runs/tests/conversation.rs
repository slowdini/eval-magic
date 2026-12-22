use super::*;
use crate::core::ConversationStatus;

mod codex;

#[test]
fn assembles_multi_turn_run_using_codex_tokens_and_runner_duration() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "clarify",
            condition: "with_skill",
        }],
    );
    let conversation_path =
        layout::cell_dir(&iter, "clarify", "with_skill").join("conversation.json");
    fs::write(
        &conversation_path,
        serde_json::to_string_pretty(&json!({
            "status": "completed",
            "delivered_followups": 1,
            "duration_ms": 123,
            "events": [
                {"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."},
                {"type": "user_message", "ordinal": 1, "round": 2, "text": "US timezones."}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    for (round, final_text) in [(1, "Which timezone?"), (2, "Updated the date handling.")] {
        let round_dir = paths[0].outputs_dir.join(format!("turn-{round}"));
        fs::create_dir_all(&round_dir).unwrap();
        write_codex_events(&round_dir, final_text);
    }
    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value =
        serde_json::from_str(&fs::read_to_string(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["conversation_path"] =
        json!(conversation_path.to_string_lossy().to_string());
    dispatch["tasks"][0]["turns"] =
        json!([{"prompt": "US timezones.", "deliver_when": "agent_asks"}]);
    fs::write(
        &dispatch_path,
        serde_json::to_string_pretty(&dispatch).unwrap(),
    )
    .unwrap();

    let result = record_runs(&iter, 1, Harness::resolve("codex").unwrap(), false).unwrap();
    assert_eq!(result.recorded, 1);
    assert_eq!(result.missing_transcript, 0);

    let run = read_run(&iter, "clarify", "with_skill");
    assert_eq!(run.final_message, "Updated the date handling.");
    assert_eq!(
        serde_json::to_value(&run.tool_invocations).unwrap(),
        json!([
            {
                "name": "command_execution",
                "args": {"command": "bun test"},
                "ordinal": 1,
                "result": "ok"
            },
            {
                "name": "command_execution",
                "args": {"command": "bun test"},
                "ordinal": 4,
                "result": "ok"
            }
        ])
    );
    let recorded_conversation = serde_json::to_value(run.conversation.unwrap()).unwrap();
    assert!(
        recorded_conversation.get("duration_ms").is_none(),
        "run.json keeps timing in timing.json: {recorded_conversation}"
    );
    assert_eq!(
        recorded_conversation["events"],
        json!([
            {"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."},
            {"type": "tool_invocation", "ordinal": 1, "round": 1, "name": "command_execution", "args": {"command": "bun test"}, "result": "ok"},
            {"type": "assistant_message", "ordinal": 2, "round": 1, "text": "Which timezone?"},
            {"type": "user_message", "ordinal": 3, "round": 2, "text": "US timezones."},
            {"type": "tool_invocation", "ordinal": 4, "round": 2, "name": "command_execution", "args": {"command": "bun test"}, "result": "ok"},
            {"type": "assistant_message", "ordinal": 5, "round": 2, "text": "Updated the date handling."}
        ])
    );

    let timing = read_timing_value(&iter, "clarify", "with_skill");
    assert_eq!(timing["total_tokens"], 40);
    assert_eq!(timing["duration_ms"], 123);
    assert_eq!(timing["token_source"], "transcript");
    assert_eq!(timing["duration_source"], "runner");
    // Codex reports cumulative usage on a resumed turn: the last round's, not doubled.
    assert_eq!(
        timing["usage"],
        json!({"input_tokens": 20, "cache_read_tokens": 80, "output_tokens": 20})
    );
}

/// A one-shot task has no `turns` and no responder, yet ingest still rebuilds a
/// conversation for it. `assistant_message_matches` grades against that record,
/// and an `expect: absent` check treats it as a complete transcript.
#[test]
fn a_one_shot_run_conversation_grades_assistant_message_matches() {
    use crate::core::{AssertionTranscriptCheck, TranscriptExpectation};
    use crate::pipeline::grade::{
        ToolNaming, absence_unverifiable, grade_transcript_check_with_context,
    };

    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "one-shot",
            condition: "with_skill",
        }],
    );
    let round_dir = paths[0].outputs_dir.join("turn-1");
    fs::create_dir_all(&round_dir).unwrap();
    write_claude_events(&round_dir, "All tests pass.");

    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();
    assert_eq!(result.recorded, 1);
    let run = read_run(&iter, "one-shot", "with_skill");
    let conversation = run
        .conversation
        .as_ref()
        .expect("one-shot run has a conversation");

    let message_check = |pattern: &str, expect| AssertionTranscriptCheck {
        id: "msg".into(),
        check: "assistant_message_matches".into(),
        pattern: Some(pattern.into()),
        must_precede: None,
        expect,
        must_follow: None,
        write_pattern: None,
        weight: None,
    };
    let naming = ToolNaming::without_aliases(&crate::adapters::EMPTY_TOOL_VOCABULARY);
    let grade = |assertion: &AssertionTranscriptCheck| {
        grade_transcript_check_with_context(
            assertion,
            &run.tool_invocations,
            Some(conversation),
            &naming,
        )
    };

    let found = grade(&message_check("(?i)tests pass", None));
    assert!(found.passed, "{}", found.evidence);
    assert!(!grade(&message_check("(?i)sorry", None)).passed);

    let absent = message_check("(?i)sorry", Some(TranscriptExpectation::Absent));
    assert!(grade(&absent).passed);
    assert_eq!(absence_unverifiable(&absent, Some(&run)), None);
    let present_but_forbidden = message_check("tests pass", Some(TranscriptExpectation::Absent));
    assert!(!grade(&present_but_forbidden).passed);
}

#[test]
fn one_shot_task_without_its_completion_artifact_is_skipped_as_incomplete() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "one-shot",
            condition: "with_skill",
        }],
    );
    let round_dir = paths[0].outputs_dir.join("turn-1");
    fs::create_dir_all(&round_dir).unwrap();
    write_claude_events(&round_dir, "Done.");

    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value =
        serde_json::from_str(&fs::read_to_string(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["conversation_path"] = json!(
        layout::cell_dir(&iter, "one-shot", "with_skill")
            .join("conversation.json")
            .to_string_lossy()
    );
    fs::write(
        &dispatch_path,
        serde_json::to_string_pretty(&dispatch).unwrap(),
    )
    .unwrap();

    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();

    assert_eq!(result.skipped_incomplete_conversation, 1);
    assert_eq!(result.recorded, 0);
    let warning = result
        .incomplete_conversation_warning()
        .expect("missing completion artifact is reported");
    assert!(warning.contains("1 task skipped"), "{warning}");
    assert!(!warning.contains("multi-turn"), "{warning}");
    assert!(!paths[0].run_record_path.exists());
}

#[test]
fn assembles_multi_turn_run_by_summing_independent_claude_round_timing() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "clarify",
            condition: "with_skill",
        }],
    );
    let conversation_path =
        layout::cell_dir(&iter, "clarify", "with_skill").join("conversation.json");
    fs::write(
        &conversation_path,
        serde_json::to_string_pretty(&json!({
            "status": "completed",
            "delivered_followups": 1,
            "events": [
                {"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."},
                {"type": "assistant_message", "ordinal": 1, "round": 1, "text": "Which timezone?"},
                {"type": "user_message", "ordinal": 2, "round": 2, "text": "US timezones."},
                {"type": "assistant_message", "ordinal": 3, "round": 2, "text": "Done."}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    for round in [1, 2] {
        let round_dir = paths[0].outputs_dir.join(format!("turn-{round}"));
        fs::create_dir_all(&round_dir).unwrap();
        write_claude_events(&round_dir, "unused");
    }
    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value =
        serde_json::from_str(&fs::read_to_string(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["conversation_path"] =
        json!(conversation_path.to_string_lossy().to_string());
    fs::write(
        &dispatch_path,
        serde_json::to_string_pretty(&dispatch).unwrap(),
    )
    .unwrap();

    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();
    assert_eq!(result.recorded, 1);
    assert_eq!(result.missing_transcript, 0);

    let timing = read_timing_value(&iter, "clarify", "with_skill");
    assert_eq!(timing["total_tokens"], 250);
    assert_eq!(timing["duration_ms"], 60_000);
    assert_eq!(timing["token_source"], "transcript");
    assert_eq!(timing["duration_source"], "transcript");
    assert_eq!(
        timing["usage"],
        json!({
            "input_tokens": 200,
            "cache_write_tokens": 0,
            "cache_read_tokens": 10,
            "output_tokens": 40
        })
    );
}

#[test]
fn sums_claude_round_costs_across_resumed_rounds() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "clarify",
            condition: "with_skill",
        }],
    );
    let conversation_path =
        layout::cell_dir(&iter, "clarify", "with_skill").join("conversation.json");
    fs::write(
        &conversation_path,
        serde_json::to_string_pretty(&json!({
            "status": "completed",
            "delivered_followups": 1,
            "events": [
                {"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."},
                {"type": "assistant_message", "ordinal": 1, "round": 1, "text": "Which timezone?"},
                {"type": "user_message", "ordinal": 2, "round": 2, "text": "US timezones."},
                {"type": "assistant_message", "ordinal": 3, "round": 2, "text": "Done."}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    for (round, cost) in [(1, 0.25), (2, 0.5)] {
        let round_dir = paths[0].outputs_dir.join(format!("turn-{round}"));
        fs::create_dir_all(&round_dir).unwrap();
        write_claude_events_with_cost(&round_dir, "unused", cost);
    }
    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value =
        serde_json::from_str(&fs::read_to_string(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["conversation_path"] =
        json!(conversation_path.to_string_lossy().to_string());
    fs::write(
        &dispatch_path,
        serde_json::to_string_pretty(&dispatch).unwrap(),
    )
    .unwrap();

    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();
    assert_eq!(result.recorded, 1);

    let timing = read_timing_value(&iter, "clarify", "with_skill");
    assert_eq!(timing["usage"]["cost_usd"], 0.75, "{timing}");
}

#[test]
fn skips_multi_turn_run_when_conversation_shows_failed_prompt_read() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "clarify",
            condition: "with_skill",
        }],
    );
    let prompt_path = layout::cell_dir(&iter, "clarify", "with_skill").join("dispatch-prompt.txt");
    fs::write(
        &prompt_path,
        format!("{PROMPT_SENTINEL}\n\nUser request:\nFix it."),
    )
    .unwrap();
    let conversation_path =
        layout::cell_dir(&iter, "clarify", "with_skill").join("conversation.json");
    fs::write(
        &conversation_path,
        serde_json::to_string_pretty(&json!({
            "status": "completed",
            "delivered_followups": 0,
            "events": [
                {"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let round_dir = paths[0].outputs_dir.join("turn-1");
    fs::create_dir_all(&round_dir).unwrap();
    write_claude_events_prompt_read(
        &round_dir,
        &prompt_path.to_string_lossy(),
        "<tool_use_error>File is outside the allowed working directory.</tool_use_error>",
        "I could not read the prompt file.",
    );

    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value =
        serde_json::from_str(&fs::read_to_string(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["dispatch_prompt_path"] = json!(prompt_path.to_string_lossy().to_string());
    dispatch["tasks"][0]["conversation_path"] =
        json!(conversation_path.to_string_lossy().to_string());
    fs::write(
        &dispatch_path,
        serde_json::to_string_pretty(&dispatch).unwrap(),
    )
    .unwrap();

    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();

    assert_eq!(result.skipped_prompt_unread, 1);
    assert_eq!(result.recorded, 0);
    assert!(!paths[0].run_record_path.exists());
    assert!(!paths[0].timing_path.exists());
}

#[test]
fn records_runner_duration_without_partial_tokens_when_a_round_transcript_is_missing() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "clarify",
            condition: "with_skill",
        }],
    );
    let conversation_path =
        layout::cell_dir(&iter, "clarify", "with_skill").join("conversation.json");
    fs::write(
        &conversation_path,
        serde_json::to_string_pretty(&json!({
            "status": "completed",
            "delivered_followups": 1,
            "duration_ms": 321,
            "events": [
                {"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."},
                {"type": "assistant_message", "ordinal": 1, "round": 1, "text": "Which timezone?"},
                {"type": "user_message", "ordinal": 2, "round": 2, "text": "US timezones."},
                {"type": "assistant_message", "ordinal": 3, "round": 2, "text": "Done."}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let round_dir = paths[0].outputs_dir.join("turn-1");
    fs::create_dir_all(&round_dir).unwrap();
    write_codex_events(&round_dir, "unused");

    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value =
        serde_json::from_str(&fs::read_to_string(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["conversation_path"] =
        json!(conversation_path.to_string_lossy().to_string());
    fs::write(
        &dispatch_path,
        serde_json::to_string_pretty(&dispatch).unwrap(),
    )
    .unwrap();

    let result = record_runs(&iter, 1, Harness::resolve("codex").unwrap(), false).unwrap();

    assert_eq!(result.recorded, 1);
    assert_eq!(result.missing_transcript, 1);
    assert!(paths[0].run_record_path.exists());
    let run = read_run(&iter, "clarify", "with_skill");
    let observed = run.observations.expect("rounds are recorded");
    assert_eq!(observed.final_message_round, Some(1));
    assert_eq!(
        observed
            .rounds
            .iter()
            .map(|round| round.round)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(
        observed
            .events
            .iter()
            .any(|event| event.round == 1 && event.line.is_none())
    );
    assert!(observed.events.iter().any(|event| event.round == 2 && event.source == crate::core::ObservationSource::Runner));
    let timing = read_timing_value(&iter, "clarify", "with_skill");
    assert!(timing.get("total_tokens").is_none());
    assert!(timing.get("token_source").is_none());
    assert!(timing.get("usage").is_none(), "{timing}");
    assert_eq!(timing["duration_ms"], 321);
    assert_eq!(timing["duration_source"], "runner");
}

/// A task whose completion artifact is missing is only "incomplete" if it was
/// meant to have rounds. That was keyed on `turns`, which a responder-driven
/// task does not declare — so without this it would be recorded from turn 1
/// alone, as though the conversation had never been interrupted.
#[test]
fn a_responder_task_without_its_completion_artifact_is_skipped_as_incomplete() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "clarify",
            condition: "with_skill",
        }],
    );
    let round_dir = paths[0].outputs_dir.join("turn-1");
    fs::create_dir_all(&round_dir).unwrap();
    write_claude_events(&round_dir, "Which cache?");

    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value =
        serde_json::from_str(&fs::read_to_string(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["responder"] = json!({ "type": "llm" });
    dispatch["tasks"][0]["conversation_path"] = json!(
        layout::cell_dir(&iter, "clarify", "with_skill")
            .join("conversation.json")
            .to_string_lossy()
    );
    fs::write(
        &dispatch_path,
        serde_json::to_string_pretty(&dispatch).unwrap(),
    )
    .unwrap();

    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();

    assert_eq!(result.skipped_incomplete_conversation, 1);
    assert_eq!(result.recorded, 0);
    assert!(!paths[0].run_record_path.exists());
}

/// A task killed at its deadline still has rounds worth recording. Ingest
/// clones the whole conversation into `run.json` and validates it there, so the
/// run-record schema has to accept `timed_out` exactly as the conversation
/// schema does — otherwise a single hung task fails the whole ingest.
#[test]
fn records_a_run_whose_conversation_timed_out_in_a_later_round() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "clarify",
            condition: "with_skill",
        }],
    );
    let conversation_path =
        layout::cell_dir(&iter, "clarify", "with_skill").join("conversation.json");
    fs::write(
        &conversation_path,
        serde_json::to_string_pretty(&json!({
            "status": "timed_out",
            "delivered_followups": 1,
            "timed_out_in_round": 2,
            "duration_ms": 456,
            "events": [
                {"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."},
                {"type": "assistant_message", "ordinal": 1, "round": 1, "text": "Which timezone?"},
                {"type": "user_message", "ordinal": 2, "round": 2, "text": "US timezones."}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let round_dir = paths[0].outputs_dir.join("turn-1");
    fs::create_dir_all(&round_dir).unwrap();
    write_claude_events(&round_dir, "Which timezone?");

    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value =
        serde_json::from_str(&fs::read_to_string(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["responder"] = json!({ "type": "llm" });
    dispatch["tasks"][0]["conversation_path"] =
        json!(conversation_path.to_string_lossy().to_string());
    fs::write(
        &dispatch_path,
        serde_json::to_string_pretty(&dispatch).unwrap(),
    )
    .unwrap();

    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();

    assert_eq!(result.recorded, 1);
    let run = read_run(&iter, "clarify", "with_skill");
    let conversation = run.conversation.unwrap();
    assert_eq!(conversation.status, ConversationStatus::TimedOut);
    assert_eq!(conversation.timed_out_in_round, Some(2));
    assert_eq!(conversation.duration_ms, None);
    let observed = run.observations.expect("usable evidence survives timeout");
    assert_eq!(observed.final_message_round, Some(1));
    assert_eq!(observed.rounds.last().unwrap().round, 2);
    let timing = read_timing_value(&iter, "clarify", "with_skill");
    assert!(timing.get("total_tokens").is_none(), "{timing}");
    assert_eq!(timing["duration_ms"], 456);
    assert_eq!(timing["duration_source"], "runner");
}

/// The session mode each round ran in survives ingest, so a judge can tell the
/// planning rounds from the implementation.
#[test]
fn plan_mode_rounds_keep_their_mode_through_ingest() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "plan-first",
            condition: "with_skill",
        }],
    );
    let conversation_path =
        layout::cell_dir(&iter, "plan-first", "with_skill").join("conversation.json");
    fs::write(
        &conversation_path,
        serde_json::to_string_pretty(&json!({
            "status": "completed",
            "delivered_followups": 1,
            "events": [
                {"type": "user_message", "ordinal": 0, "round": 1, "text": "Add caching.", "mode": "plan"},
                {"type": "user_message", "ordinal": 1, "round": 2,
                 "text": "The plan is approved. Implement it now.",
                 "origin": {"runner": "plan_approval"}, "mode": "act"}
            ],
            "plan": {"presented_in_round": 1, "approved_in_round": 2, "signal": "plan_file"}
        }))
        .unwrap(),
    )
    .unwrap();
    for (round, final_text) in [(1, "Here is the plan."), (2, "Implemented.")] {
        let round_dir = paths[0].outputs_dir.join(format!("turn-{round}"));
        fs::create_dir_all(&round_dir).unwrap();
        write_codex_events(&round_dir, final_text);
    }
    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value =
        serde_json::from_str(&fs::read_to_string(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["conversation_path"] =
        json!(conversation_path.to_string_lossy().to_string());
    dispatch["tasks"][0]["plan_mode"] = json!(true);
    fs::write(
        &dispatch_path,
        serde_json::to_string_pretty(&dispatch).unwrap(),
    )
    .unwrap();

    let result = record_runs(&iter, 1, Harness::resolve("codex").unwrap(), false).unwrap();
    assert_eq!(result.recorded, 1);

    let run = read_run(&iter, "plan-first", "with_skill");
    let conversation = serde_json::to_value(run.conversation.unwrap()).unwrap();
    let user_turns: Vec<&Value> = conversation["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["type"] == "user_message")
        .collect();
    assert_eq!(user_turns[0]["mode"], "plan");
    assert_eq!(user_turns[1]["mode"], "act");
    assert_eq!(user_turns[1]["origin"], json!({"runner": "plan_approval"}));
    assert_eq!(conversation["plan"]["signal"], "plan_file");
}

#[test]
fn runner_shapes_keep_legacy_order_and_controls() {
    use crate::adapters::descriptor::load_descriptor;
    use crate::adapters::descriptor_adapter::DescriptorAdapter;
    use crate::pipeline::record_runs::conversation::{evidence_for_task, for_task};

    let mut descriptor = load_descriptor(
        include_str!("../../../../harnesses/codex.toml"),
        "codex.toml",
    )
    .unwrap();
    descriptor.transcript.as_mut().unwrap().observation_reader = None;
    let unmapped = DescriptorAdapter::from_descriptor(descriptor);

    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let tasks = ["one-shot", "scripted", "responder", "plan-first"].map(|eval_id| FixtureTask {
        eval_id,
        condition: "with_skill",
    });
    for (task, paths) in tasks.iter().zip(write_iteration(&iter, &tasks)) {
        let plan = task.eval_id == "plan-first";
        let followup = task.eval_id != "one-shot";
        let mut turns =
            vec![json!({"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."})];
        if followup {
            let mut turn =
                json!({"type": "user_message", "ordinal": 1, "round": 2, "text": "Go ahead."});
            if plan {
                turns[0]["mode"] = json!("plan");
                turn["mode"] = json!("act");
                turn["origin"] = json!({"runner": "plan_approval"});
            } else if task.eval_id == "responder" {
                turn["origin"] = json!({"responder": "llm", "rationale": "A reply."});
            }
            turns.push(turn);
        }
        let mut completion = json!({
            "status": "completed", "delivered_followups": u32::from(followup),
            "duration_ms": 123, "events": turns
        });
        if plan {
            completion["plan"] =
                json!({"presented_in_round": 1, "approved_in_round": 2, "signal": "plan_file"});
        }
        fs::write(
            paths.outputs_dir.join("conversation.json"),
            completion.to_string(),
        )
        .unwrap();
        for round in 1..=1 + u32::from(followup) {
            write_codex_events(&paths.outputs_dir.join(format!("turn-{round}")), "Done.");
        }
    }

    record_runs(&iter, 1, Harness::resolve("codex").unwrap(), false).unwrap();
    let dispatch: DispatchFile =
        serde_json::from_slice(&fs::read(iter.join("dispatch.json")).unwrap()).unwrap();
    for (task, dispatch_task) in tasks.iter().zip(dispatch.tasks.unwrap()) {
        let run = read_run(&iter, task.eval_id, task.condition);
        let round_count = if task.eval_id == "one-shot" { 1 } else { 2 };
        let completion = for_task(&dispatch_task).unwrap().unwrap();
        let fallback = evidence_for_task(&unmapped, &dispatch_task, &completion, None, None);
        let fallback_events = serde_json::to_value(&fallback.observations.events).unwrap();
        let fallback_coverage = serde_json::to_value(&fallback.observations.rounds).unwrap();
        assert_eq!(run.conversation.as_ref().unwrap(), &fallback.conversation);
        let conversation = serde_json::to_value(run.conversation.unwrap()).unwrap();
        let observed = serde_json::to_value(run.observations.expect(task.eval_id)).unwrap();
        let events = observed["events"].as_array().unwrap();
        let turns: Vec<_> = events
            .iter()
            .filter(|event| event["kind"] == "user_message")
            .collect();
        assert_eq!(turns.len(), round_count);
        assert_eq!(turns[0]["actor"], "user");
        assert_eq!(turns[0]["conversation_ordinal"], 0);
        assert_eq!(turns[0]["order"], "known");
        assert_eq!(observed["final_message_round"], round_count);
        assert_eq!(
            observed["rounds"][0]["coverage"]["initial_mode"]["status"],
            "unsupported"
        );
        assert_eq!(
            fallback_coverage[0]["coverage"]["tool_call"]["status"],
            "unsupported"
        );
        assert!(
            fallback_events
                .as_array()
                .unwrap()
                .iter()
                .all(|event| event["kind"] != "initial_mode" && event["kind"] != "turn_end")
        );
        for (index, chunk) in conversation["events"]
            .as_array()
            .unwrap()
            .chunks(3)
            .enumerate()
        {
            assert_eq!(chunk[0]["ordinal"], index * 3);
            assert_eq!(chunk[1]["ordinal"], index * 3 + 1);
            assert_eq!(chunk[2]["ordinal"], index * 3 + 2);
            assert_eq!(run.tool_invocations[index].ordinal as usize, index * 3 + 1);
        }
        for kind in ["tool_call", "tool_result", "assistant_message"] {
            let fallback = fallback_events
                .as_array()
                .unwrap()
                .iter()
                .find(|event| event["kind"] == kind)
                .unwrap();
            assert_eq!(fallback["order"], "unknown");
            assert_eq!(fallback["source"], "transcript");
            assert_eq!(
                fallback["conversation_ordinal"],
                if kind == "assistant_message" { 2 } else { 1 }
            );
            assert!(fallback.get("line").is_none());
            assert!(fallback.get("outcome").is_none());
            let enriched = events.iter().find(|event| event["kind"] == kind).unwrap();
            assert_eq!(
                enriched["conversation_ordinal"],
                fallback["conversation_ordinal"]
            );
            assert_eq!(
                enriched["order"],
                if kind == "tool_call" {
                    "unknown"
                } else {
                    "known"
                }
            );
        }
        if round_count == 2 {
            let actor = match task.eval_id {
                "responder" => "responder",
                "plan-first" => "runner",
                _ => "user",
            };
            assert_eq!(turns[1]["actor"], actor);
            assert_eq!(turns[1]["conversation_ordinal"], 3);
        }
        let approval = events.iter().find(|event| event["kind"] == "plan_approved");
        if task.eval_id == "plan-first" {
            assert_eq!(conversation["events"][0]["mode"], "plan");
            assert_eq!(conversation["events"][3]["mode"], "act");
            assert_eq!(
                conversation["events"][3]["origin"],
                json!({"runner": "plan_approval"})
            );
            assert_eq!(conversation["plan"]["presented_in_round"], 1);
            let approval = approval.unwrap();
            assert_eq!(approval["actor"], "runner");
            assert_eq!(approval["initiator"], "runner");
            assert_eq!(approval["round"], 2);
            assert_eq!(approval["conversation_ordinal"], 3);
            let presentation = events
                .iter()
                .find(|event| event["kind"] == "plan_presented")
                .unwrap();
            assert_eq!(presentation["round"], 1);
            assert_eq!(presentation["order"], "unknown");
            assert_eq!(presentation["name"], "plan_file");
            assert_eq!(presentation["source"], "runner");
        } else {
            assert!(approval.is_none());
        }
        assert_eq!(
            read_timing_value(&iter, task.eval_id, task.condition)["duration_ms"],
            123
        );
    }
}
