use super::*;
use eval_magic::core::layout;
use serde_json::json;

fn write_grading_json_in(run_dir: &std::path::Path, grading: serde_json::Value) {
    fs::create_dir_all(run_dir).unwrap();
    fs::write(
        run_dir.join("grading.json"),
        serde_json::to_string(&grading).unwrap(),
    )
    .unwrap();
}

fn sampled_grading(passed: u32, total: u32) -> serde_json::Value {
    let proportion = f64::from(passed) / f64::from(total);
    let judge_samples: Vec<serde_json::Value> = (1..=total)
        .map(|sample_index| {
            let sample_passed = sample_index <= passed;
            json!({
                "sample_index": sample_index,
                "passed": sample_passed,
                "evidence": format!("sample {sample_index}"),
                "confidence": 0.8
            })
        })
        .collect();
    let pass_power_k = proportion.powf(f64::from(total));
    json!({
        "assertion_results": [{
            "id": "quality",
            "grader": "llm_judge",
            "votes": {
                "passed": passed,
                "failed": total - passed,
                "total": total,
                "proportion": proportion,
                "pass_power_k": pass_power_k
            },
            "judge_samples": judge_samples
        }],
        "summary": {
            "total": 1,
            "pass_rate": proportion,
            "vote_proportion": proportion,
            "pass_power_k": pass_power_k
        }
    })
}

/// `aggregate`: substantive assertion results are counted separately for each
/// eval, assertion, and condition, while framework meta-results stay out of the
/// effectiveness report.
#[test]
fn aggregate_rolls_up_substantive_assertions_by_eval_and_condition() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);

    let runs = [
        (
            "with_skill",
            1,
            json!([
                {"id": "behavior", "passed": true, "evidence": "yes", "grader": "llm_judge"},
                {"id": "held-out", "passed": false, "evidence": "exit 1", "grader": "command_check"}
            ]),
        ),
        (
            "with_skill",
            2,
            json!([
                {"id": "behavior", "passed": true, "evidence": "yes", "grader": "llm_judge"},
                {"id": "observed-tool", "passed": true, "evidence": "seen", "grader": "transcript_check"}
            ]),
        ),
        (
            "without_skill",
            1,
            json!([
                {"id": "behavior", "passed": false, "evidence": "no", "grader": "llm_judge"},
                {"id": "held-out", "passed": true, "evidence": "exit 0", "grader": "command_check"}
            ]),
        ),
        (
            "without_skill",
            2,
            json!([
                {"id": "behavior", "passed": true, "evidence": "yes", "grader": "llm_judge"},
                {"id": "held-out", "passed": false, "evidence": "exit 1", "grader": "command_check"},
                {"id": "focused-change", "passed": false, "evidence": "too large", "grader": "diff_scope"}
            ]),
        ),
    ];

    for (condition, run_index, assertion_results) in runs {
        let passed = assertion_results
            .as_array()
            .unwrap()
            .iter()
            .filter(|result| result["passed"] == true)
            .count();
        let total = assertion_results.as_array().unwrap().len();
        let run_dir =
            layout::cell_dir(&iteration_dir, "e1", condition).join(format!("run-{run_index}"));
        write_grading_json_in(
            &run_dir,
            json!({
                "assertion_results": assertion_results,
                "summary": {
                    "passed": passed,
                    "failed": total - passed,
                    "total": total,
                    "pass_rate": passed as f64 / total as f64
                },
                "meta_results": [{
                    "id": "__skill_invoked",
                    "passed": true,
                    "evidence": "seen",
                    "grader": "transcript_check"
                }],
                "meta_summary": {
                    "passed": 1,
                    "failed": 0,
                    "total": 1,
                    "skill_invoked": true
                }
            }),
        );
        write_timing_in(&run_dir, json!({"total_tokens": 1000, "duration_ms": 100}));
    }

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    assert_eq!(
        benchmark["assertions"],
        json!({
            "e1": {
                "behavior": {
                    "with_skill": {"passed": 2, "n": 2},
                    "without_skill": {"passed": 1, "n": 2}
                },
                "held-out": {
                    "with_skill": {"passed": 0, "n": 1},
                    "without_skill": {"passed": 1, "n": 2}
                },
                "focused-change": {
                    "without_skill": {"passed": 0, "n": 1}
                },
                "observed-tool": {
                    "with_skill": {"passed": 1, "n": 1}
                }
            }
        })
    );
    assert_eq!(benchmark["delta"]["pass_rate"], 0.333);
    assert!(
        !benchmark["assertions"]
            .to_string()
            .contains("__skill_invoked")
    );
}

