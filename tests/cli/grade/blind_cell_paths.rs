//! The paths a judge reads (its verdict path, the evidence bundle and the artifact paths in
//! `judge-tasks.json`) sit in a cell directory named by the condition's blind key, so none of
//! them names the arm.

use super::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A two-arm iteration with one run record per arm, the `with_skill` one carrying a
/// `skill_source`. Returns the working directory, the skill directory and the iteration directory.
fn two_arm_iteration(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "pos-eval", "prompt": "Fix it.", "expected_output": "debugs",
             "assertions": [{"id": "a1", "type": "llm_judge", "rubric": "Did it debug?"}]}
        ]}),
    );
    let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    fs::create_dir_all(&iteration_dir).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [
                {"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md},
                {"name": "without_skill", "blind_key": "k-without_skill", "skill_path": null},
            ],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();
    for cond in ["with_skill", "without_skill"] {
        let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", cond);
        fs::create_dir_all(&cond_dir).unwrap();
        let skill_path = if cond == "with_skill" {
            json!(skill_md)
        } else {
            json!(null)
        };
        let mut run = json!({
                "eval_id": "pos-eval", "condition": cond, "skill_path": skill_path,
                "prompt": "p", "files": [], "final_message": "done",
                "tool_invocations": [], "total_tokens": 100, "duration_ms": 1000,
        });
        if cond == "with_skill" {
            run["skill_source"] = json!({"kind": "path", "source": "skill-dir", "branch": "dev"});
        }
        fs::write(
            cond_dir.join("run.json"),
            serde_json::to_string(&run).unwrap(),
        )
        .unwrap();
    }

    (cwd, skill_dir, iteration_dir)
}

#[test]
fn judge_task_paths_and_prompt_name_the_blind_key_and_never_the_condition() {
    let (_tmp, root) = canonical_root();
    let (cwd, skill_dir, iteration_dir) = two_arm_iteration(&root);

    grade_cmd(&cwd, &skill_dir, None).assert().success();

    let judge_tasks: Value =
        serde_json::from_str(&fs::read_to_string(iteration_dir.join("judge-tasks.json")).unwrap())
            .unwrap();
    let tasks = judge_tasks["tasks"].as_array().unwrap();
    assert!(!tasks.is_empty());
    let mut conditions_seen = std::collections::BTreeSet::new();
    for task in tasks {
        let condition = task["condition"].as_str().unwrap();
        conditions_seen.insert(condition.to_string());
        let cell = layout::cell_dir(&iteration_dir, "pos-eval", condition);
        assert_ne!(
            cell.file_name().unwrap().to_string_lossy(),
            condition,
            "the {condition} cell is named by its key"
        );
        assert!(task.get("outputs_dir").is_none(), "{task}");
        for (field, path) in [
            ("run_record_path", &task["run_record_path"]),
            ("response_path", &task["response_path"]),
            ("dispatch_prompt_path", &task["dispatch_prompt_path"]),
            ("evidence_bundle.path", &task["evidence_bundle"]["path"]),
        ] {
            let path = path.as_str().unwrap_or_else(|| panic!("{field}: {task}"));
            assert!(
                Path::new(path).starts_with(&cell),
                "{field} is under the {condition} cell {}: {path}",
                cell.display()
            );
            assert!(
                !path.contains("with_skill") && !path.contains("without_skill"),
                "{field} names the arm: {path}"
            );
        }
        let prompt = fs::read_to_string(task["dispatch_prompt_path"].as_str().unwrap()).unwrap();
        for name in ["with_skill", "without_skill"] {
            assert!(
                !prompt.contains(name),
                "the {condition} judge prompt names {name}"
            );
        }
    }
    assert_eq!(
        conditions_seen.len(),
        2,
        "both arms were judged: {conditions_seen:?}"
    );
}

#[test]
fn the_record_a_judge_bundle_names_does_not_state_the_condition() {
    let (_tmp, root) = canonical_root();
    let (cwd, skill_dir, iteration_dir) = two_arm_iteration(&root);

    grade_cmd(&cwd, &skill_dir, None).assert().success();

    for cond in ["with_skill", "without_skill"] {
        let cell = layout::cell_dir(&iteration_dir, "pos-eval", cond);
        let run: Value =
            serde_json::from_str(&fs::read_to_string(cell.join("run.json")).unwrap()).unwrap();
        assert_eq!(run["condition"], cond);
        assert_eq!(
            run.get("skill_source").is_some(),
            cond == "with_skill",
            "{cond} run.json: {run}"
        );
        let bundle = fs::read_to_string(cell.join("judge-evidence.md")).unwrap();
        assert!(bundle.contains("judge-run.json"), "{cond}: {bundle}");
        assert!(
            !bundle.replace("judge-run.json", "").contains("run.json"),
            "{cond}: {bundle}"
        );
        let judge_run: Value =
            serde_json::from_str(&fs::read_to_string(cell.join("judge-run.json")).unwrap())
                .unwrap();
        assert!(judge_run.get("condition").is_none(), "{cond}: {judge_run}");
        assert!(
            judge_run.get("skill_source").is_none(),
            "{cond}: {judge_run}"
        );
        assert_eq!(judge_run["eval_id"], "pos-eval");
    }
}

/// A judge runs from a directory of its own, so nothing it reads may point back into the
/// iteration: neither the bundle nor the prompt names the iteration directory, or the cell
/// directory (the verdict's response path lives in the cell).
#[test]
fn a_judge_bundle_and_prompt_name_no_absolute_path_of_the_iteration() {
    let (_tmp, root) = canonical_root();
    let (cwd, skill_dir, iteration_dir) = two_arm_iteration(&root);

    grade_cmd(&cwd, &skill_dir, None).assert().success();

    let judge_tasks: Value =
        serde_json::from_str(&fs::read_to_string(iteration_dir.join("judge-tasks.json")).unwrap())
            .unwrap();
    let tasks = judge_tasks["tasks"].as_array().unwrap();
    assert!(!tasks.is_empty());
    let iteration = iteration_dir.to_string_lossy().into_owned();
    let mut conditions_seen = std::collections::BTreeSet::new();
    for task in tasks {
        let condition = task["condition"].as_str().unwrap();
        conditions_seen.insert(condition.to_string());
        let cell_dir = layout::cell_dir(&iteration_dir, "pos-eval", condition);
        let cell = cell_dir.to_string_lossy().into_owned();
        let bundle = fs::read_to_string(cell_dir.join("judge-evidence.md")).unwrap();
        let prompt = fs::read_to_string(task["dispatch_prompt_path"].as_str().unwrap()).unwrap();
        for (what, text) in [("bundle", &bundle), ("prompt", &prompt)] {
            assert!(
                !text.contains(&iteration),
                "the {condition} {what} names the iteration directory"
            );
            assert!(
                !text.contains(&cell),
                "the {condition} {what} names its cell directory"
            );
        }
    }
    assert_eq!(
        conditions_seen.len(),
        2,
        "both arms were judged: {conditions_seen:?}"
    );
}
