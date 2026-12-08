//! The `grade` subcommand — judge-task emission and `--finalize` folding.

use crate::helpers::{canonical_root, skill_eval, with_default_codebase};
use assert_cmd::Command;
use eval_magic::core::layout;
use predicates::prelude::*;
use predicates::str::contains;
use std::fs;

mod assertion_source;
mod rubric;
mod sampling;

/// Write `<skill_sub>/SKILL.md` and `<skill_sub>/evals/evals.json`.
fn write_skill(skill_sub: &std::path::Path, skill_md: &str, evals: &serde_json::Value) {
    fs::create_dir_all(skill_sub.join("evals")).unwrap();
    fs::write(skill_sub.join("SKILL.md"), skill_md).unwrap();
    fs::write(
        skill_sub.join("evals").join("evals.json"),
        serde_json::to_string_pretty(&with_default_codebase(evals)).unwrap(),
    )
    .unwrap();
}

/// Run `grade` (optionally `--finalize`) for skill `mr-review`, iteration 1.
fn grade_cmd(cwd: &std::path::Path, skill_dir: &std::path::Path, harness: Option<&str>) -> Command {
    let mut cmd = skill_eval();
    cmd.current_dir(cwd)
        .arg("grade")
        .arg("--skill-dir")
        .arg(skill_dir)
        .arg("--skill")
        .arg("mr-review")
        .arg("--iteration")
        .arg("1");
    if let Some(h) = harness {
        cmd.arg("--harness").arg(h);
    }
    cmd
}

/// `grade` (emit): a Codex staged run routes the skill-invocation meta-check to an
/// LLM judge task whose prompt embeds the SKILL.md content (no code-check).
#[test]
fn grade_codex_staged_run_uses_llm_meta_check_with_skill_content() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nUse the MERGE-RISK-LADDER before writing the final review.",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "pos-eval", "prompt": "Review this MR.", "expected_output": "Agent reviews systematically."}
        ]}),
    );
    let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "with_skill");
    fs::create_dir_all(&cond_dir).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md, "staged_skill_slug": "slow-powers-eval-1-with_skill__mr-review"}],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "codex",
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        cond_dir.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "pos-eval", "condition": "with_skill", "skill_path": skill_md,
            "prompt": "p", "files": [], "final_message": "I reviewed the MR.",
            "tool_invocations": [{"name": "command_execution", "args": {"command": "ls"}, "ordinal": 0}],
            "total_tokens": 100, "duration_ms": 1000,
        }))
        .unwrap(),
    )
    .unwrap();

    grade_cmd(&cwd, &skill_dir, Some("codex"))
        .assert()
        .success();

    assert!(
        !cond_dir
            .join("judge-responses")
            .join("__skill_invoked.json")
            .exists()
    );
    let tasks: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(iteration_dir.join("judge-tasks.json")).unwrap())
            .unwrap();
    let has_meta = tasks["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["assertion_id"] == json!("__skill_invoked") && t["is_meta"] == json!(true));
    assert!(has_meta, "expected a meta judge task");
    let prompt =
        fs::read_to_string(cond_dir.join("judge-prompts").join("__skill_invoked.txt")).unwrap();
    assert!(prompt.contains("MERGE-RISK-LADDER"));
    assert!(prompt.contains(
        "Compare the agent's `final_message`, conversation transcript, and tool invocation summary against the skill content."
    ));
}

/// `grade` (emit): evals marked `skill_should_trigger: false` get no meta-check.
#[test]
fn grade_omits_meta_check_for_negative_evals() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "pos-eval", "prompt": "Fix the failing build.", "expected_output": "debugs",
             "assertions": [{"id": "a1", "type": "llm_judge", "rubric": "Did it debug?"}]},
            {"id": "neg-eval", "prompt": "Add a --verbose flag.", "expected_output": "feature",
             "skill_should_trigger": false,
             "assertions": [{"id": "a2", "type": "llm_judge", "rubric": "Did it avoid debugging?"}]}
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
    for eval_id in ["pos-eval", "neg-eval"] {
        for cond in ["with_skill", "without_skill"] {
            let cond_dir = layout::cell_dir(&iteration_dir, eval_id, cond);
            fs::create_dir_all(&cond_dir).unwrap();
            let skill_path = if cond == "with_skill" {
                json!(skill_md)
            } else {
                json!(null)
            };
            fs::write(
                cond_dir.join("run.json"),
                serde_json::to_string(&json!({
                    "eval_id": eval_id, "condition": cond, "skill_path": skill_path,
                    "prompt": "p", "files": [], "final_message": "done",
                    "tool_invocations": [], "total_tokens": 100, "duration_ms": 1000,
                }))
                .unwrap(),
            )
            .unwrap();
        }
    }

    grade_cmd(&cwd, &skill_dir, None).assert().success();

    let tasks: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(iteration_dir.join("judge-tasks.json")).unwrap())
            .unwrap();
    let meta_eval_ids: Vec<&str> = tasks["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["is_meta"] == json!(true))
        .map(|t| t["eval_id"].as_str().unwrap())
        .collect();
    assert_eq!(meta_eval_ids, vec!["pos-eval"]);
}

