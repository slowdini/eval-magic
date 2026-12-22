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