/// Four `with_skill` runs whose `__skill_invoked` checks ended as `outcomes`
/// (`passed`, `via`), beside four `without_skill` runs.
fn write_invocation_runs(iteration_dir: &std::path::Path, outcomes: [(bool, Option<&str>); 4]) {
    for (index, (passed, via)) in outcomes.into_iter().enumerate() {
        let run_dir =
            layout::cell_dir(iteration_dir, "e1", "with_skill").join(format!("run-{}", index + 1));
        let mut meta = json!({
            "id": "__skill_invoked",
            "passed": passed,
            "evidence": "from the transcript",
            "grader": "transcript_check"
        });
        if let Some(via) = via {
            meta["via"] = json!(via);
        }
        write_grading_json_in(
            &run_dir,
            json!({
                "assertion_results": [],
                "summary": {"passed": 1, "failed": 0, "total": 1, "pass_rate": 1.0},
                "meta_results": [meta],
                "meta_summary": {
                    "passed": u32::from(passed),
                    "failed": u32::from(!passed),
                    "total": 1,
                    "skill_invoked": passed
                }
            }),
        );
        write_timing_in(&run_dir, json!({"total_tokens": 1000, "duration_ms": 100}));
        let baseline_dir = layout::cell_dir(iteration_dir, "e1", "without_skill")
            .join(format!("run-{}", index + 1));
        write_grading_in(&baseline_dir, 1.0);
        write_timing_in(
            &baseline_dir,
            json!({"total_tokens": 1000, "duration_ms": 100}),
        );
    }
}

fn validity_warnings(benchmark: &serde_json::Value) -> Vec<&str> {
    benchmark["validity_warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|warning| warning.as_str().unwrap())
        .collect()
}

/// A run credited only by a staged `SKILL.md` read counts toward the rate,
/// is counted apart as `skill_read_only_n`, and the warning says how many.
#[test]
fn aggregate_counts_staged_reads_in_the_rate_and_names_them_in_the_warning() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    write_invocation_runs(
        &iteration_dir,
        [
            (true, Some("signature")),
            (true, Some("signature")),
            (true, Some("staged_read")),
            (false, None),
        ],
    );

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    let with_skill = &benchmark["run_summary"]["with_skill"];
    assert_eq!(with_skill["skill_invocation_n"], json!(4));
    assert_eq!(with_skill["skill_invocation_rate"], json!(0.75));
    assert_eq!(with_skill["skill_read_only_n"], json!(1));
    assert!(
        benchmark["run_summary"]["without_skill"]
            .get("skill_read_only_n")
            .is_none(),
        "a condition without the skill has no read-only count: {benchmark}"
    );
    assert!(
        validity_warnings(&benchmark).contains(
            &"condition 'with_skill' had skill loaded but invocation rate 75% (4 runs checked; 1 counted from a staged SKILL.md read, not a host-reported invocation) — substantive results may not reflect skill effectiveness."
        ),
        "{:?}",
        benchmark["validity_warnings"]
    );
}