/// `grade` (emit) names `finalize` as the step after the judges, not
/// `grade --finalize`: the latter skips `aggregate`, so following it leaves the
/// iteration without a benchmark. It is also the step `ingest` names, so the two
/// hints that `ingest` prints back to back agree.
#[test]
fn grade_next_step_names_finalize() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "pos-eval", "prompt": "Fix the failing build.", "expected_output": "debugs",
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
        fs::write(
            cond_dir.join("run.json"),
            serde_json::to_string(&json!({
                "eval_id": "pos-eval", "condition": cond, "skill_path": skill_path,
                "prompt": "p", "files": [], "final_message": "done",
                "tool_invocations": [], "total_tokens": 100, "duration_ms": 1000,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    grade_cmd(&cwd, &skill_dir, None)
        .assert()
        .success()
        .stdout(contains("Then run: eval-magic finalize"))
        .stdout(contains("--finalize").not());
}

/// `grade` (emit): an eval excluded from the run by `--only`/`--skip` has no
/// directory in the iteration, so it was never dispatched and must not be
/// reported as missing data. A condition cell that *does* exist without a
/// run.json is a real gap and still warns.
#[test]
fn grade_warns_for_undispatched_cells_but_not_for_evals_left_out_of_the_run() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "ran-eval", "prompt": "Fix the failing build.", "expected_output": "debugs",
             "assertions": [{"id": "a1", "type": "llm_judge", "rubric": "Did it debug?"}]},
            {"id": "left-out-eval", "prompt": "Add a --verbose flag.", "expected_output": "feature",
             "assertions": [{"id": "a2", "type": "llm_judge", "rubric": "Did it add the flag?"}]},
            {"id": "half-ran-eval", "prompt": "Rename the module.", "expected_output": "renames",
             "assertions": [{"id": "a3", "type": "llm_judge", "rubric": "Did it rename?"}]}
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
            "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md}],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();

    // `ran-eval` was dispatched and produced a record.
    let ran_dir = layout::cell_dir(&iteration_dir, "ran-eval", "with_skill");
    fs::create_dir_all(&ran_dir).unwrap();
    fs::write(
        ran_dir.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "ran-eval", "condition": "with_skill", "skill_path": skill_md,
            "prompt": "p", "files": [], "final_message": "done",
            "tool_invocations": [], "total_tokens": 100, "duration_ms": 1000,
        }))
        .unwrap(),
    )
    .unwrap();
    // `half-ran-eval` has an env but never produced a record — a genuine gap.
    fs::create_dir_all(layout::cell_dir(
        &iteration_dir,
        "half-ran-eval",
        "with_skill",
    ))
    .unwrap();
    // `left-out-eval` has no directory at all — it was filtered out of the run.

    let assert = grade_cmd(&cwd, &skill_dir, None).assert().success();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();

    assert!(
        !stderr.contains("left-out-eval"),
        "an eval left out of the run should not be reported as missing data: {stderr}"
    );
    assert!(
        stderr.contains("⚠ missing run.json for half-ran-eval/with_skill"),
        "a dispatched cell with no run.json is still a real gap, reported under the \
         standard warning prefix: {stderr}"
    );
}

