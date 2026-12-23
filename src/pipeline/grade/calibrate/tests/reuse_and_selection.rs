//! Verdict reuse, `--only` / `--skip`, isolation from the iteration, and plan warnings.

use super::*;
use crate::core::layout;

/// A verdict file and a dispatcher capture directory for each of `tidy`'s two samples.
fn leave_attempts(fixture: &PlannedFixture) {
    for stem in ["tidy__sample-1", "tidy__sample-2"] {
        write_verdict(fixture, stem, verdict(1));
        let capture = capture_dir(fixture, stem);
        fs::create_dir_all(&capture).unwrap();
        fs::write(capture.join("claude-events.jsonl"), "{}\n").unwrap();
    }
}

fn attempts_left(fixture: &PlannedFixture) -> usize {
    ["tidy__sample-1", "tidy__sample-2"]
        .iter()
        .map(|stem| {
            usize::from(response_file(fixture, stem).exists())
                + usize::from(capture_dir(fixture, stem).exists())
        })
        .sum()
}

#[test]
fn an_unchanged_prompt_keeps_a_verdict_and_an_edited_rubric_or_overwrite_discards_it() {
    let env = Env::new();
    env.write("reused", fixture("second-eval", "tidy", 1, "x"));
    let evals = sampled_evals("Tidy.");

    let first = env.plan(&evals);
    assert_eq!(first.task_count, 2);
    assert_eq!(first.reused_verdicts, 0);
    leave_attempts(planned(&first, "reused"));

    let unchanged = env.plan(&evals);
    assert_eq!(unchanged.reused_verdicts, unchanged.task_count);
    assert_eq!(attempts_left(planned(&unchanged, "reused")), 4);

    // The prompt is unchanged here, so only `overwrite` can discard what is on disk.
    let mut inputs = env.inputs(&evals);
    inputs.overwrite = true;
    let overwritten = plan_calibration(&inputs).unwrap();
    assert_eq!(overwritten.reused_verdicts, 0);
    assert_eq!(attempts_left(planned(&overwritten, "reused")), 0);

    leave_attempts(planned(&overwritten, "reused"));
    let edited = env.plan(&sampled_evals("Tidy, and nothing else."));
    assert_eq!(edited.reused_verdicts, 0);
    assert_eq!(
        attempts_left(planned(&edited, "reused")),
        0,
        "an edited rubric invalidates the verdict and its capture"
    );
}

#[test]
fn a_dry_run_discards_no_verdict_whose_prompt_is_unchanged() {
    let env = Env::new();
    env.write("kept", fixture("second-eval", "tidy", 1, "x"));
    let evals = sampled_evals("Tidy.");
    leave_attempts(planned(&env.plan(&evals), "kept"));

    // A dry run alone reuses, as a real run does.
    let mut inputs = env.inputs(&evals);
    inputs.dry_run = true;
    let dry = plan_calibration(&inputs).unwrap();
    assert_eq!(dry.reused_verdicts, dry.task_count);
    assert_eq!(attempts_left(planned(&dry, "kept")), 4);

    // With `overwrite` it still discards nothing, and reports no verdict as reused, so the plan
    // counts every judge call a real `--overwrite` run would make.
    inputs.overwrite = true;
    let dry_overwrite = plan_calibration(&inputs).unwrap();
    assert_eq!(dry_overwrite.reused_verdicts, 0);
    assert_eq!(dry_overwrite.task_count, 2);
    assert_eq!(attempts_left(planned(&dry_overwrite, "kept")), 4);

    // A verdict for a changed prompt goes in every case: its new prompt is written beside it,
    // and a stale verdict there would be reused by the next run.
    let edited = sampled_evals("Tidy, and nothing else.");
    let mut inputs = env.inputs(&edited);
    inputs.dry_run = true;
    let dry_edited = plan_calibration(&inputs).unwrap();
    assert_eq!(dry_edited.reused_verdicts, 0);
    assert_eq!(attempts_left(planned(&dry_edited, "kept")), 0);

    // Without a dry run, `overwrite` discards a verdict that is still valid.
    leave_attempts(planned(&dry_edited, "kept"));
    let mut inputs = env.inputs(&edited);
    inputs.overwrite = true;
    let overwritten = plan_calibration(&inputs).unwrap();
    assert_eq!(overwritten.reused_verdicts, 0);
    assert_eq!(attempts_left(planned(&overwritten, "kept")), 0);
}

#[test]
fn an_empty_verdict_file_is_not_reused() {
    let env = Env::new();
    env.write("empty", fixture("second-eval", "tidy", 1, "x"));
    let evals = standard_evals();
    let first = env.plan(&evals);
    fs::write(response_file(planned(&first, "empty"), "tidy"), "").unwrap();

    let second = env.plan(&evals);

    assert_eq!(second.reused_verdicts, 0);
    assert!(!response_file(planned(&second, "empty"), "tidy").exists());
}