/// One `with_skill` run of a `skill_should_trigger: false` eval. Its grading carries a
/// `__skill_not_invoked` result (`passed` means confirmed unused) and a `meta_summary` whose
/// `skill_invoked` is whether the skill was seen in use, `null` when that is undetermined.
fn write_negative_run(
    iteration_dir: &std::path::Path,
    eval_id: &str,
    run_index: u32,
    outcome: (bool, Option<&str>, Option<&str>),
) {
    let (passed, via, unverifiable) = outcome;
    let mut meta = json!({
        "id": "__skill_not_invoked",
        "passed": passed,
        "evidence": "from the transcript",
        "grader": "transcript_check"
    });
    if let Some(via) = via {
        meta["via"] = json!(via);
    }
    if let Some(unverifiable) = unverifiable {
        meta["unverifiable"] = json!(unverifiable);
    }
    let skill_invoked = match (passed, unverifiable) {
        (_, Some(_)) => json!(null),
        (passed, None) => json!(!passed),
    };
    let run_dir =
        layout::cell_dir(iteration_dir, eval_id, "with_skill").join(format!("run-{run_index}"));
    write_grading_json_in(
        &run_dir,
        json!({
            "assertion_results": [],
            "summary": {"passed": 1, "failed": 0, "total": 1, "pass_rate": 1.0},
            "meta_results": [meta],
            "meta_summary": {
                "passed": u32::from(passed),
                "failed": u32::from(!passed),
                "total": 1,
                "skill_invoked": skill_invoked
            }
        }),
    );
    write_timing_in(&run_dir, json!({"total_tokens": 1000, "duration_ms": 100}));
}

/// Negative runs are rolled up apart from the invocation rate: a run that used the skill is
/// a false trigger in the number, and an unverifiable one is the only thing that warns.
#[test]
fn aggregate_reports_non_invocation_apart_from_the_invocation_rate() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    // Positive eval: one run saw the skill used (by signature), one did not.
    for (index, passed) in [(1, true), (2, false)] {
        let run_dir =
            layout::cell_dir(&iteration_dir, "e1", "with_skill").join(format!("run-{index}"));
        let meta = if passed {
            json!({"id": "__skill_invoked", "passed": true, "via": "signature",
                   "evidence": "seen", "grader": "transcript_check"})
        } else {
            json!({"id": "__skill_invoked", "passed": false,
                   "evidence": "not seen", "grader": "transcript_check"})
        };
        write_grading_json_in(
            &run_dir,
            json!({
                "assertion_results": [],
                "summary": {"passed": 1, "failed": 0, "total": 1, "pass_rate": 1.0},
                "meta_results": [meta],
                "meta_summary": {"passed": u32::from(passed), "failed": u32::from(!passed),
                                 "total": 1, "skill_invoked": passed}
            }),
        );
        write_timing_in(&run_dir, json!({"total_tokens": 1000, "duration_ms": 100}));
    }
    // Negative eval: two confirmed unused, one used through a staged read, one unverifiable.
    let outcomes = [
        (true, None, None),
        (true, None, None),
        (false, Some("staged_read"), None),
        (false, None, Some("evidence_incomplete")),
    ];
    for (index, outcome) in outcomes.into_iter().enumerate() {
        write_negative_run(&iteration_dir, "e2", index as u32 + 1, outcome);
    }
    for eval_id in ["e1", "e2"] {
        for index in 1..=4 {
            let baseline_dir = layout::cell_dir(&iteration_dir, eval_id, "without_skill")
                .join(format!("run-{index}"));
            write_grading_in(&baseline_dir, 1.0);
            write_timing_in(
                &baseline_dir,
                json!({"total_tokens": 1000, "duration_ms": 100}),
            );
        }
    }

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    let with_skill = &benchmark["run_summary"]["with_skill"];
    assert_eq!(with_skill["skill_invocation_n"], json!(2), "{with_skill}");
    assert_eq!(with_skill["skill_invocation_rate"], json!(0.5));
    assert_eq!(
        with_skill["skill_read_only_n"],
        json!(0),
        "a negative run's staged read is not a counted invocation"
    );
    assert_eq!(
        with_skill["skill_non_invocation"],
        json!({"n": 3, "rate": 0.667, "unverifiable": 1})
    );
    assert!(
        benchmark["run_summary"]["without_skill"]
            .get("skill_non_invocation")
            .is_none(),
        "the control arm is not measured: {benchmark}"
    );
    assert!(
        !benchmark["assertions"]
            .to_string()
            .contains("__skill_not_invoked")
    );
    let about_negative_evals: Vec<&str> = validity_warnings(&benchmark)
        .into_iter()
        .filter(|warning| warning.contains("skill_should_trigger"))
        .collect();
    assert_eq!(
        about_negative_evals,
        vec![
            "condition 'with_skill' had 1 skill_should_trigger: false run(s) whose non-invocation could not be verified (incomplete transcript or no deterministic signal) — they are excluded from skill_non_invocation.rate."
        ],
        "a run that used the skill warns only on stderr, not here"
    );
}