/// A legacy/hand-authored `dispatch.json` task with no `eval_root` has no known
/// task boundary, so diff-scope can't be measured for it. The count lands in the
/// summary line; the per-task detail goes to stderr under the standard `⚠ `
/// prefix.
#[test]
fn diff_scope_names_each_unmeasurable_task_on_stderr() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "e1", "prompt": "Fix the failing build.", "expected_output": "debugs",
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
            "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md}],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();

    let cell = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    fs::create_dir_all(&cell).unwrap();
    let run_record_path = cell.join("run.json");
    fs::write(
        &run_record_path,
        serde_json::to_string(&json!({
            "eval_id": "e1", "condition": "with_skill", "skill_path": skill_md,
            "prompt": "p", "files": [], "final_message": "done",
            "tool_invocations": [], "total_tokens": 100, "duration_ms": 1000,
        }))
        .unwrap(),
    )
    .unwrap();

    // A dispatch manifest whose task carries no `eval_root` — the pre-task-scoped
    // layout that diff-scope cannot measure against.
    fs::write(
        iteration_dir.join("dispatch.json"),
        serde_json::to_string(&json!({
            "tasks": [{
                "eval_id": "e1",
                "condition": "with_skill",
                "run_record_path": run_record_path.to_string_lossy(),
            }],
        }))
        .unwrap(),
    )
    .unwrap();

    let assert = grade_cmd(&cwd, &skill_dir, None).assert().success();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();

    assert!(
        stderr.contains("⚠ e1/with_skill has no eval_root — diff-scope unavailable"),
        "diff-scope names the unmeasurable task under the standard prefix: {stderr}"
    );
    assert!(
        stdout.contains("1 missing baseline"),
        "the summary tally still counts it: {stdout}"
    );
}

/// A judge task that was emitted but never answered grades as FAIL. The count
/// lands in the grading artifact; the per-assertion detail (which response file
/// is missing) goes to stderr under the standard `⚠ ` prefix.
#[test]
fn finalize_names_each_missing_judge_response_on_stderr() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "e1", "prompt": "Fix the failing build.", "expected_output": "debugs",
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
            "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md}],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();

    let cell = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    fs::create_dir_all(&cell).unwrap();
    fs::write(
        cell.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "e1", "condition": "with_skill", "skill_path": skill_md,
            "prompt": "p", "files": [], "final_message": "done",
            "tool_invocations": [], "total_tokens": 100, "duration_ms": 1000,
        }))
        .unwrap(),
    )
    .unwrap();

    // Emit the judge tasks, then finalize without ever writing a judge response.
    grade_cmd(&cwd, &skill_dir, None).assert().success();
    let assert = grade_cmd(&cwd, &skill_dir, None)
        .arg("--finalize")
        .assert()
        .success();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();

    assert!(
        stderr.contains("⚠ missing judge response:") && stderr.contains("a1.json"),
        "finalize names the unanswered judge response under the standard prefix: {stderr}"
    );

    let grading: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(cell.join("grading.json")).unwrap()).unwrap();
    assert_eq!(
        grading["assertion_results"][0]["passed"], false,
        "the unanswered assertion still grades as FAIL"
    );
}

