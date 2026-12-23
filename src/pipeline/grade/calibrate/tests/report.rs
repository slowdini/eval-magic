//! Coverage, the report, its console rendering, and judge usage.

use super::*;

#[test]
fn coverage_notes_name_uncovered_levels_and_rubrics() {
    let env = Env::new();
    env.write("high", fixture("review-loop", "finds-defect", 3, "x"));
    env.write("low", fixture("review-loop", "finds-defect", 1, "x"));

    let plan = env.plan(&standard_evals());

    assert_eq!(
        plan.coverage_notes(),
        [
            "review-loop / finds-defect: no fixture for level(s) 2, 0",
            "Rubrics with no fixture: review-loop/other-rubric, second-eval/tidy, unused-eval/spare",
        ]
    );

    let complete = {
        let env = Env::new();
        env.write("one", fixture("only-eval", "r", 1, "x"));
        env.write("zero", fixture("only-eval", "r", 0, "x"));
        env.plan(&evals_with(vec![eval_json(
            "only-eval",
            vec![rubric("r", &[1, 0])],
        )]))
    };
    assert!(complete.coverage_notes().is_empty());
}

#[test]
fn report_lists_levels_without_fixture_and_uncalibrated_rubrics() {
    let env = Env::new();
    env.write("high", fixture("review-loop", "finds-defect", 3, "x"));
    env.write("low", fixture("review-loop", "finds-defect", 1, "x"));
    let evals = standard_evals();
    let plan = env.plan(&evals);

    let report = report_calibration(&plan, meta()).unwrap();

    assert_eq!(
        report.rubrics,
        [RubricCoverage {
            eval_id: "review-loop".to_string(),
            assertion_id: "finds-defect".to_string(),
            levels: vec![3, 2, 1, 0],
            levels_without_fixture: vec![2, 0],
        }]
    );
    assert_eq!(
        report.uncalibrated_rubrics,
        [
            "review-loop/other-rubric",
            "second-eval/tidy",
            "unused-eval/spare"
        ]
    );
    assert_eq!(plan.rubrics, report.rubrics);
    assert_eq!(plan.uncalibrated_rubrics, report.uncalibrated_rubrics);
}

#[test]
fn a_selection_limits_which_rubrics_count_as_uncalibrated() {
    let env = Env::new();
    env.write("one", fixture("review-loop", "finds-defect", 1, "x"));
    env.write("two", fixture("second-eval", "tidy", 1, "x"));
    let evals = standard_evals();
    let only = strings(&["review-loop"]);
    let skip = strings(&["review-loop"]);

    let mut inputs = env.inputs(&evals);
    inputs.only = Some(&only);
    let only_plan = plan_calibration(&inputs).unwrap();
    assert_eq!(only_plan.uncalibrated_rubrics, ["review-loop/other-rubric"]);

    let mut inputs = env.inputs(&evals);
    inputs.skip = Some(&skip);
    let skip_plan = plan_calibration(&inputs).unwrap();
    assert_eq!(skip_plan.uncalibrated_rubrics, ["unused-eval/spare"]);
}

fn statuses(report: &CalibrationReport) -> Vec<(String, FixtureStatus)> {
    report
        .fixtures
        .iter()
        .map(|fixture| (fixture.fixture.clone(), fixture.status))
        .collect()
}

#[test]
fn report_classifies_matched_mismatched_and_unverifiable() {
    let env = Env::new();
    env.write("a-matched", fixture("review-loop", "finds-defect", 3, "x"));
    env.write(
        "b-mismatched",
        fixture("review-loop", "finds-defect", 1, "x"),
    );
    env.write(
        "c-no-verdict",
        fixture("review-loop", "finds-defect", 0, "x"),
    );
    let plan = env.plan(&standard_evals());
    write_verdict(planned(&plan, "a-matched"), "finds-defect", verdict(3));
    write_verdict(planned(&plan, "b-mismatched"), "finds-defect", verdict(2));

    let report = report_calibration(&plan, meta()).unwrap();

    assert_eq!(
        statuses(&report),
        [
            ("a-matched".to_string(), FixtureStatus::Matched),
            ("b-mismatched".to_string(), FixtureStatus::Mismatched),
            ("c-no-verdict".to_string(), FixtureStatus::Unverifiable),
        ]
    );
    assert_eq!(
        report.summary,
        ReportSummary {
            fixtures: 3,
            matched: 1,
            mismatched: 1,
            unverifiable: 1
        }
    );
    assert_eq!(report.not_matched(), 2);
    let missing = &report.fixtures[2].verdicts[0];
    assert_eq!(missing.points, None);
    assert_eq!(missing.unverifiable, Some(UnverifiableReason::Missing));
    assert_eq!(report.fixtures[1].verdicts[0].points, Some(2));
}