#[test]
fn aggregate_omits_skill_non_invocation_when_no_negative_run_was_graded() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    write_invocation_runs(
        &iteration_dir,
        [
            (true, Some("signature")),
            (true, Some("signature")),
            (true, Some("signature")),
            (true, Some("signature")),
        ],
    );

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    assert!(
        benchmark["run_summary"]["with_skill"]
            .get("skill_non_invocation")
            .is_none(),
        "{benchmark}"
    );
}

/// With no read-credited run the warning keeps its original wording.
#[test]
fn aggregate_warning_is_unchanged_when_no_read_was_counted() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    write_invocation_runs(
        &iteration_dir,
        [
            (true, Some("signature")),
            (true, Some("signature")),
            (true, Some("signature")),
            (false, None),
        ],
    );

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    let with_skill = &benchmark["run_summary"]["with_skill"];
    assert_eq!(with_skill["skill_invocation_rate"], json!(0.75));
    assert_eq!(with_skill["skill_read_only_n"], json!(0));
    assert!(
        validity_warnings(&benchmark).contains(
            &"condition 'with_skill' had skill loaded but invocation rate 75% (4 runs checked) — substantive results may not reflect skill effectiveness."
        ),
        "{:?}",
        benchmark["validity_warnings"]
    );
}

#[test]
fn aggregate_surfaces_sampled_votes_and_pass_power_k_by_condition() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);

    for (condition, run_index, passed) in [
        ("with_skill", 1, 3),
        ("with_skill", 2, 4),
        ("without_skill", 1, 2),
        ("without_skill", 2, 2),
    ] {
        let run_dir =
            layout::cell_dir(&iteration_dir, "e1", condition).join(format!("run-{run_index}"));
        write_grading_json_in(&run_dir, sampled_grading(passed, 4));
        write_timing_in(&run_dir, json!({"total_tokens": 1000, "duration_ms": 100}));
    }

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    assert_eq!(
        benchmark["assertions"]["e1"]["quality"]["with_skill"],
        json!({
            "votes": {"passed": 7, "failed": 1, "total": 8, "proportion": 0.875},
            "samples_per_run": 4,
            "run_count": 2,
            "pass_power_k": 0.586181640625
        })
    );
    assert_eq!(
        benchmark["assertions"]["e1"]["quality"]["without_skill"],
        json!({
            "votes": {"passed": 4, "failed": 4, "total": 8, "proportion": 0.5},
            "samples_per_run": 4,
            "run_count": 2,
            "pass_power_k": 0.0625
        })
    );
    assert_eq!(
        benchmark["run_summary"]["with_skill"]["vote_proportion"],
        json!({"mean": 0.875, "stddev": 0.125, "n": 2})
    );
    assert_eq!(
        benchmark["run_summary"]["with_skill"]["pass_power_k"],
        json!({"mean": 0.658203, "stddev": 0.341797, "n": 2})
    );
    assert_eq!(benchmark["delta"]["vote_proportion"], 0.375);
    assert_eq!(benchmark["delta"]["pass_power_k"], 0.595703);
}

