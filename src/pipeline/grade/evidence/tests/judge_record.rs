//! The judge-facing copy of a run record.

use super::*;

#[test]
fn judge_run_record_leaves_out_the_condition_and_skill_fields() {
    let mut record = realistic_record();
    record.condition = "with_skill".to_string();
    record.skill_path = Some("/work/skills/tdd/SKILL.md".to_string());
    record.staged_skill_path = Some("/env/.claude/skills/tdd/SKILL.md".to_string());
    record.skills = Some(vec![]);
    let run_dir = tempfile::tempdir().unwrap();

    let path = write_judge_run_record(&record, run_dir.path()).unwrap();

    assert_eq!(path, run_dir.path().join(JUDGE_RUN_RECORD_FILE));
    let written: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let object = written.as_object().unwrap();
    for key in [
        "condition",
        "skill_path",
        "staged_skill_path",
        "skills",
        "skill_source",
        "total_tokens",
        "duration_ms",
    ] {
        assert!(!object.contains_key(key), "{key} leaked: {written}");
    }
    for key in ["eval_id", "prompt", "tool_invocations"] {
        assert!(object.contains_key(key), "{key} missing: {written}");
    }
}

#[test]
fn the_judge_run_record_rewrites_the_plan_artifact_path() {
    let record = record_with_plan(Some("/env/.eval-magic-outputs/plan.md"));
    let run_dir = tempfile::tempdir().unwrap();

    let path = write_judge_run_record(&record, run_dir.path()).unwrap();

    let text = fs::read_to_string(&path).unwrap();
    assert!(
        !text.contains("/env/"),
        "no path to the task environment: {text}"
    );
    let written: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(written["conversation"]["plan"]["artifact_path"], "plan.md");
    // Only that field differs from the record the runner wrote.
    let source = serde_json::to_value(&record).unwrap();
    let mut conversation = written["conversation"].clone();
    conversation["plan"]["artifact_path"] = source["conversation"]["plan"]["artifact_path"].clone();
    assert_eq!(conversation, source["conversation"]);
    for key in ["presented_in_round", "approved_in_round", "signal"] {
        assert_eq!(
            written["conversation"]["plan"][key], source["conversation"]["plan"][key],
            "{key}"
        );
    }
    assert_eq!(
        record
            .conversation
            .unwrap()
            .plan
            .unwrap()
            .artifact_path
            .as_deref(),
        Some("/env/.eval-magic-outputs/plan.md"),
        "the source record keeps its path"
    );
}

#[test]
fn the_judge_run_record_leaves_a_plan_without_a_path_alone() {
    let record = record_with_plan(None);
    let run_dir = tempfile::tempdir().unwrap();

    let path = write_judge_run_record(&record, run_dir.path()).unwrap();

    let written: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let source = serde_json::to_value(&record).unwrap();
    assert_eq!(written["conversation"], source["conversation"]);
    assert!(
        written["conversation"]["plan"]
            .get("artifact_path")
            .is_none()
    );
}

#[test]
fn writes_the_plan_text_into_the_cell() {
    let temp = tempfile::tempdir().unwrap();
    let cell = temp.path().join("cell");
    let outputs = temp.path().join("env/.eval-magic-outputs");
    fs::create_dir_all(&cell).unwrap();
    fs::create_dir_all(&outputs).unwrap();
    fs::write(
        outputs.join("plan.md"),
        "1. Add an LRU\n2. Cover eviction\n",
    )
    .unwrap();
    let record = record_with_plan(Some(&outputs.join("plan.md").to_string_lossy()));

    let written = write_judge_plan(&record, &cell.join("outputs"), &cell).unwrap();

    assert!(written);
    assert_eq!(
        fs::read_to_string(cell.join(JUDGE_PLAN_FILE)).unwrap(),
        "1. Add an LRU\n2. Cover eviction\n"
    );
}

#[test]
fn reports_false_and_removes_a_stale_copy_when_the_plan_is_unreadable() {
    let temp = tempfile::tempdir().unwrap();
    let cell = temp.path().join("cell");
    fs::create_dir_all(&cell).unwrap();
    fs::write(cell.join(JUDGE_PLAN_FILE), "a plan from an earlier grade\n").unwrap();
    let missing = temp.path().join("env/.eval-magic-outputs/plan.md");
    let record = record_with_plan(Some(&missing.to_string_lossy()));

    let written = write_judge_plan(&record, &cell.join("outputs"), &cell).unwrap();

    assert!(!written);
    assert!(
        !cell.join(JUDGE_PLAN_FILE).exists(),
        "the stale copy is gone"
    );
}

#[test]
fn reports_false_for_a_run_without_a_plan() {
    let temp = tempfile::tempdir().unwrap();
    let cell = temp.path().join("cell");
    fs::create_dir_all(cell.join("outputs")).unwrap();
    fs::write(cell.join("outputs/plan.md"), "not this run's plan\n").unwrap();

    let written = write_judge_plan(&realistic_record(), &cell.join("outputs"), &cell).unwrap();

    assert!(!written);
    assert!(!cell.join(JUDGE_PLAN_FILE).exists());
}
