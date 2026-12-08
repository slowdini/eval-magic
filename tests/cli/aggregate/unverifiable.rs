//! Unverifiable check results in the per-assertion counts and the validity warnings.

use super::assertions::write_timed_run;
use super::*;
use serde_json::json;

/// A grading with one `held-out` command check that did not pass: `marker` says why when it is
/// unverifiable, and `weight` is stamped on the result. `None` for `marker` is an ordinary failure.
fn command_check_grading(marker: Option<&str>, weight: Option<f64>) -> serde_json::Value {
    let mut result = json!({
        "id": "held-out", "passed": false, "evidence": "stored result", "grader": "command_check"
    });
    if let Some(marker) = marker {
        result["unverifiable"] = json!(marker);
    }
    if let Some(weight) = weight {
        result["weight"] = json!(weight);
    }
    let summary = if weight == Some(0.0) {
        json!({"passed": 0, "failed": 0, "total": 0, "pass_rate": 0.0})
    } else if marker.is_some() {
        json!({"passed": 0, "failed": 1, "total": 1, "pass_rate": 0.0, "unverifiable": 1})
    } else {
        json!({"passed": 0, "failed": 1, "total": 1, "pass_rate": 0.0})
    };
    json!({ "assertion_results": [result], "summary": summary })
}

/// `aggregate`: an unverifiable result is counted in the per-assertion cell and, because it costs
/// the condition a scored check, raises a validity warning for that condition alone.
#[test]
fn aggregate_tallies_unverifiable_results_and_warns_for_each_condition_that_lost_checks() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    write_timed_run(
        &iteration_dir,
        "with_skill",
        1,
        command_check_grading(Some("timed_out"), None),
    );
    write_timed_run(
        &iteration_dir,
        "with_skill",
        2,
        command_check_grading(Some("could_not_run"), None),
    );
    write_timed_run(
        &iteration_dir,
        "without_skill",
        1,
        command_check_grading(None, None),
    );

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    let cells = &benchmark["assertions"]["e1"]["held-out"];
    assert_eq!(
        cells["with_skill"],
        json!({"passed": 0, "n": 2, "unverifiable": 2})
    );
    assert_eq!(cells["without_skill"], json!({"passed": 0, "n": 1}));
    assert!(cells["without_skill"].get("unverifiable").is_none());

    let warnings = benchmark["validity_warnings"].as_array().unwrap();
    assert!(
        warnings.contains(&json!(
            "condition 'with_skill' had 2 unverifiable check result(s) \
             (timed_out: 1, could_not_run: 1) — each counts as a failure in pass_rate, so a \
             condition that loses more checks than the other is not compared like for like. \
             See `eval-magic docs assertions` for what each kind means and how to retry."
        )),
        "{warnings:?}"
    );
    assert!(
        !benchmark["validity_warnings"]
            .to_string()
            .contains("condition 'without_skill' had"),
        "{warnings:?}"
    );
}

/// `aggregate`: a result with weight 0 does not touch `pass_rate`, so it raises no warning, but the
/// per-assertion cell still reports what happened.
#[test]
fn aggregate_does_not_warn_about_an_unverifiable_result_that_weighs_nothing() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    write_timed_run(
        &iteration_dir,
        "with_skill",
        1,
        command_check_grading(Some("timed_out"), Some(0.0)),
    );
    write_timed_run(
        &iteration_dir,
        "without_skill",
        1,
        command_check_grading(None, Some(0.0)),
    );

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    assert_eq!(
        benchmark["assertions"]["e1"]["held-out"]["with_skill"],
        json!({"passed": 0, "n": 1, "unverifiable": 1})
    );
    let warnings = benchmark["validity_warnings"].to_string();
    assert!(
        !warnings.contains("unverifiable check result"),
        "{warnings}"
    );
}
