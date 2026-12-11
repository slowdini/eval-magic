//! The plan section of a plan-mode run.

use super::*;

/// A plan-mode run's judge sees the approved plan as its own section, read
/// from the artifact the driver saved beside the round outputs.
#[test]
fn a_plan_mode_run_renders_its_plan_section() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    let outputs_dir = run_dir.join("outputs");
    fs::create_dir_all(outputs_dir.join("turn-1")).unwrap();
    fs::write(
        outputs_dir.join("plan.md"),
        "1. Add an LRU\n2. Cover eviction\n",
    )
    .unwrap();
    let mut record = serde_json::to_value(realistic_record()).unwrap();
    record["conversation"]["events"][0]["mode"] = json!("plan");
    record["conversation"]["events"][3]["mode"] = json!("act");
    record["conversation"]["events"][3]["origin"] = json!({"runner": "plan_approval"});
    record["conversation"]["plan"] = json!({
        "presented_in_round": 1,
        "approved_in_round": 2,
        "signal": "plan_file",
        "artifact_path": outputs_dir.join("plan.md").to_string_lossy()
    });
    let record: RunRecord = serde_json::from_value(record).unwrap();

    let bundle = build_evidence_bundle(
        &record,
        &run_dir.join("run.json"),
        &outputs_dir,
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap();

    for expected in [
        "## Plan",
        "Presented in round 1",
        "approved in round 2",
        "plan_file",
        "1. Add an LRU",
        "2. Cover eviction",
    ] {
        assert!(bundle.content.contains(expected), "missing {expected:?}");
    }
    let plan_at = bundle.content.find("## Plan").unwrap();
    let transcript_at = bundle.content.find("## Conversation transcript").unwrap();
    assert!(
        plan_at < transcript_at,
        "the plan precedes the transcript it came from"
    );
}

/// A plan-only run has no approval round, so the header says the session
/// ended after planning rather than naming a round that never happened.
/// The judge reads the same plan text either way.
#[test]
fn a_plan_only_run_renders_its_plan_without_an_approval_round() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    let outputs_dir = run_dir.join("outputs");
    fs::create_dir_all(&outputs_dir).unwrap();
    fs::write(outputs_dir.join("plan.md"), "1. Add an LRU\n").unwrap();

    let mut record = serde_json::to_value(realistic_record()).unwrap();
    record["conversation"]["plan"] = json!({
        "presented_in_round": 1,
        "signal": "final_message",
        "artifact_path": outputs_dir.join("plan.md").to_string_lossy()
    });
    let record: RunRecord = serde_json::from_value(record).unwrap();

    let bundle = build_evidence_bundle(
        &record,
        &run_dir.join("run.json"),
        &outputs_dir,
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap();

    assert!(bundle.content.contains("## Plan"), "{}", bundle.content);
    assert!(
        bundle.content.contains("Presented in round 1"),
        "{}",
        bundle.content
    );
    assert!(
        bundle.content.contains("the session ended after planning"),
        "{}",
        bundle.content
    );
    assert!(
        !bundle.content.contains("approved in round"),
        "no round approved this plan: {}",
        bundle.content
    );
    assert!(
        bundle.content.contains("1. Add an LRU"),
        "{}",
        bundle.content
    );
}

/// The plan artifact lives where the driver wrote it — inside the task
/// environment's outputs — which is not the directory the judge stage
/// resolves for raw harness outputs. The record's own path is what locates
/// it.
#[test]
fn the_plan_is_read_from_the_path_the_record_names() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    let outputs_dir = run_dir.join("outputs");
    fs::create_dir_all(&outputs_dir).unwrap();
    let elsewhere = temp.path().join("env-g1-with_skill/.eval-magic-outputs");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("plan.md"), "1. Add an LRU\n").unwrap();

    let mut record = serde_json::to_value(realistic_record()).unwrap();
    record["conversation"]["plan"] = json!({
        "presented_in_round": 1,
        "approved_in_round": 2,
        "signal": "plan_file",
        "artifact_path": elsewhere.join("plan.md").to_string_lossy()
    });
    let record: RunRecord = serde_json::from_value(record).unwrap();

    let bundle = build_evidence_bundle(
        &record,
        &run_dir.join("run.json"),
        &outputs_dir,
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap();

    assert!(
        bundle.content.contains("1. Add an LRU"),
        "{}",
        bundle.content
    );
    assert!(
        !bundle.content.contains("plan artifact unavailable"),
        "{}",
        bundle.content
    );
}

#[test]
fn a_run_without_a_plan_omits_the_section() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    let outputs_dir = run_dir.join("outputs");
    fs::create_dir_all(outputs_dir.join("turn-1")).unwrap();

    let bundle = build_evidence_bundle(
        &realistic_record(),
        &run_dir.join("run.json"),
        &outputs_dir,
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap();

    assert!(!bundle.content.contains("## Plan"), "{}", bundle.content);
}