#[test]
fn a_mismatch_beats_an_unverifiable_sample() {
    let env = Env::new();
    env.write("mixed", fixture("second-eval", "tidy", 1, "x"));
    let plan = env.plan(&sampled_evals("Tidy."));
    write_verdict(planned(&plan, "mixed"), "tidy__sample-1", verdict(0));

    let report = report_calibration(&plan, meta()).unwrap();

    let result = &report.fixtures[0];
    assert_eq!(result.status, FixtureStatus::Mismatched);
    assert_eq!(result.verdicts.len(), 2);
    assert_eq!(
        result.verdicts[1].unverifiable,
        Some(UnverifiableReason::Missing)
    );
}

#[test]
fn a_matching_sample_does_not_hide_an_unverifiable_one() {
    let env = Env::new();
    env.write("partial", fixture("second-eval", "tidy", 1, "x"));
    let plan = env.plan(&sampled_evals("Tidy."));
    write_verdict(planned(&plan, "partial"), "tidy__sample-1", verdict(1));

    let report = report_calibration(&plan, meta()).unwrap();

    assert_eq!(report.fixtures[0].status, FixtureStatus::Unverifiable);
}

#[test]
fn a_null_points_verdict_is_unverifiable_not_a_mismatch() {
    let env = Env::new();
    env.write("unsure", fixture("review-loop", "finds-defect", 2, "x"));
    let plan = env.plan(&standard_evals());
    write_verdict(
        planned(&plan, "unsure"),
        "finds-defect",
        json!({"points": null, "evidence": "no tool list", "confidence": 1.0}),
    );

    let report = report_calibration(&plan, meta()).unwrap();

    let result = &report.fixtures[0];
    assert_eq!(result.status, FixtureStatus::Unverifiable);
    assert_eq!(
        result.verdicts[0].unverifiable,
        Some(UnverifiableReason::JudgeUnverifiable)
    );
}

#[test]
fn report_warns_about_each_unusable_verdict_and_repeats_no_plan_warning() {
    let env = Env::new();
    let mut multi = eval_json("multi", vec![rubric("r", &[1, 0])]);
    multi["turns"] = json!([{"prompt": "go on", "deliver_when": "always"}]);
    env.write("m1", fixture("multi", "r", 1, "x"));
    let plan = env.plan(&evals_with(vec![multi]));

    let report = report_calibration(&plan, meta()).unwrap();

    let is_plan_warning =
        |warning: &String| warning.contains("is multi-turn, plan-mode or interactive");
    assert!(plan.warnings.iter().any(is_plan_warning), "{plan:?}");
    assert!(
        !report.warnings.iter().any(is_plan_warning),
        "the caller already printed the plan's warnings: {:?}",
        report.warnings
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.starts_with("missing rubric judge response: ")),
        "{:?}",
        report.warnings
    );
}

#[test]
fn render_lists_each_fixture_with_expected_and_judged_points() {
    let env = Env::new();
    env.write("level-0", fixture("review-loop", "finds-defect", 0, "x"));
    env.write(
        "level-1-longer-id",
        fixture("review-loop", "finds-defect", 1, "x"),
    );
    env.write("level-3", fixture("review-loop", "finds-defect", 3, "x"));
    let plan = env.plan(&standard_evals());
    write_verdict(
        planned(&plan, "level-1-longer-id"),
        "finds-defect",
        verdict(2),
    );
    write_verdict(planned(&plan, "level-3"), "finds-defect", verdict(3));

    let report = report_calibration(&plan, meta()).unwrap();

    let expected = [
        "review-loop / finds-defect (levels 3, 2, 1, 0)",
        "  level-0            expected 0  judged -  UNVERIFIABLE (missing)",
        "  level-1-longer-id  expected 1  judged 2  MISMATCH",
        "  level-3            expected 3  judged 3  matched",
        "  levels with no fixture: 2",
        "Rubrics with no fixture: review-loop/other-rubric, second-eval/tidy, unused-eval/spare",
        "Calibration: 1 of 3 fixture(s) matched, 1 mismatched, 1 unverifiable.",
    ]
    .join("\n");
    assert_eq!(report.render(), expected);
}