/// A rubric-only grading: one `rubric_judge` assertion on a 0–2 scale with a
/// single verdict, scored `points` or unverifiable when `None`.
fn rubric_grading(points: Option<u32>) -> serde_json::Value {
    let normalized = points.map(|points| f64::from(points) / 2.0);
    let sample = match points {
        Some(points) => json!({
            "sample_index": 1, "points": points, "evidence": "quote", "confidence": 0.9
        }),
        None => json!({
            "sample_index": 1, "points": null, "unverifiable": "missing",
            "evidence": "judge response missing", "confidence": 0.0
        }),
    };
    json!({
        "assertion_results": [{
            "id": "defect",
            "grader": "rubric_judge",
            "min_points": 0,
            "max_points": 2,
            "score": {
                "points": points.map(f64::from),
                "normalized": normalized,
                "verified": u32::from(points.is_some()),
                "unverifiable": u32::from(points.is_none()),
                "total": 1
            },
            "judge_samples": [sample]
        }],
        "summary": {"passed": 0, "failed": 0, "total": 0, "pass_rate": 0.0},
        "score_summary": {
            "total": 1,
            "scored": u32::from(points.is_some()),
            "unverifiable": u32::from(points.is_none()),
            "unverifiable_samples": u32::from(points.is_none()),
            "points": points.map_or(0.0, f64::from),
            "max_points": if points.is_some() { 2 } else { 0 },
            "normalized": normalized
        }
    })
}

/// `aggregate`: rubric-only runs report a per-run rubric score instead of an
/// invented 0 pass rate, keep unverifiable verdicts out of it, and test the
/// conditions with an exact rank test stratified by eval.
#[test]
fn aggregate_reports_rubric_scores_unverifiable_counts_and_a_stratified_rank_test() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);

    let runs = [
        ("e1", "with_skill", [Some(2), Some(2)]),
        ("e1", "without_skill", [Some(0), Some(1)]),
        ("e2", "with_skill", [Some(1), None]),
        ("e2", "without_skill", [Some(0), Some(0)]),
    ];
    for (eval_id, condition, points) in runs {
        for (offset, points) in points.into_iter().enumerate() {
            let run_dir = layout::cell_dir(&iteration_dir, eval_id, condition)
                .join(format!("run-{}", offset + 1));
            write_grading_json_in(&run_dir, rubric_grading(points));
            write_timing_in(&run_dir, json!({"total_tokens": 1000, "duration_ms": 100}));
        }
    }

    let output = agg_cmd(&cwd, &skill_dir).assert().success();
    let stderr = String::from_utf8_lossy(&output.get_output().stderr);

    let benchmark = read_benchmark(&iteration_dir);
    let with = &benchmark["run_summary"]["with_skill"];
    let without = &benchmark["run_summary"]["without_skill"];
    assert_eq!(
        with["rubric_score"],
        json!({"mean": 0.833, "stddev": 0.236, "n": 3})
    );
    assert_eq!(without["rubric_score"]["mean"], 0.125);
    assert_eq!(without["rubric_score"]["n"], 4);
    assert_eq!(
        with["rubric_unverifiable"],
        json!({"assertions": 1, "samples": 1})
    );
    assert_eq!(
        without["rubric_unverifiable"],
        json!({"assertions": 0, "samples": 0})
    );
    // No pass/fail assertion ran, so there is no pass-rate sample at all.
    assert_eq!(with["pass_rate"]["n"], 0);
    assert_eq!(benchmark["delta"]["rubric_score"], 0.708);

    let test = &benchmark["rubric_test"];
    assert_eq!(test["endpoint"], "rubric_score");
    assert_eq!(test["direction"], "with_skill vs without_skill");
    assert_eq!(test["method"], "stratified_mann_whitney_exact");
    assert_eq!(test["strata"], 2);
    assert_eq!(
        (test["n_a"].clone(), test["n_b"].clone()),
        (json!(3), json!(4))
    );
    assert_eq!(test["u"], 6.0);
    assert_eq!(test["probability_of_superiority"], 1.0);
    // Both evals are perfectly separated: (1/6)(1/3) for the observed extreme.
    // e2's tied zeros mean a label shuffle can never put its with_skill run
    // strictly below both others, so the opposite extreme is unreachable and
    // the two-sided p is that one tail.
    let p = test["p_value"].as_f64().unwrap();
    assert!((p - 1.0 / 18.0).abs() < 1e-9, "{p}");

    let cell = &benchmark["assertions"]["e2"]["defect"]["with_skill"];
    assert_eq!(
        *cell,
        json!({
            "min_points": 0, "max_points": 2, "mean_points": 1.0, "normalized": 0.5,
            "scored_runs": 1, "unverifiable_runs": 1, "run_count": 2,
            "unverifiable_samples": 1, "distribution": {"1": 1}
        })
    );
    assert_eq!(
        benchmark["assertions"]["e1"]["defect"]["without_skill"]["distribution"],
        json!({"0": 1, "1": 1})
    );

    let warnings = benchmark["validity_warnings"].to_string();
    assert!(
        warnings.contains("condition 'with_skill' had 1 unverifiable rubric verdict(s)"),
        "{warnings}"
    );
    assert!(!warnings.contains("uneven run counts"), "{warnings}");
    assert!(!warnings.contains("incomplete timing"), "{warnings}");
    assert!(stderr.contains("unverifiable rubric verdict"), "{stderr}");
}