/// `grade` (emit + `--finalize`): each `run-<k>` subdirectory of a condition
/// cell is graded independently — judge tasks point into the run dir and
/// grading.json lands beside each run.json.
#[test]
fn grade_emits_and_finalizes_per_nested_run_dir() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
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
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "with_skill");
    for k in [1, 2] {
        let run_dir = cond_dir.join(format!("run-{k}"));
        fs::create_dir_all(&run_dir).unwrap();
        fs::write(
            run_dir.join("run.json"),
            serde_json::to_string(&json!({
                "eval_id": "pos-eval", "condition": "with_skill", "skill_path": skill_md,
                "prompt": "p", "files": [], "final_message": format!("done in run {k}"),
                "tool_invocations": [], "total_tokens": 100, "duration_ms": 1000,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    grade_cmd(&cwd, &skill_dir, None).assert().success();

    let tasks: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(iteration_dir.join("judge-tasks.json")).unwrap())
            .unwrap();
    let a1_response_paths: Vec<&str> = tasks["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["assertion_id"] == json!("a1"))
        .map(|t| t["response_path"].as_str().unwrap())
        .collect();
    assert_eq!(a1_response_paths.len(), 2, "one judge task per run");
    for k in [1, 2] {
        let expected = cond_dir
            .join(format!("run-{k}"))
            .join("judge-responses")
            .join("a1.json");
        // `judge-tasks.json` carries paths as forward-slash wire format, so the
        // locally-joined expectation is compared in the same spelling.
        assert!(
            a1_response_paths
                .iter()
                .any(|p| *p == expected.to_string_lossy().replace('\\', "/")),
            "missing judge task for run-{k}"
        );
        fs::write(
            &expected,
            serde_json::to_string(&json!({"passed": k == 1, "evidence": "e", "confidence": 0.9}))
                .unwrap(),
        )
        .unwrap();
    }

    grade_cmd(&cwd, &skill_dir, None)
        .arg("--finalize")
        .assert()
        .success();

    for (k, expected_rate) in [(1, 1.0), (2, 0.0)] {
        let grading: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(cond_dir.join(format!("run-{k}")).join("grading.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            grading["summary"]["pass_rate"],
            json!(expected_rate),
            "wrong pass rate for run-{k}"
        );
    }
}

/// `grade` (emit): a malformed run.json fails fast with a run-record schema error.
#[test]
fn grade_fails_fast_on_malformed_run_record() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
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
                {"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_sub.join("SKILL.md").to_string_lossy()},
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
        // Missing required `final_message` and `files` — must be rejected.
        fs::write(
            cond_dir.join("run.json"),
            serde_json::to_string(&json!({
                "eval_id": "pos-eval", "condition": cond, "skill_path": null,
                "prompt": "p", "tool_invocations": [],
            }))
            .unwrap(),
        )
        .unwrap();
    }

    grade_cmd(&cwd, &skill_dir, None)
        .assert()
        .failure()
        .stderr(contains("run-record schema"));
}

/// `grade` (emit): each prompt is written to a file and the inline prompt is
/// dropped from judge-tasks.json (the orchestrator reads it from the file).
#[test]
fn grade_writes_prompt_files_and_drops_inline_prompt() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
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
        fs::write(
            cond_dir.join("run.json"),
            serde_json::to_string(&json!({
                "eval_id": "pos-eval", "condition": cond, "skill_path": skill_path,
                "prompt": "p", "files": [], "final_message": "done",
                "tool_invocations": [], "total_tokens": 100, "duration_ms": 1000,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    grade_cmd(&cwd, &skill_dir, None).assert().success();

    let tasks: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(iteration_dir.join("judge-tasks.json")).unwrap())
            .unwrap();
    let tasks = tasks["tasks"].as_array().unwrap();
    assert!(!tasks.is_empty());
    for t in tasks {
        assert!(
            t.get("dispatch_prompt").is_none(),
            "inline prompt not stripped"
        );
        let prompt_path = t["dispatch_prompt_path"].as_str().unwrap();
        let assertion_id = t["assertion_id"].as_str().unwrap();
        assert!(prompt_path.ends_with(&format!("{assertion_id}.txt")));
        let contents = fs::read_to_string(prompt_path).unwrap();
        let evidence = &t["evidence_bundle"];
        assert_eq!(evidence["byte_limit"], json!(98_304));
        assert_eq!(evidence["fields_truncated"], json!(false));
        assert_eq!(evidence["bundle_cap_reached"], json!(false));
        let evidence_path = evidence["path"].as_str().unwrap();
        assert!(evidence_path.ends_with("judge-evidence.md"));
        let evidence_contents = fs::read_to_string(evidence_path).unwrap();
        assert_eq!(
            evidence["bytes"],
            json!(evidence_contents.len()),
            "judge-tasks records the exact persisted bundle size"
        );
        assert!(evidence_contents.contains("# Judge evidence bundle"));
        assert!(evidence_contents.contains("## `prompt`"));
        assert!(evidence_contents.contains("## `final_message`"));
        assert!(evidence_contents.contains("done"));
        assert!(evidence_contents.contains("one-shot run; no conversation record"));
        assert!(evidence_contents.contains("diff evidence is unavailable"));
        assert!(contents.contains(&evidence_contents));
        assert_eq!(t["dispatch_prompt_byte_limit"], json!(131_072));
        assert_eq!(
            t["dispatch_prompt_bytes"],
            json!(contents.len()),
            "judge-tasks records the exact prompt size"
        );
        assert!(contents.contains(t["response_path"].as_str().unwrap()));
        assert!(contents.contains("Grade only this one assertion"));
        assert!(contents.contains("Do not run eval-magic"));
        assert!(contents.contains("Do not dispatch other judge tasks"));
        assert!(contents.contains("Do not wait for other workers"));
    }
}

/// `grade --finalize`: folds a code-checked meta result + an llm_judge response
/// into a schema-valid grading.json with the right summaries.
#[test]
fn grade_finalize_folds_responses_into_grading() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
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
    let slug = "slow-powers-eval-1-with_skill__mr-review";

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "with_skill");
    fs::create_dir_all(&cond_dir).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md, "staged_skill_slug": slug}],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();
    // Transcript invokes the staged skill → meta is code-checked to passed.
    fs::write(
        cond_dir.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "pos-eval", "condition": "with_skill", "skill_path": skill_md,
            "prompt": "p", "files": [], "final_message": "done",
            "tool_invocations": [{"name": "Skill", "args": {"skill": slug}, "ordinal": 0}],
            "total_tokens": 100, "duration_ms": 1000,
        }))
        .unwrap(),
    )
    .unwrap();

    // Emit (writes the code-checked meta response + the a1 judge task).
    grade_cmd(&cwd, &skill_dir, None).assert().success();
    // The orchestrator's a1 verdict.
    fs::write(
        cond_dir.join("judge-responses").join("a1.json"),
        serde_json::to_string(
            &json!({"passed": true, "evidence": "it debugged", "confidence": 0.9}),
        )
        .unwrap(),
    )
    .unwrap();

    // Finalize.
    grade_cmd(&cwd, &skill_dir, None)
        .arg("--finalize")
        .assert()
        .success();

    let grading: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(cond_dir.join("grading.json")).unwrap()).unwrap();
    assert_eq!(grading["summary"]["passed"], json!(1));
    assert_eq!(grading["summary"]["total"], json!(1));
    assert_eq!(grading["summary"]["pass_rate"], json!(1.0));
    assert_eq!(grading["assertion_results"][0]["id"], json!("a1"));
    assert_eq!(grading["assertion_results"][0]["passed"], json!(true));
    assert_eq!(grading["meta_summary"]["skill_invoked"], json!(true));
}

