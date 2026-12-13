//! Pre-dispatch statistical-floor output for uniform and per-eval run counts.

use crate::helpers::*;

const ONE_RUN: &str = concat!(
    "statistical floor: 2 conditions × 1 run; minimum attainable ",
    "two-sided Fisher exact p on a binary endpoint is 1.0"
);
const THREE_RUNS: &str = concat!(
    "statistical floor: 2 conditions × 3 runs; minimum attainable ",
    "two-sided Fisher exact p on a binary endpoint is 0.10"
);

#[test]
fn runs_flag_prints_the_minimum_attainable_fisher_p_value() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--runs",
            "3",
            "--dry-run",
        ])
        .assert()
        .success()
        .stdout(predicates::str::contains(THREE_RUNS));
}

#[test]
fn mixed_per_eval_run_counts_print_each_floor_once_in_order() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [
        { "id": "e1", "prompt": "review MR 1", "expected_output": "a review", "runs": 3 },
        { "id": "e2", "prompt": "review MR 2", "expected_output": "a review" } ] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let assert = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--dry-run"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert_eq!(stdout.matches(ONE_RUN).count(), 1, "{stdout}");
    assert_eq!(stdout.matches(THREE_RUNS).count(), 1, "{stdout}");
    assert!(stdout.find(ONE_RUN) < stdout.find(THREE_RUNS), "{stdout}");
}

#[test]
fn excluded_evals_do_not_influence_the_statistical_floor() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [
        { "id": "e1", "prompt": "review MR 1", "expected_output": "a review" },
        { "id": "e2", "prompt": "review MR 2", "expected_output": "a review", "runs": 3 } ] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let assert = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--only",
            "e1",
            "--dry-run",
        ])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(stdout.contains(ONE_RUN), "{stdout}");
    assert!(
        !stdout.contains(THREE_RUNS),
        "excluded evals must not influence the notice: {stdout}"
    );
}

#[test]
fn sampled_judging_prints_the_non_binary_endpoint_instead_of_a_fisher_floor() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [{
        "id": "quality", "prompt": "review it", "expected_output": "a review",
        "assertions": [{
            "id": "design", "type": "llm_judge", "rubric": "Is it well designed?", "samples": 3
        }]
    }] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let assert = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--dry-run"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(
        stdout.contains(
            "statistical endpoint: 2 conditions × 1 run; LLM judge sample counts per assertion: 3"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains("vote proportion and pass^k; the binary Fisher exact floor does not apply"),
        "{stdout}"
    );
    assert!(!stdout.contains("statistical floor:"), "{stdout}");
}

#[test]
fn an_eval_whose_assertions_all_weigh_zero_prints_no_fisher_floor() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [{
        "id": "recorded", "prompt": "review it", "expected_output": "a review",
        "assertions": [{
            "id": "seen", "type": "transcript_check", "check": "ran tests", "weight": 0
        }]
    }] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let assert = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--dry-run"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(!stdout.contains("statistical floor:"), "{stdout}");
}

#[test]
fn a_weight_zero_sampled_judge_beside_a_binary_assertion_keeps_the_fisher_floor() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [{
        "id": "quality", "prompt": "review it", "expected_output": "a review",
        "assertions": [
            {"id": "seen", "type": "transcript_check", "check": "ran tests"},
            {"id": "design", "type": "llm_judge", "rubric": "Is it well designed?",
             "samples": 3, "weight": 0}
        ]
    }] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let assert = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--dry-run"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(stdout.contains("statistical floor:"), "{stdout}");
    assert!(!stdout.contains("statistical endpoint"), "{stdout}");
}

#[test]
fn only_weighted_sampled_judges_set_the_endpoint_sample_counts() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [{
        "id": "quality", "prompt": "review it", "expected_output": "a review",
        "assertions": [
            {"id": "design", "type": "llm_judge", "rubric": "Is it well designed?", "samples": 3},
            {"id": "tone", "type": "llm_judge", "rubric": "Is it kind?",
             "samples": 5, "weight": 0}
        ]
    }] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let assert = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--dry-run"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(
        stdout.contains("LLM judge sample counts per assertion: 3"),
        "{stdout}"
    );
    assert!(
        !stdout.contains("LLM judge sample counts per assertion: 3, 5"),
        "{stdout}"
    );
}

