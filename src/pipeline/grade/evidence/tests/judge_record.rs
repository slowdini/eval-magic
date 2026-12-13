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