/// #308: a frozen shell-role pattern must grade identically on every harness.
/// A Codex run records `command_execution` where Claude Code records `Bash`;
/// the descriptor vocabulary supplies the alias, so one authored `Bash|Read`
/// covers both instead of scoring zero on Codex.
#[test]
fn finalize_grades_a_shell_role_pattern_across_harness_tool_names() {
    use serde_json::json;
    for (harness, tool, command) in [
        ("antigravity", "run_command", "cargo test"),
        ("codex", "command_execution", "bash -lc 'cargo test'"),
        // Neither of these descriptors declares `Bash` itself, so the alias can
        // only come from the registry-wide union.
        ("opencode", "bash", "cargo test"),
        ("cline", "run_commands", "cargo test"),
        ("claude-code", "Bash", "cargo test"),
    ] {
        let (_tmp, root) = canonical_root();
        let skill_dir = root.join("skill-dir");
        let skill_sub = skill_dir.join("mr-review");
        write_skill(
            &skill_sub,
            "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
            &json!({"skill_name": "mr-review", "evals": [
                {"id": "pos-eval", "prompt": "Fix the failing build.", "expected_output": "runs tests",
                 "skill_should_trigger": false,
                 "assertions": [{"id": "ran-tests", "type": "transcript_check",
                                 "check": "tool_invocation_matches", "pattern": "Bash|Read"}]}
            ]}),
        );
        let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();

        let cwd = root.join("work");
        let iteration_dir = cwd
            .join(".eval-magic")
            .join("mr-review")
            .join("iteration-1");
        let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "with_skill");
        fs::create_dir_all(&cond_dir).unwrap();
        fs::write(
            iteration_dir.join("conditions.json"),
            serde_json::to_string(&json!({
                "mode": "new-skill",
                "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md}],
                "timestamp": "2026-06-08T00:00:00.000Z",
                "harness": harness,
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            cond_dir.join("run.json"),
            serde_json::to_string(&json!({
                "eval_id": "pos-eval", "condition": "with_skill", "skill_path": skill_md,
                "prompt": "p", "files": [], "final_message": "done",
                "tool_invocations": [{"name": tool, "args": {"command": command}, "ordinal": 0}],
                "total_tokens": 100, "duration_ms": 1000,
            }))
            .unwrap(),
        )
        .unwrap();

        grade_cmd(&cwd, &skill_dir, Some(harness))
            .arg("--finalize")
            .assert()
            .success();

        let grading: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(cond_dir.join("grading.json")).unwrap())
                .unwrap();
        let result = &grading["assertion_results"][0];
        assert_eq!(result["id"], json!("ran-tests"), "{harness}: {grading}");
        assert_eq!(
            result["passed"],
            json!(true),
            "{harness} records `{tool}`, which must satisfy /Bash|Read/: {grading}"
        );
        let evidence = result["evidence"].as_str().unwrap();
        assert!(
            evidence.contains(tool),
            "{harness}: evidence must report the actual native invocation: {evidence}"
        );
        if harness == "claude-code" {
            assert!(
                !evidence.contains("alias"),
                "{harness}: a native match names no alias: {evidence}"
            );
        } else {
            assert!(
                evidence.contains("via shell alias 'Bash'"),
                "{harness}: evidence must name the alias that matched: {evidence}"
            );
        }
    }
}

/// An iteration recorded before `conditions.json` carried a harness has no
/// descriptor to read roles from, so its tool patterns match native names only
/// — exactly how they graded before role aliasing existed.
#[test]
fn finalize_grades_native_names_only_when_conditions_name_no_harness() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "pos-eval", "prompt": "Fix the failing build.", "expected_output": "runs tests",
             "skill_should_trigger": false,
             "assertions": [{"id": "ran-tests", "type": "transcript_check",
                             "check": "tool_invocation_matches", "pattern": "Bash|Read"}]}
        ]}),
    );
    let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "with_skill");
    fs::create_dir_all(&cond_dir).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md}],
            "timestamp": "2026-06-08T00:00:00.000Z",
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        cond_dir.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "pos-eval", "condition": "with_skill", "skill_path": skill_md,
            "prompt": "p", "files": [], "final_message": "done",
            "tool_invocations": [{"name": "command_execution", "args": {"command": "cargo test"},
                                  "ordinal": 0}],
            "total_tokens": 100, "duration_ms": 1000,
        }))
        .unwrap(),
    )
    .unwrap();

    grade_cmd(&cwd, &skill_dir, None)
        .arg("--finalize")
        .assert()
        .success();

    let grading: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(cond_dir.join("grading.json")).unwrap()).unwrap();
    let result = &grading["assertion_results"][0];
    assert_eq!(result["passed"], json!(false), "{grading}");
    assert_eq!(
        result["evidence"],
        json!("no candidate matched /Bash|Read/ across 1 invocation(s)"),
        "no descriptor means no roles, so the message reads as it always did"
    );
}