/// `aggregate`: a campaign without rubric assertions carries no rubric fields.
#[test]
fn aggregate_without_rubrics_omits_every_rubric_field() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    for condition in ["with_skill", "without_skill"] {
        let run_dir = layout::cell_dir(&iteration_dir, "e1", condition);
        write_grading_json_in(&run_dir, sampled_grading(1, 2));
    }
    agg_cmd(&cwd, &skill_dir).assert().success();
    let benchmark = read_benchmark(&iteration_dir);
    assert!(benchmark.get("rubric_test").is_none());
    assert!(benchmark["delta"].get("rubric_score").is_none());
    assert!(
        benchmark["run_summary"]["with_skill"]
            .get("rubric_score")
            .is_none()
    );
    assert!(
        benchmark["run_summary"]["with_skill"]
            .get("rubric_unverifiable")
            .is_none()
    );
}

/// Write run `run` of eval `e1` with the given grading and complete timing.
pub(super) fn write_timed_run(
    iteration_dir: &std::path::Path,
    condition: &str,
    run: u32,
    grading: serde_json::Value,
) {
    let run_dir = layout::cell_dir(iteration_dir, "e1", condition).join(format!("run-{run}"));
    write_grading_json_in(&run_dir, grading);
    write_timing_in(&run_dir, json!({"total_tokens": 1000, "duration_ms": 100}));
}

/// `aggregate`: a rubric-only campaign has no pass-rate samples, so uneven run
/// counts are judged from the graded runs.
#[test]
fn aggregate_warns_on_uneven_run_counts_in_a_rubric_only_campaign() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    write_timed_run(&iteration_dir, "with_skill", 1, rubric_grading(Some(2)));
    write_timed_run(&iteration_dir, "with_skill", 2, rubric_grading(Some(1)));
    write_timed_run(&iteration_dir, "without_skill", 1, rubric_grading(Some(0)));

    agg_cmd(&cwd, &skill_dir).assert().success();

    let warnings = read_benchmark(&iteration_dir)["validity_warnings"].to_string();
    assert!(
        warnings.contains("uneven run counts (with_skill: 2, without_skill: 1)"),
        "{warnings}"
    );
}

/// `aggregate`: a rubric-only run with no timing is still a graded run whose
/// timing sample is missing.
#[test]
fn aggregate_warns_on_incomplete_timing_in_a_rubric_only_campaign() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    write_timed_run(&iteration_dir, "with_skill", 1, rubric_grading(Some(2)));
    write_grading_json_in(
        &layout::cell_dir(&iteration_dir, "e1", "without_skill").join("run-1"),
        rubric_grading(Some(0)),
    );

    agg_cmd(&cwd, &skill_dir).assert().success();

    let warnings = read_benchmark(&iteration_dir)["validity_warnings"].to_string();
    assert!(
        warnings.contains(
            "condition 'without_skill' has incomplete timing samples (total_tokens: 0/1; \
             duration_ms: 0/1)"
        ),
        "{warnings}"
    );
    assert!(
        !warnings.contains("condition 'with_skill' has incomplete"),
        "{warnings}"
    );
}

