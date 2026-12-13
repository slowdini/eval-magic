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

/// The plan is cut at its own limit, and the marker names the file the judge holds, not the path
/// the plan was read from.
#[test]
fn the_plan_section_names_the_cells_plan_file_when_it_is_cut() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    let elsewhere = temp.path().join("env-g1-with_skill/.eval-magic-outputs");
    fs::create_dir_all(&elsewhere).unwrap();
    let plan_path = elsewhere.join("plan.md");
    fs::write(&plan_path, "1. Add an LRU\n".repeat(PLAN_BYTE_LIMIT)).unwrap();
    let record = record_with_plan(Some(&plan_path.to_string_lossy()));

    let bundle = bundle_with(&record, &run_dir);

    assert!(bundle.reference.fields_truncated);
    assert!(
        bundle.content.contains("full source: plan.md"),
        "{}",
        bundle.content
    );
    assert!(
        !bundle.content.contains("/plan.md"),
        "no path leads to the plan"
    );
}

#[test]
fn an_unreadable_plan_says_unavailable_without_a_path() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    let missing = temp
        .path()
        .join("env-g1-with_skill/.eval-magic-outputs/plan.md");
    let record = record_with_plan(Some(&missing.to_string_lossy()));

    let bundle = bundle_with(&record, &run_dir);

    assert!(
        bundle
            .content
            .contains("[eval-magic] plan artifact unavailable"),
        "{}",
        bundle.content
    );
    assert!(
        !bundle.content.contains("env-g1-with_skill"),
        "the missing path is not named: {}",
        bundle.content
    );
}

/// Every manifest entry of `content`, in order, without the closing line about the working
/// directory.
fn manifest_entries(content: &str) -> Vec<&str> {
    let manifest = content
        .split_once("## Artifact manifest\n\n")
        .expect("bundle has an artifact manifest")
        .1
        .split_once("\n\n## ")
        .expect("a section follows the manifest")
        .0;
    let mut lines: Vec<&str> = manifest.lines().collect();
    lines.pop();
    lines
}

#[test]
fn the_manifest_lists_the_plan_file_after_the_patches() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    fs::write(run_dir.join("diff.patch"), "+a\n").unwrap();
    let elsewhere = temp.path().join("env-g1-with_skill/.eval-magic-outputs");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("plan.md"), "1. Add an LRU\n").unwrap();
    let record = record_with_plan(Some(&elsewhere.join("plan.md").to_string_lossy()));

    let without = bundle_with(&record, &run_dir);
    assert!(
        !manifest_entries(&without.content)
            .iter()
            .any(|line| line.starts_with("- Complete plan")),
        "no plan.md in the cell, no entry"
    );

    fs::write(run_dir.join("plan.md"), "1. Add an LRU\n").unwrap();
    let with = bundle_with(&record, &run_dir);

    let entries = manifest_entries(&with.content);
    let position = |prefix: &str| {
        entries
            .iter()
            .position(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("no {prefix:?} entry in {entries:#?}"))
    };
    assert_eq!(
        entries[position("- Complete plan")],
        "- Complete plan: plan.md"
    );
    assert!(position("- Complete captured patch") < position("- Complete plan"));
    assert!(position("- Complete plan") < position("- Raw harness outputs"));
}

/// The path the plan is read from: the record's own, else the outputs directory's `plan.md`,
/// and none for a run that presented no plan.
#[test]
fn plan_source_follows_the_record_then_the_outputs_directory() {
    let outputs_dir = Path::new("/cell/outputs");

    assert_eq!(plan_source(&realistic_record(), outputs_dir), None);
    assert_eq!(
        plan_source(&record_with_plan(Some("/env/out/plan.md")), outputs_dir),
        Some(PathBuf::from("/env/out/plan.md"))
    );
    assert_eq!(
        plan_source(&record_with_plan(None), outputs_dir),
        Some(PathBuf::from("/cell/outputs/plan.md"))
    );
}