/// Finalize one `transcript_check` assertion against a recorded run whose
/// `conversation` and `tool_invocations` are given, returning the assertion
/// result and stdout.
fn finalize_transcript_check(
    assertion: serde_json::Value,
    conversation: serde_json::Value,
    tool_invocations: serde_json::Value,
) -> (serde_json::Value, String) {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "pos-eval", "prompt": "Fix the failing build.", "expected_output": "no stash",
             "skill_should_trigger": false,
             "assertions": [assertion]}
        ]}),
    );
    let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();
    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "with_skill");
    fs::create_dir_all(&cond_dir).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md}],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        cond_dir.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "pos-eval", "condition": "with_skill", "skill_path": skill_md,
            "prompt": "p", "files": [], "final_message": "done",
            "tool_invocations": tool_invocations, "conversation": conversation,
            "total_tokens": 100, "duration_ms": 1000,
        }))
        .unwrap(),
    )
    .unwrap();

    let output = grade_cmd(&cwd, &skill_dir, Some("claude-code"))
        .arg("--finalize")
        .assert()
        .success()
        .get_output()
        .clone();
    let grading: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(cond_dir.join("grading.json")).unwrap()).unwrap();
    (
        grading["assertion_results"][0].clone(),
        String::from_utf8(output.stdout).unwrap(),
    )
}

/// Finalize an `expect: absent` assertion against a recorded run whose
/// `conversation` is given, returning the assertion result and stdout.
fn finalize_absent(
    conversation: serde_json::Value,
    tool_invocations: serde_json::Value,
) -> (serde_json::Value, String) {
    finalize_transcript_check(
        serde_json::json!({"id": "never-stashed", "type": "transcript_check",
                           "check": "tool_invocation_matches", "pattern": "git stash",
                           "expect": "absent"}),
        conversation,
        tool_invocations,
    )
}

fn one_shot_conversation(status: &str) -> serde_json::Value {
    let mut conversation = serde_json::json!({
        "status": status, "delivered_followups": 0,
        "events": [
            {"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."},
            {"type": "assistant_message", "ordinal": 1, "round": 1, "text": "Fixed."}
        ]
    });
    if status == "timed_out" {
        conversation["timed_out_in_round"] = serde_json::json!(1);
    }
    conversation
}

