//! CLI-level mutation-check finalize behavior.

use crate::helpers::{canonical_root, skill_eval};
use assert_cmd::assert::Assert;
use eval_magic::core::layout;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

/// A hand-built iteration of one task graded by one `mutation_check` named `catches`, holding
/// `result` as its stored `mutation-checks/catches.json` when given. Returns the working
/// directory, the skill directory and the task's run directory.
fn iteration(root: &std::path::Path, result: Option<Value>) -> (PathBuf, PathBuf, PathBuf) {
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
                    "id": "catches",
                    "type": "mutation_check",
                    "command": "cargo test --quiet",
                    "mutant": { "replace": { "src/pager.rs": "mutants/pager.rs" } }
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
    let run_dir = layout::cell_dir(&iteration_dir, "pos-eval", "without_skill");
    fs::create_dir_all(run_dir.join("mutation-checks")).unwrap();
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
    if let Some(result) = result {
        fs::write(
            run_dir.join("mutation-checks/catches.json"),
            serde_json::to_string(&result).unwrap(),
        )
        .unwrap();
    }
    (cwd, skill_dir, run_dir)
}

fn finalize(cwd: &std::path::Path, skill_dir: &std::path::Path) -> Assert {
    skill_eval()
        .current_dir(cwd)
        .args(["grade", "--skill-dir"])
        .arg(skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1", "--finalize"])
        .assert()
}

fn stored(passed: bool, evidence: &str, extra: Value) -> Value {
    let mut result = json!({
        "id": "catches",
        "passed": passed,
        "evidence": evidence,
        "mutant": { "exit_code": 101, "stdout": "", "stderr": "" },
        "definition_digest": "a",
        "run_record_digest": "b",
        "sources_digest": "c"
    });
    result
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    result
}

fn grading(run_dir: &std::path::Path) -> Value {
    serde_json::from_str(&fs::read_to_string(run_dir.join("grading.json")).unwrap()).unwrap()
}

#[test]
fn finalize_folds_a_mutation_check_result_into_the_pass_rate() {
    let (_tmp, root) = canonical_root();
    let killed = stored(
        true,
        "mutant killed: the command exited 101 with the mutant applied",
        json!({}),
    );
    let (cwd, skill_dir, run_dir) = iteration(&root, Some(killed));

    finalize(&cwd, &skill_dir).success();

    let grading = grading(&run_dir);
    let result = &grading["assertion_results"][0];
    assert_eq!(result["id"], "catches");
    assert_eq!(result["grader"], "mutation_check");
    assert_eq!(result["passed"], json!(true));
    assert_eq!(result["confidence"], json!(1.0));
    assert_eq!(grading["summary"]["pass_rate"], json!(1.0));
}

#[test]
fn finalize_reports_an_inconclusive_mutation_check_as_unverifiable() {
    let (_tmp, root) = canonical_root();
    let inconclusive = stored(
        false,
        "inconclusive: the command exited 1 on the reference implementation, so its failure on \
         the mutant proves nothing",
        json!({ "unverifiable": "inconclusive" }),
    );
    let (cwd, skill_dir, run_dir) = iteration(&root, Some(inconclusive));

    let output = finalize(&cwd, &skill_dir)
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).unwrap();

    let grading = grading(&run_dir);
    assert_eq!(
        grading["assertion_results"][0]["unverifiable"],
        json!("inconclusive")
    );
    assert_eq!(grading["summary"]["unverifiable"], json!(1));
    assert!(
        stdout.contains(
            "1 mutation_check unverifiable (timed out, could not run, or inconclusive), counted \
             as failed in pass_rate and tallied separately."
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains("0 substantive assertion(s) graded"),
        "{stdout}"
    );
}

#[test]
fn finalize_without_a_mutation_check_result_names_the_missing_file() {
    let (_tmp, root) = canonical_root();
    let (cwd, skill_dir, _run_dir) = iteration(&root, None);

    let output = finalize(&cwd, &skill_dir)
        .failure()
        .get_output()
        .stderr
        .clone();
    let stderr = String::from_utf8(output).unwrap();

    assert!(stderr.contains("missing mutation_check result"), "{stderr}");
    assert!(stderr.contains("mutation-checks/catches.json"), "{stderr}");
}