/// `aggregate`: a run graded on a rubric and on pass/fail assertions reports
/// both endpoints.
#[test]
fn aggregate_keeps_the_pass_rate_of_runs_that_also_carry_a_rubric_score() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    let mixed_grading = |points: u32, passed: bool| {
        let mut grading = rubric_grading(Some(points));
        grading["assertion_results"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": "compiles", "passed": passed, "evidence": "exit status"}));
        grading["summary"] = json!({
            "passed": u32::from(passed), "failed": u32::from(!passed), "total": 1,
            "pass_rate": if passed { 1.0 } else { 0.0 }
        });
        grading
    };
    write_timed_run(&iteration_dir, "with_skill", 1, mixed_grading(2, true));
    write_timed_run(&iteration_dir, "without_skill", 1, mixed_grading(0, false));

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    let with = &benchmark["run_summary"]["with_skill"];
    let without = &benchmark["run_summary"]["without_skill"];
    assert_eq!(
        with["pass_rate"],
        json!({"mean": 1.0, "stddev": 0.0, "n": 1})
    );
    assert_eq!(
        without["pass_rate"],
        json!({"mean": 0.0, "stddev": 0.0, "n": 1})
    );
    assert_eq!(benchmark["delta"]["pass_rate"], 1.0);
    assert_eq!(with["rubric_score"]["mean"], 1.0);
    assert_eq!(benchmark["delta"]["rubric_score"], 1.0);
}

/// A grading whose only assertion result is an informational one: `weight: 0`
/// records it, so the summary counts nothing and the run has no pass/fail endpoint.
fn informational_grading() -> serde_json::Value {
    json!({
        "assertion_results": [{
            "id": "trivia",
            "passed": false,
            "evidence": "exit status",
            "grader": "command_check",
            "weight": 0.0
        }],
        "summary": {"passed": 0, "failed": 0, "total": 0, "pass_rate": 0.0}
    })
}

/// `aggregate`: every eval's own pass rate is reported per condition, built
/// from the same per-run samples as `run_summary.pass_rate`.
#[test]
fn aggregate_reports_the_pass_rate_of_each_case_by_condition() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    let cell = |eval_id, condition| layout::cell_dir(&iteration_dir, eval_id, condition);
    write_grading_in(&cell("e1", "with_skill").join("run-1"), 1.0);
    write_grading_in(&cell("e1", "with_skill").join("run-2"), 0.5);
    write_grading_in(&cell("e1", "without_skill").join("run-1"), 0.0);
    write_grading_in(&cell("e2", "with_skill"), 1.0);
    write_grading_in(&cell("e2", "without_skill"), 1.0);

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    assert_eq!(
        benchmark["cases"],
        json!({
            "e1": {
                "with_skill": { "pass_rate": { "mean": 0.75, "stddev": 0.25, "n": 2 } },
                "without_skill": { "pass_rate": { "mean": 0.0, "stddev": 0.0, "n": 1 } }
            },
            "e2": {
                "with_skill": { "pass_rate": { "mean": 1.0, "stddev": 0.0, "n": 1 } },
                "without_skill": { "pass_rate": { "mean": 1.0, "stddev": 0.0, "n": 1 } }
            }
        })
    );
    // Cases sit right after the per-assertion rollup.
    let keys: Vec<&String> = benchmark.as_object().unwrap().keys().collect();
    let position = |name: &str| keys.iter().position(|key| *key == name).unwrap();
    assert_eq!(position("cases"), position("assertions") + 1, "{keys:?}");
}