#[test]
fn selection_applies_only_and_skip_and_rejects_bad_ids() {
    let env = Env::new();
    env.write("in-review", fixture("review-loop", "finds-defect", 1, "x"));
    env.write("in-second", fixture("second-eval", "tidy", 1, "x"));
    let evals = standard_evals();
    let plan_with = |only: Option<&[String]>, skip: Option<&[String]>| {
        let mut inputs = env.inputs(&evals);
        inputs.only = only;
        inputs.skip = skip;
        plan_calibration(&inputs).map_err(|error| error.to_string())
    };
    let review = strings(&["review-loop"]);
    let second = strings(&["second-eval"]);

    assert_eq!(
        plan_with(Some(&review), Some(&second)).unwrap_err(),
        "use only one of --only / --skip, not both"
    );
    assert_eq!(
        plan_with(Some(&[]), None).unwrap_err(),
        "--only/--skip requires at least one eval id"
    );
    assert_eq!(
        plan_with(None, Some(&[])).unwrap_err(),
        "--only/--skip requires at least one eval id"
    );
    assert_eq!(
        plan_with(Some(&strings(&["nope", "review-loop", "also-nope"])), None).unwrap_err(),
        "unknown eval id(s): nope, also-nope. Available ids: review-loop, second-eval",
        "an eval without a fixture is not an available id"
    );
    assert_eq!(
        plan_with(None, Some(&strings(&["unused-eval"]))).unwrap_err(),
        "unknown eval id(s): unused-eval. Available ids: review-loop, second-eval"
    );
    assert_eq!(
        plan_with(None, Some(&strings(&["review-loop", "second-eval"]))).unwrap_err(),
        "--only/--skip left no calibration fixtures to judge"
    );

    let only = plan_with(Some(&review), None).unwrap();
    let ids: Vec<&str> = only
        .fixtures
        .iter()
        .map(|f| f.fixture_id.as_str())
        .collect();
    assert_eq!(ids, ["in-review"]);
    assert!(
        !env.calibration.join("eval-second-eval").exists(),
        "an unselected fixture gets no cell"
    );
    let skipped = plan_with(None, Some(&review)).unwrap();
    let ids: Vec<&str> = skipped
        .fixtures
        .iter()
        .map(|f| f.fixture_id.as_str())
        .collect();
    assert_eq!(ids, ["in-second"]);
}

#[test]
fn selection_does_not_hide_problems_in_unselected_fixtures() {
    let env = Env::new();
    env.write("fine", fixture("review-loop", "finds-defect", 1, "x"));
    env.write("broken", fixture("second-eval", "missing", 1, "x"));
    let evals = standard_evals();
    let only = strings(&["review-loop"]);
    let mut inputs = env.inputs(&evals);
    inputs.only = Some(&only);

    let error = plan_calibration(&inputs).unwrap_err().to_string();

    assert!(
        error.contains("1 calibration fixture problem(s)"),
        "{error}"
    );
    assert!(
        error.contains("  - broken.json: eval 'second-eval' has no assertion 'missing'"),
        "{error}"
    );
}

#[test]
fn plan_never_writes_outside_the_calibration_dir() {
    let env = Env::new();
    let iteration = env.temp.path().join("iteration-1");
    let cell = layout::cell_dir(&iteration, "a", "with_skill");
    fs::create_dir_all(&cell).unwrap();
    fs::write(cell.join("run.json"), "{\"eval_id\": \"a\"}\n").unwrap();
    fs::write(cell.join("grading.json"), "{\"graded\": true}\n").unwrap();
    fs::write(iteration.join("benchmark.json"), "{\"benchmark\": 1}\n").unwrap();
    fs::write(iteration.join("judge-tasks.json"), "{\"tasks\": []}\n").unwrap();
    env.write(FIXTURE_ID, fixture("review-loop", "finds-defect", 1, "x"));
    let before = snapshot(env.temp.path());

    let evals = standard_evals();
    let plan = env.plan(&evals);
    report_calibration(&plan, meta()).unwrap();

    let after = snapshot(env.temp.path());
    for (path, content) in &before {
        assert_eq!(after.get(path), Some(content), "{} changed", path.display());
    }
    let created: Vec<&PathBuf> = after
        .keys()
        .filter(|path| !before.contains_key(*path))
        .collect();
    assert!(
        !created.is_empty(),
        "nothing was written, so this proves nothing"
    );
    for path in created {
        assert!(
            path.starts_with(&env.calibration),
            "{} is outside the calibration directory",
            path.display()
        );
    }
}

#[test]
fn plan_warns_when_a_fixture_targets_a_multi_turn_eval() {
    let env = Env::new();
    let mut multi = eval_json("multi", vec![rubric("r", &[1, 0])]);
    multi["turns"] = json!([{"prompt": "go on", "deliver_when": "always"}]);
    let mut responded = eval_json("responded", vec![rubric("r", &[1, 0])]);
    responded["responder"] = json!({"type": "llm"});
    let mut planned_eval = eval_json("planned", vec![rubric("r", &[1, 0])]);
    planned_eval["plan_mode"] = json!(true);
    let mut interactive = eval_json("interactive", vec![rubric("r", &[1, 0])]);
    interactive["interaction"] = json!({});
    let evals = evals_with(vec![
        multi,
        responded,
        planned_eval,
        interactive,
        eval_json("plain", vec![rubric("r", &[1, 0])]),
        eval_json("multi-without-fixtures", vec![rubric("r", &[1, 0])]),
    ]);
    env.write("m1", fixture("multi", "r", 1, "x"));
    env.write("m2", fixture("multi", "r", 0, "x"));
    env.write("r1", fixture("responded", "r", 1, "x"));
    env.write("p1", fixture("planned", "r", 1, "x"));
    env.write("i1", fixture("interactive", "r", 1, "x"));
    env.write("s1", fixture("plain", "r", 1, "x"));

    let plan = env.plan(&evals);

    let note = |id: &str| {
        format!(
            "eval '{id}' is multi-turn, plan-mode or interactive: its fixtures are judged as one-round runs, without its turns, responder, plan or interaction"
        )
    };
    assert_eq!(
        plan.warnings,
        ["multi", "responded", "planned", "interactive"].map(note)
    );
    let quiet = {
        let env = Env::new();
        env.write("s1", fixture("plain", "r", 1, "x"));
        env.plan(&evals)
    };
    assert!(quiet.warnings.is_empty(), "{:?}", quiet.warnings);
}