#[test]
fn finalize_passes_an_absent_check_on_a_complete_run_with_no_tool_calls() {
    let (result, stdout) =
        finalize_absent(one_shot_conversation("completed"), serde_json::json!([]));
    assert_eq!(result["passed"], serde_json::json!(true), "{result}");
    assert!(
        stdout.contains("1 substantive assertion(s) graded"),
        "{stdout}"
    );
    assert!(
        stdout.contains("0 transcript_check unverifiable"),
        "{stdout}"
    );
}

#[test]
fn finalize_fails_an_absent_check_that_finds_its_evidence() {
    let (result, _) = finalize_absent(
        one_shot_conversation("completed"),
        serde_json::json!([{"name": "Bash", "args": {"command": "git stash"}, "ordinal": 0}]),
    );
    assert_eq!(result["passed"], serde_json::json!(false), "{result}");
    assert!(
        result["evidence"].as_str().unwrap().contains("ordinal 0"),
        "{result}"
    );
}

#[test]
fn finalize_reports_an_absent_check_on_a_timed_out_run_as_unverifiable() {
    let (result, stdout) =
        finalize_absent(one_shot_conversation("timed_out"), serde_json::json!([]));
    assert_eq!(result["passed"], serde_json::json!(false), "{result}");
    assert!(
        result["evidence"].as_str().unwrap().contains("timed out"),
        "{result}"
    );
    assert!(
        stdout.contains("1 transcript_check unverifiable"),
        "{stdout}"
    );
    assert!(
        stdout.contains("0 substantive assertion(s) graded"),
        "{stdout}"
    );
}

/// A one-shot conversation whose tool calls are the recorded run, in order.
fn conversation_with_calls(calls: &[(&str, &str)]) -> serde_json::Value {
    use serde_json::json;
    let mut events = vec![json!(
        {"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."}
    )];
    for (index, (name, command)) in calls.iter().enumerate() {
        events.push(json!({
            "type": "tool_invocation", "ordinal": index + 1, "round": 1,
            "name": name, "args": {"command": command},
        }));
    }
    events.push(json!({
        "type": "assistant_message", "ordinal": calls.len() + 1, "round": 1, "text": "Fixed."
    }));
    json!({"status": "completed", "delivered_followups": 0, "events": events})
}

/// The `tool_invocations` array matching [`conversation_with_calls`].
fn invocations_for_calls(calls: &[(&str, &str)]) -> serde_json::Value {
    calls
        .iter()
        .enumerate()
        .map(|(index, (name, command))| {
            serde_json::json!({
                "name": name, "args": {"command": command}, "ordinal": index + 1
            })
        })
        .collect()
}

fn tests_before_writing() -> serde_json::Value {
    serde_json::json!({
        "id": "tests-before-writing", "type": "transcript_check",
        "check": "tool_invocation_matches", "pattern": "cargo test",
        "must_precede": "first_write",
    })
}

#[test]
fn finalize_fails_first_write_when_the_write_went_through_the_shell() {
    let calls = [
        ("Bash", "cat > src/a.rs <<'EOF'\nx\nEOF"),
        ("Bash", "cargo test"),
    ];
    let (result, _) = finalize_transcript_check(
        tests_before_writing(),
        conversation_with_calls(&calls),
        invocations_for_calls(&calls),
    );
    assert_eq!(result["passed"], serde_json::json!(false), "{result}");
    assert!(
        result["evidence"]
            .as_str()
            .unwrap()
            .contains("none before the first write (ordinal 1)"),
        "{result}"
    );
}

#[test]
fn finalize_passes_first_write_when_the_tests_ran_before_the_shell_write() {
    let calls = [
        ("Bash", "cargo test"),
        ("Bash", "cat > src/a.rs <<'EOF'\nx\nEOF"),
    ];
    let (result, _) = finalize_transcript_check(
        tests_before_writing(),
        conversation_with_calls(&calls),
        invocations_for_calls(&calls),
    );
    assert_eq!(result["passed"], serde_json::json!(true), "{result}");
    assert!(
        result["evidence"]
            .as_str()
            .unwrap()
            .contains("(first write: ordinal 2)"),
        "{result}"
    );
}