#[test]
fn render_joins_the_points_of_a_sampled_fixture_and_names_every_reason_once() {
    let env = Env::new();
    env.write("sampled", fixture("second-eval", "tidy", 1, "x"));
    let plan = env.plan(&sampled_evals("Tidy."));
    write_verdict(planned(&plan, "sampled"), "tidy__sample-1", verdict(1));
    write_verdict(
        planned(&plan, "sampled"),
        "tidy__sample-2",
        json!({"points": null, "evidence": "e", "confidence": 1.0}),
    );

    let report = report_calibration(&plan, meta()).unwrap();

    assert_eq!(
        report.render(),
        [
            "second-eval / tidy (levels 1, 0)",
            "  sampled  expected 1  judged 1, -  UNVERIFIABLE (judge_unverifiable)",
            "  levels with no fixture: 0",
            "Calibration: 0 of 1 fixture(s) matched, 0 mismatched, 1 unverifiable.",
        ]
        .join("\n")
    );
}

#[test]
fn report_validates_against_its_schema_and_is_written() {
    let env = Env::new();
    env.write(FIXTURE_ID, fixture("review-loop", "finds-defect", 3, "x"));
    let plan = env.plan(&standard_evals());
    write_verdict(planned(&plan, FIXTURE_ID), "finds-defect", verdict(3));

    let report = report_calibration(&plan, meta()).unwrap();

    assert_eq!(plan.report_path(), env.calibration.join("calibration.json"));
    let written = read_json(&plan.report_path());
    validate_against_schema::<Value>(SchemaName::CalibrationReport, &written, "calibration.json")
        .unwrap();
    let keys: Vec<&str> = written
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "generated",
            "harness",
            "judge_model",
            "fixtures",
            "rubrics",
            "uncalibrated_rubrics",
            "summary"
        ]
    );
    assert_eq!(written["harness"], "claude-code");
    assert_eq!(written["judge_model"], Value::Null);
    assert_eq!(written["fixtures"][0]["fixture"], FIXTURE_ID);
    assert_eq!(written["fixtures"][0]["expected_points"], 3);
    assert_eq!(written["fixtures"][0]["status"], "matched");
    assert_eq!(
        written["fixtures"][0]["cell"],
        report.fixtures[0].cell.as_str()
    );
    assert!(written.get("warnings").is_none());

    plan.remove_stale_report().unwrap();
    assert!(!plan.report_path().exists());
    plan.remove_stale_report().unwrap();
}

#[test]
fn planning_again_leaves_the_previous_report_alone() {
    let env = Env::new();
    env.write("one", fixture("review-loop", "finds-defect", 3, "x"));
    let evals = standard_evals();
    let plan = env.plan(&evals);
    report_calibration(&plan, meta()).unwrap();

    env.plan(&evals);

    assert!(
        plan.report_path().exists(),
        "a dry run keeps the last report"
    );
}

#[test]
fn report_carries_judge_usage_per_fixture() {
    let env = Env::new();
    env.write("a-reported", fixture("second-eval", "tidy", 1, "x"));
    env.write("b-unreported", fixture("second-eval", "tidy", 0, "x"));
    env.write("c-no-capture", fixture("second-eval", "tidy", 1, "x"));
    let plan = env.plan(&sampled_evals("Tidy."));
    let events = json!({
        "type": "result", "subtype": "success", "is_error": false, "result": "Done",
        "duration_ms": 10,
        "usage": {
            "input_tokens": 10, "output_tokens": 5,
            "cache_creation_input_tokens": 0, "cache_read_input_tokens": 100
        }
    });
    let reported = planned(&plan, "a-reported");
    fs::create_dir_all(capture_dir(reported, "tidy__sample-1")).unwrap();
    fs::write(
        capture_dir(reported, "tidy__sample-1").join("claude-events.jsonl"),
        format!("{events}\n"),
    )
    .unwrap();
    fs::create_dir_all(capture_dir(reported, "tidy__sample-2")).unwrap();
    let unreported = planned(&plan, "b-unreported");
    for stem in ["tidy__sample-1", "tidy__sample-2"] {
        fs::create_dir_all(capture_dir(unreported, stem)).unwrap();
    }

    let report = report_calibration(&plan, meta()).unwrap();

    let usage = |index: usize| report.fixtures[index].usage.clone();
    let reported = usage(0).expect("a-reported has captures");
    assert_eq!((reported.dispatches, reported.unreported), (2, 1));
    assert_eq!(reported.total_tokens, Some(115));
    let unreported = usage(1).expect("b-unreported has captures");
    assert_eq!((unreported.dispatches, unreported.unreported), (2, 2));
    assert_eq!(usage(2), None);

    let written = read_json(&plan.report_path());
    assert_eq!(written["fixtures"][0]["usage"]["dispatches"], 2);
    assert_eq!(written["fixtures"][0]["usage"]["total_tokens"], 115);
    assert_eq!(written["fixtures"][1]["usage"]["unreported"], 2);
    assert!(written["fixtures"][2].get("usage").is_none());
}