/// `aggregate`: a run in which every pass/fail assertion has weight 0 has no
/// pass/fail endpoint, so it adds no pass-rate sample, though its assertion is
/// still counted.
#[test]
fn aggregate_gives_an_all_informational_run_no_pass_rate_sample() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    let with_skill = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    write_grading_json_in(&with_skill.join("run-1"), informational_grading());
    write_grading_in(&with_skill.join("run-2"), 1.0);
    write_grading_in(
        &layout::cell_dir(&iteration_dir, "e1", "without_skill").join("run-1"),
        0.0,
    );

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    assert_eq!(
        benchmark["run_summary"]["with_skill"]["pass_rate"],
        json!({ "mean": 1.0, "stddev": 0.0, "n": 1 })
    );
    assert_eq!(
        benchmark["cases"]["e1"]["with_skill"]["pass_rate"]["n"],
        json!(1)
    );
    assert_eq!(
        benchmark["assertions"]["e1"]["trivia"]["with_skill"],
        json!({ "passed": 0, "n": 1 })
    );
}

/// `aggregate`: with no pass/fail endpoint in any run there is nothing to report
/// per case, so `cases` is left out.
#[test]
fn aggregate_without_a_pass_fail_endpoint_in_any_run_omits_cases() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    for condition in ["with_skill", "without_skill"] {
        write_grading_json_in(
            &iteration_dir.join("eval-e1").join(condition),
            informational_grading(),
        );
    }

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    assert!(benchmark.get("cases").is_none(), "{benchmark}");
    assert_eq!(
        benchmark["run_summary"]["with_skill"]["pass_rate"]["n"],
        json!(0)
    );
}

#[test]
fn planning_coverage_counts_verified_failures() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration, &skill_md);
    let grading = |passed, unknown, grader| {
        let result = |id, grader, passed, unknown, weight| {
            let mut value = json!({"id":id,"grader":grader,"passed":passed,"evidence":"recorded"});
            if unknown {
                value["unverifiable"] = json!("evidence_incomplete");
            }
            if let Some(weight) = weight {
                value["weight"] = json!(weight);
            }
            value
        };
        json!({
            "assertion_results":[
                result("planning",grader,passed,unknown,None),
                result("observed","planning_check",false,true,Some(0)),
                result("ordinary","transcript_check",true,false,Some(0))
            ],
            "summary":{"passed":u32::from(passed),"failed":u32::from(!passed),"total":1,
                "pass_rate":f64::from(u32::from(passed)) }
        })
    };
    for (index, (passed, unknown)) in
        (1..).zip([(true, false), (true, false), (false, false), (false, true)])
    {
        write_timed_run(
            &iteration,
            "with_skill",
            index,
            grading(passed, unknown, "planning_check"),
        );
        write_timed_run(
            &iteration,
            "without_skill",
            index,
            grading(true, false, "planning_check"),
        );
    }
    agg_cmd(&cwd, &skill_dir).assert().success();
    let benchmark = read_benchmark(&iteration);
    let counts = &benchmark["assertions"]["e1"];
    assert_eq!(
        counts["planning"]["with_skill"],
        json!({"passed":2,"n":4,"verified":3,"unverifiable":1})
    );
    assert_eq!(
        counts["planning"]["without_skill"],
        json!({"passed":4,"n":4,"verified":4,"unverifiable":0})
    );
    assert_eq!(
        counts["observed"]["with_skill"],
        json!({"passed":0,"n":4,"verified":0,"unverifiable":4})
    );
    assert_eq!(counts["ordinary"]["with_skill"], json!({"passed":4,"n":4}));
    assert_eq!(
        benchmark["run_summary"]["with_skill"]["pass_rate"]["mean"],
        0.5
    );
    let warnings = benchmark["validity_warnings"].to_string();
    assert!(
        warnings.contains("condition 'with_skill' had 1 unverifiable check result"),
        "{warnings}"
    );
    assert!(
        !warnings.contains("condition 'without_skill' had"),
        "{warnings}"
    );

    write_timed_run(
        &iteration,
        "with_skill",
        4,
        grading(false, false, "transcript_check"),
    );
    agg_cmd(&cwd, &skill_dir)
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "inconsistent grading shapes for e1/planning/with_skill",
        ));
}
