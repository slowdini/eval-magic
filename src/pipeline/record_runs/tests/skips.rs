//! When the stage declines to write: an existing record or timing file it must
//! not clobber, and a task whose transcript is missing.

use super::*;

#[test]
fn skips_existing_run_without_overwrite_then_replaces_with_it() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "crash",
            condition: "with_skill",
        }],
    );
    write_claude_events(&paths[0].outputs_dir, "New.");
    let hand_written = json!({
        "eval_id": "crash", "condition": "with_skill",
        "skill_path": "/staged/skill/SKILL.md", "prompt": "Do the crash task",
        "files": [], "final_message": "Agent-authored.", "tool_invocations": []
    });
    fs::write(&paths[0].run_record_path, hand_written.to_string()).unwrap();

    let skipped = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();
    assert_eq!(skipped.recorded, 0);
    assert_eq!(skipped.skipped_existing, 1);
    assert_eq!(
        read_run(&iter, "crash", "with_skill").final_message,
        "Agent-authored."
    );

    let replaced = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), true).unwrap();
    assert_eq!(replaced.recorded, 1);
    assert_eq!(read_run(&iter, "crash", "with_skill").final_message, "New.");
}

#[test]
fn backfills_timing_only_when_absent() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "crash",
            condition: "with_skill",
        }],
    );
    write_claude_events(&paths[0].outputs_dir, "unused");
    let conversation_path = paths[0].outputs_dir.join("conversation.json");
    let mut conversation: Value =
        serde_json::from_str(&fs::read_to_string(&conversation_path).unwrap()).unwrap();
    conversation["duration_ms"] = json!(777);
    fs::write(
        &conversation_path,
        serde_json::to_string_pretty(&conversation).unwrap(),
    )
    .unwrap();
    fs::write(
        &paths[0].timing_path,
        json!({"total_tokens": 12345, "duration_ms": 9000}).to_string(),
    )
    .unwrap();

    record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();

    // Agent-captured completion-event timing wins; not overwritten.
    let timing = read_timing_value(&iter, "crash", "with_skill");
    assert_eq!(timing["total_tokens"], json!(12345));
    assert_eq!(timing["duration_ms"], json!(9000));
    assert!(timing.get("source").is_none());

    record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), true).unwrap();

    let timing = read_timing_value(&iter, "crash", "with_skill");
    assert_eq!(timing["total_tokens"], json!(125));
    assert_eq!(timing["token_source"], json!("transcript"));
    assert_eq!(timing["duration_ms"], json!(777));
    assert_eq!(timing["duration_source"], json!("runner"));
}

#[test]
fn skips_the_run_when_its_transcript_is_missing() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "crash",
            condition: "with_skill",
        }],
    );
    // Completion metadata exists, but no transcript owns a final response.

    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();
    assert_eq!(result.recorded, 0);
    assert_eq!(result.missing_transcript, 1);
    assert_eq!(result.skipped_no_final_response, 1);
    let warning = result
        .transcript_warning(Harness::resolve("claude-code").unwrap())
        .expect("missing transcript is reported");
    assert!(
        warning.contains("1 task missing transcript evidence"),
        "{warning}"
    );
    assert!(
        warning.contains("no final response was skipped"),
        "{warning}"
    );
    assert!(!warning.contains("one-shot runs lack"), "{warning}");
    assert!(!run_exists(&iter, "crash", "with_skill"));
    assert!(!timing_exists(&iter, "crash", "with_skill"));
}

#[test]
fn reader_provenance_survives_drift_and_overwrite() {
    use crate::adapters::registry::{descriptor_digest, descriptor_value_for};
    use crate::core::fs::fnv1a_hex;

    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "drift",
            condition: "with_skill",
        }],
    );
    let codex = Harness::resolve("codex").unwrap();
    let claude = Harness::resolve("claude-code").unwrap();
    let prepared = descriptor_digest(claude);
    let current = descriptor_digest(codex);
    let conditions = iter.join("conditions.json");
    fs::write(
        &conditions,
        json!({"harness_descriptor_digest": prepared}).to_string(),
    )
    .unwrap();
    write_claude_events(&paths[0].outputs_dir, "Initial.");
    write_codex_events(&paths[0].outputs_dir, "Replayed.");
    record_runs(&iter, 1, claude, false).unwrap();
    let before = fs::read(&paths[0].run_record_path).unwrap();
    let legacy = read_run(&iter, "drift", "with_skill").observations.unwrap();
    assert_eq!(legacy.reader.primary, "claude-stream-json");
    assert_eq!(legacy.reader.effective_digest, prepared);

    fs::write(
        &conditions,
        json!({
            "harness_descriptor_digest": prepared,
            "harness_descriptor_acknowledged": [current]
        })
        .to_string(),
    )
    .unwrap();
    record_runs(&iter, 1, codex, false).unwrap();
    assert_eq!(fs::read(&paths[0].run_record_path).unwrap(), before);

    record_runs(&iter, 1, codex, true).unwrap();
    let replayed = read_run(&iter, "drift", "with_skill");
    let reader = replayed.observations.unwrap().reader;
    assert_eq!(replayed.final_message, "Replayed.");
    assert_eq!(reader.harness, "codex");
    assert_eq!(reader.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(reader.events_filename, "codex-events.jsonl");
    assert_eq!(reader.primary, "extract");
    assert_eq!(reader.prepared_digest.as_deref(), Some(prepared.as_str()));
    assert_eq!(reader.effective_digest, current);
    let mapping =
        serde_json::to_vec(&descriptor_value_for(codex)["transcript"]["extract"]).unwrap();
    assert_eq!(
        reader.mapping_digest.as_deref(),
        Some(fnv1a_hex(&mapping).as_str())
    );
}

