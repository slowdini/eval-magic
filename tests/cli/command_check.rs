//! CLI-level command-check finalize behavior.

use crate::helpers::{canonical_root, skill_eval};
use eval_magic::core::layout;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

#[test]
fn finalize_folds_command_check_result_into_normal_pass_rate() {
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    fs::create_dir_all(skill_sub.join("evals")).unwrap();
    fs::write(
        skill_sub.join("SKILL.md"),
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
    )
    .unwrap();
    fs::write(
        skill_sub.join("evals/evals.json"),
        serde_json::to_string_pretty(&json!({
            "skill_name": "mr-review",
            "codebase": { "path": "." },
            "evals": [{
                "id": "pos-eval",
                "prompt": "Fix it.",
                "expected_output": "tests pass",
                "assertions": [{
                    "id": "held-out-tests",
                    "type": "command_check",
                    "command": "true"
                }]
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "without_skill");
    fs::create_dir_all(cond_dir.join("command-checks")).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [{"name": "without_skill", "blind_key": "k-without_skill", "skill_path": null}],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code"
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        cond_dir.join("command-checks/held-out-tests.json"),
        serde_json::to_string(&json!({
            "id": "held-out-tests",
            "passed": true,
            "evidence": "exit code matched 0",
            "expected_exit_code": 0,
            "actual_exit_code": 0,
            "stdout": "",
            "stderr": ""
        }))
        .unwrap(),
    )
    .unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["grade", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1", "--finalize"])
        .assert()
        .success();

    let grading: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(cond_dir.join("grading.json")).unwrap()).unwrap();
    assert_eq!(grading["summary"]["pass_rate"], json!(1.0));
    assert_eq!(grading["assertion_results"][0]["id"], "held-out-tests");
    assert_eq!(grading["assertion_results"][0]["grader"], "command_check");
    assert_eq!(grading["assertion_results"][0]["confidence"], json!(1.0));
}

/// An incomplete task carrying an old result may already have received held-out
/// setup or executed a command, so grade must tell the operator not to resume it.
#[test]
fn an_incomplete_task_with_a_cached_command_check_warns_not_to_resume() {
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    fs::create_dir_all(skill_sub.join("evals")).unwrap();
    fs::write(
        skill_sub.join("SKILL.md"),
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
    )
    .unwrap();
    fs::write(
        skill_sub.join("evals/evals.json"),
        serde_json::to_string_pretty(&json!({
            "skill_name": "mr-review",
            "codebase": { "path": "." },
            "evals": [{
                "id": "pos-eval",
                "prompt": "Fix it.",
                "expected_output": "tests pass",
                "assertions": [{
                    "id": "held-out-tests",
                    "type": "command_check",
                    "command": "true"
                }]
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "with_skill");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(cond_dir.join("command-checks")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": null}],
            "timestamp": "2026-08-31T00:00:00.000Z",
            "harness": "claude-code"
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        iteration_dir.join("dispatch.json"),
        serde_json::to_string(&json!({"tasks": [{
            "eval_id": "pos-eval",
            "condition": "with_skill",
            "eval_root": eval_root,
            "outputs_dir": eval_root.join(".eval-magic-outputs/eval-pos-eval/with_skill"),
            "run_record_path": cond_dir.join("run.json"),
        }]}))
        .unwrap(),
    )
    .unwrap();
    // A result produced by a command that is no longer the authored one.
    fs::write(
        cond_dir.join("command-checks/held-out-tests.json"),
        serde_json::to_string(&json!({
            "id": "held-out-tests",
            "passed": true,
            "evidence": "exit code matched 0",
            "expected_exit_code": 0,
            "actual_exit_code": 0,
            "stdout": "",
            "stderr": "",
            "definition_digest": "0000000000000000"
        }))
        .unwrap(),
    )
    .unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["grade", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1"])
        .assert()
        .success()
        .stdout(predicates::str::contains("1 skipped (missing run.json)"))
        .stderr(predicates::str::contains("pos-eval/with_skill"))
        .stderr(predicates::str::contains("may already be contaminated"))
        .stderr(predicates::str::contains("must not be resumed"))
        .stderr(predicates::str::contains("fresh iteration"));
}

/// A `mr-review` skill whose one eval carries three `command_check`s: `gate`
/// (no weight), `flaky` (weight `flaky_weight`) and `trivia` (weight 0). The
/// commands are authored text only: `grade --finalize` never runs them.
fn write_weighted_skill(skill_sub: &Path, flaky_weight: serde_json::Value) {
    fs::create_dir_all(skill_sub.join("evals")).unwrap();
    fs::write(
        skill_sub.join("SKILL.md"),
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
    )
    .unwrap();
    fs::write(
        skill_sub.join("evals/evals.json"),
        serde_json::to_string_pretty(&json!({
            "skill_name": "mr-review",
            "codebase": { "path": "." },
            "evals": [{
                "id": "pos-eval",
                "prompt": "Fix it.",
                "expected_output": "tests pass",
                "assertions": [
                    { "id": "gate", "type": "command_check", "command": "cargo test --test gate" },
                    {
                        "id": "flaky",
                        "type": "command_check",
                        "command": "cargo test --test flaky",
                        "weight": flaky_weight
                    },
                    {
                        "id": "trivia",
                        "type": "command_check",
                        "command": "cargo test --test trivia",
                        "weight": 0
                    }
                ]
            }]
        }))
        .unwrap(),
    )
    .unwrap();
}

/// An iteration with stored `command_check` results: `gate` passed, `flaky`
/// and `trivia` failed. Returns the run's directory.
fn write_weighted_iteration(cwd: &Path) -> PathBuf {
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "without_skill");
    fs::create_dir_all(cond_dir.join("command-checks")).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [{"name": "without_skill", "blind_key": "k-without_skill", "skill_path": null}],
            "timestamp": "2026-12-08T00:00:00.000Z",
            "harness": "claude-code"
        }))
        .unwrap(),
    )
    .unwrap();
    for (id, passed) in [("gate", true), ("flaky", false), ("trivia", false)] {
        fs::write(
            cond_dir.join(format!("command-checks/{id}.json")),
            serde_json::to_string(&json!({
                "id": id,
                "passed": passed,
                "evidence": "stored result",
                "expected_exit_code": 0,
                "actual_exit_code": if passed { 0 } else { 1 },
                "stdout": "",
                "stderr": ""
            }))
            .unwrap(),
        )
        .unwrap();
    }
    cond_dir
}

fn finalize_grading(cwd: &Path, skill_dir: &Path) {
    skill_eval()
        .current_dir(cwd)
        .args(["grade", "--skill-dir"])
        .arg(skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1", "--finalize"])
        .assert()
        .success();
}

fn read_json(path: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn stored_results(cond_dir: &Path) -> Vec<String> {
    ["gate", "flaky", "trivia"]
        .iter()
        .map(|id| fs::read_to_string(cond_dir.join(format!("command-checks/{id}.json"))).unwrap())
        .collect()
}

#[test]
fn finalize_weights_the_pass_rate_and_leaves_informational_results_out() {
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    write_weighted_skill(&skill_dir.join("mr-review"), json!(0.25));
    let cwd = root.join("work");
    let cond_dir = write_weighted_iteration(&cwd);

    finalize_grading(&cwd, &skill_dir);

    let grading = read_json(&cond_dir.join("grading.json"));
    // gate passes at weight 1, flaky fails at 0.25, trivia is not counted:
    // pass_rate = 1 / 1.25, while passed, failed and total stay plain counts.
    assert_eq!(
        grading["summary"],
        json!({ "passed": 1, "failed": 1, "total": 2, "pass_rate": 0.8 })
    );
    let results = &grading["assertion_results"];
    assert_eq!(results[0]["id"], "gate");
    assert!(results[0].get("weight").is_none(), "{}", results[0]);
    assert_eq!(results[1]["weight"], json!(0.25));
    assert_eq!(results[2]["weight"], json!(0.0));
}

#[test]
fn finalize_reweights_without_rerunning_when_only_the_weight_changes() {
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_weighted_skill(&skill_sub, json!(0.25));
    let cwd = root.join("work");
    let cond_dir = write_weighted_iteration(&cwd);
    finalize_grading(&cwd, &skill_dir);
    assert_eq!(
        read_json(&cond_dir.join("grading.json"))["summary"]["pass_rate"],
        json!(0.8)
    );
    let stored = stored_results(&cond_dir);

    write_weighted_skill(&skill_sub, json!(1));
    finalize_grading(&cwd, &skill_dir);

    // gate (1) passes, flaky (1) fails: one of two.
    assert_eq!(
        read_json(&cond_dir.join("grading.json"))["summary"],
        json!({ "passed": 1, "failed": 1, "total": 2, "pass_rate": 0.5 })
    );
    assert_eq!(
        stored_results(&cond_dir),
        stored,
        "re-weighting must not rewrite stored results"
    );
}

#[test]
fn finalize_carries_an_unverifiable_command_check_into_grading_json() {
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    fs::create_dir_all(skill_sub.join("evals")).unwrap();
    fs::write(
        skill_sub.join("SKILL.md"),
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
    )
    .unwrap();
    fs::write(
        skill_sub.join("evals/evals.json"),
        serde_json::to_string_pretty(&json!({
            "skill_name": "mr-review",
            "codebase": { "path": "." },
            "evals": [{
                "id": "pos-eval",
                "prompt": "Fix it.",
                "expected_output": "tests pass",
                "assertions": [{
                    "id": "gate",
                    "type": "command_check",
                    "command": "cargo test --test gate",
                    "timeout_seconds": 5
                }]
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "without_skill");
    fs::create_dir_all(cond_dir.join("command-checks")).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [{"name": "without_skill", "blind_key": "k-without_skill", "skill_path": null}],
            "timestamp": "2026-12-08T00:00:00.000Z",
            "harness": "claude-code"
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        cond_dir.join("command-checks/gate.json"),
        serde_json::to_string(&json!({
            "id": "gate",
            "passed": false,
            "evidence": "command timed out after 5s",
            "unverifiable": "timed_out",
            "expected_exit_code": 0,
            "actual_exit_code": null,
            "stdout": "",
            "stderr": ""
        }))
        .unwrap(),
    )
    .unwrap();

    let output = skill_eval()
        .current_dir(&cwd)
        .args(["grade", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1", "--finalize"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).unwrap();

    let grading = read_json(&cond_dir.join("grading.json"));
    let result = &grading["assertion_results"][0];
    assert_eq!(result["passed"], json!(false), "{result}");
    assert_eq!(result["unverifiable"], json!("timed_out"), "{result}");
    assert_eq!(result["evidence"], json!("command timed out after 5s"));
    assert_eq!(
        grading["summary"],
        json!({
            "passed": 0, "failed": 1, "total": 1, "pass_rate": 0.0, "unverifiable": 1
        })
    );
    assert!(
        stdout.contains(
            "1 command_check unverifiable (timed out or could not run), counted as failed and \
             tallied separately."
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains("0 substantive assertion(s) graded"),
        "{stdout}"
    );
}