#[test]
fn sampled_endpoint_resolves_run_default_and_assertion_overrides() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [{
        "id": "quality", "prompt": "review it", "expected_output": "a review",
        "assertions": [
            {"id": "defaulted", "type": "llm_judge", "rubric": "Good?"},
            {"id": "overridden", "type": "llm_judge", "rubric": "Safe?", "samples": 3}
        ]
    }] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let assert = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--judge-samples",
            "5",
            "--dry-run",
        ])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(
        stdout.contains("LLM judge sample counts per assertion: 3, 5"),
        "{stdout}"
    );
}

#[test]
fn rubric_evals_print_the_stratified_rank_test_floor_instead_of_a_fisher_floor() {
    let tmp = tempfile::TempDir::new().unwrap();
    let rubric = r#"{"id": "defect", "type": "rubric_judge", "question": "Found it?",
        "levels": [{"points": 0, "criteria": "No."}, {"points": 1, "criteria": "Yes."}]}"#;
    let evals = format!(
        r#"{{ "skill_name": "mr-review", "evals": [
        {{ "id": "e1", "prompt": "review MR 1", "expected_output": "a review", "runs": 3,
           "assertions": [{rubric}] }},
        {{ "id": "e2", "prompt": "review MR 2", "expected_output": "a review", "runs": 3,
           "assertions": [{rubric}] }},
        {{ "id": "e3", "prompt": "review MR 3", "expected_output": "a review" }} ] }}"#
    );
    let (skill_dir, cwd) = setup(tmp.path(), &evals);
    let assert = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--dry-run"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    // 2 / C(6, 3)^2 for two rubric evals at three runs each.
    assert!(
        stdout.contains(concat!(
            "statistical test: 2 rubric evals, 2 conditions × 6 runs in all; aggregate reports ",
            "a stratified Mann-Whitney test of the per-run rubric score, whose minimum ",
            "attainable two-sided p is 0.0050"
        )),
        "{stdout}"
    );
    // The eval without a rubric keeps its Fisher floor; the rubric evals do not.
    assert_eq!(stdout.matches("statistical floor:").count(), 1, "{stdout}");
    assert!(stdout.contains(ONE_RUN), "{stdout}");
    assert!(!stdout.contains(THREE_RUNS), "{stdout}");
    // A rubric eval exists, so there is no hypothetical to print.
    assert!(!stdout.contains("if scored by rubric_judge"), "{stdout}");
}

#[test]
fn binary_evals_also_print_the_hypothetical_rubric_floor() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [
        { "id": "e1", "prompt": "review MR 1", "expected_output": "a review", "runs": 3 },
        { "id": "e2", "prompt": "review MR 2", "expected_output": "a review", "runs": 3 },
        { "id": "e3", "prompt": "review MR 3", "expected_output": "a review", "runs": 3 } ] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let assert = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert_eq!(stdout.matches(THREE_RUNS).count(), 1, "{stdout}");
    assert!(
        stdout.contains(
            "statistical test (if scored by rubric_judge): 3 evals, 2 conditions × 9 runs in all"
        ),
        "{stdout}"
    );
    assert!(stdout.contains("would be 2.5e-4"), "{stdout}");
}

#[test]
fn the_rubric_hint_counts_sampled_evals_too() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [
        { "id": "e1", "prompt": "review MR 1", "expected_output": "a review", "runs": 2,
          "assertions": [{
            "id": "design", "type": "llm_judge", "rubric": "Is it well designed?", "samples": 3
          }] },
        { "id": "e2", "prompt": "review MR 2", "expected_output": "a review", "runs": 3 } ] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let assert = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(
        stdout.contains("2 evals, 2 conditions × 5 runs in all"),
        "{stdout}"
    );
    assert!(stdout.contains("would be 0.017"), "{stdout}");
}

#[test]
fn a_single_eval_prints_no_rubric_hint() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let assert = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    assert!(!stdout.contains("if scored by rubric_judge"), "{stdout}");
}