#[test]
fn partial_selection_never_joins_attempts() {
    use crate::core::capture_attempt::{CaptureAttempt, CaptureTask, PARTIAL_OBSERVATIONS_FILE};
    use crate::pipeline::record_runs::{SelectedObservations, select_observations};

    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "retry",
            condition: "with_skill",
        }],
    );
    let task = &paths[0];
    let cell = task.run_record_path.parent().unwrap();
    let partial = cell.join(PARTIAL_OBSERVATIONS_FILE);
    let turn = task.outputs_dir.join("turn-1");
    fs::create_dir_all(&turn).unwrap();
    let transcript = turn.join("claude-events.jsonl");
    let completion = task.outputs_dir.join("conversation.json");
    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value = serde_json::from_slice(&fs::read(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["eval_root"] = json!(task.outputs_dir);
    fs::write(dispatch_path, dispatch.to_string()).unwrap();
    let harness = Harness::resolve("claude-code").unwrap();
    write_claude_events(&turn, "Historical full answer.");
    record_runs(&iter, 1, harness, false).unwrap();
    let old = read_run(&iter, "retry", "with_skill");
    assert!(matches!(
        select_observations(cell, Some(&old)).unwrap(),
        SelectedObservations::Full(_)
    ));

    let opening: ConversationEvent = serde_json::from_value(json!({
        "type": "user_message", "ordinal": 0, "round": 1, "text": "Fix this."
    }))
    .unwrap();
    let start = |id: &str, filename: &str| {
        let mut marker = CaptureAttempt::start(
            cell,
            CaptureTask::new("retry", "with_skill", None),
            id.into(),
            filename.into(),
        )
        .unwrap();
        marker
            .enter(&task.outputs_dir, &turn, &opening, None, None)
            .unwrap();
        marker
    };
    let _marker = start("second", "claude-events.jsonl");
    assert_eq!(
        record_runs(&iter, 1, harness, false)
            .unwrap()
            .partial_observations,
        0
    );
    let mut appended = fs::read_to_string(&transcript).unwrap();
    appended.push_str("{\"type\":\"result\",\"result\":\"stale prefix\"}\n");
    fs::write(&transcript, appended.as_bytes()).unwrap();
    assert_eq!(
        record_runs(&iter, 1, harness, true)
            .unwrap()
            .partial_observations,
        0
    );

    write_claude_events(&turn, "New partial answer.");
    let recorded = record_runs(&iter, 1, harness, false).unwrap();
    assert_eq!(recorded.partial_observations, 1);
    assert!(matches!(
        select_observations(cell, Some(&old)).unwrap(),
        SelectedObservations::Partial(_)
    ));
    let cached = fs::read(&partial).unwrap();
    record_runs(&iter, 1, harness, false).unwrap();
    assert_eq!(fs::read(&partial).unwrap(), cached);

    let mut tampered: Value = serde_json::from_slice(&cached).unwrap();
    tampered["condition"] = json!("without_skill");
    fs::write(&partial, tampered.to_string()).unwrap();
    assert!(matches!(
        select_observations(cell, Some(&old)).unwrap(),
        SelectedObservations::Stale
    ));
    tampered["final_message"] = json!("invented completion");
    fs::write(&partial, tampered.to_string()).unwrap();
    assert!(select_observations(cell, Some(&old)).is_err());
    fs::write(&partial, &cached).unwrap();

    let _wrong_filename = start("third", "different.jsonl");
    fs::write(
        turn.join("different.jsonl"),
        b"{\"type\":\"result\",\"result\":\"Fresh capture under another name.\"}\n",
    )
    .unwrap();
    assert_eq!(
        record_runs(&iter, 1, harness, true)
            .unwrap()
            .partial_observations,
        0
    );
    assert!(matches!(
        select_observations(cell, Some(&old)).unwrap(),
        SelectedObservations::Stale
    ));

    let mut current = start("timeout", "claude-events.jsonl");
    fs::write(&transcript, b"{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"id\":\"r\",\"name\":\"Read\"}]}}\n").unwrap();
    fs::write(
        &completion,
        json!({
            "status": "timed_out", "delivered_followups": 0, "timed_out_in_round": 1,
            "events": [opening]
        })
        .to_string(),
    )
    .unwrap();
    current
        .bind_completion(&completion, &task.outputs_dir, None)
        .unwrap();
    let timed_out = record_runs(&iter, 1, harness, true).unwrap();
    assert_eq!(timed_out.skipped_no_final_response, 1);
    assert_eq!(timed_out.partial_observations, 1);
    let SelectedObservations::Partial(timeout) = select_observations(cell, Some(&old)).unwrap()
    else {
        panic!("expected the currently attributable partial timeout");
    };
    assert_eq!(
        timeout.reason,
        crate::pipeline::record_runs::PartialReason::NoFinalResponse
    );
    assert!(timeout.observations.final_message_round.is_none());
}

#[test]
fn unread_new_prompt_keeps_old_run_but_reports_stale_evidence() {
    use crate::core::capture_attempt::{CaptureAttempt, CaptureTask};

    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "retry",
            condition: "with_skill",
        }],
    );
    let task = &paths[0];
    let cell = task.run_record_path.parent().unwrap();
    let turn = task.outputs_dir.join("turn-1");
    fs::create_dir_all(&turn).unwrap();
    let completion = task.outputs_dir.join("conversation.json");
    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value = serde_json::from_slice(&fs::read(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["eval_root"] = json!(task.outputs_dir);
    let prompt = dispatch["tasks"][0]["dispatch_prompt_path"]
        .as_str()
        .unwrap()
        .to_string();
    fs::write(&dispatch_path, dispatch.to_string()).unwrap();
    fs::write(&prompt, PROMPT_SENTINEL).unwrap();
    let harness = Harness::resolve("claude-code").unwrap();
    write_claude_events(&turn, "Historical answer.");
    record_runs(&iter, 1, harness, false).unwrap();
    let old = fs::read(&task.run_record_path).unwrap();
    let mut marker = CaptureAttempt::start(
        cell,
        CaptureTask::new("retry", "with_skill", None),
        "retry".into(),
        "claude-events.jsonl".into(),
    )
    .unwrap();
    let opening: ConversationEvent = serde_json::from_value(json!({
        "type": "user_message", "ordinal": 0, "round": 1, "text": "New prompt."
    }))
    .unwrap();
    marker
        .enter(&task.outputs_dir, &turn, &opening, None, None)
        .unwrap();
    write_claude_events_prompt_read(
        &turn,
        &prompt,
        "<tool_use_error>denied</tool_use_error>",
        "No task was read.",
    );
    marker.finish_round().unwrap();
    marker
        .bind_completion(&completion, &task.outputs_dir, None)
        .unwrap();
    let rejected = record_runs(&iter, 1, harness, true).unwrap();
    assert_eq!(rejected.skipped_prompt_unread, 1);
    assert_eq!(rejected.partial_observations, 0);
    assert!(
        rejected
            .warnings
            .iter()
            .any(|warning| warning.contains("Its planning evidence was withheld."))
    );
    assert_eq!(fs::read(&task.run_record_path).unwrap(), old);

    let mut interrupted = CaptureAttempt::start(
        cell,
        CaptureTask::new("retry", "with_skill", None),
        "torn".into(),
        "claude-events.jsonl".into(),
    )
    .unwrap();
    interrupted
        .enter(&task.outputs_dir, &turn, &opening, None, None)
        .unwrap();
    fs::remove_file(&completion).unwrap();
    write_claude_events_prompt_read(
        &turn,
        &prompt,
        "<tool_use_error>denied again</tool_use_error>",
        "No task was read.",
    );
    let transcript = turn.join("claude-events.jsonl");
    let mut corrupted = fs::read(&transcript).unwrap();
    corrupted.extend_from_slice(b"{\xc3\n");
    fs::write(transcript, corrupted).unwrap();
    let rejected = record_runs(&iter, 1, harness, false).unwrap();
    assert_eq!(rejected.skipped_incomplete_conversation, 1);
    assert_eq!(rejected.partial_observations, 0);
    assert!(!cell.join("partial-observations.json").exists());
}
