//! Persistence, overwrite, isolation, and declaration-order behavior.

use super::*;

#[test]
fn persisted_results_are_reused_and_overwrite_reruns_in_declaration_order() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);
    assert!(!eval_root.join("holdout/secret.txt").exists());

    let first = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!(first.executed, 1);
    assert_eq!(first.reused, 0);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "x"
    );
    assert!(
        !eval_root.join("holdout").exists(),
        "the injected file and the directory injection created are removed"
    );
    let result_path =
        layout::cell_dir(&iteration_dir, "e1", "with_skill").join("command-checks/check.json");
    assert!(result_path.exists());
    assert!(
        serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&result_path).unwrap())
            .unwrap()
            .get("run_record_digest")
            .is_some(),
        "a persisted command check identifies the run record it graded"
    );

    let reused = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!(reused.executed, 0);
    assert_eq!(reused.reused, 1);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "x"
    );

    let overwritten = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, true);
    assert_eq!(overwritten.executed, 1);
    assert_eq!(overwritten.reused, 0);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "xx"
    );
}

#[test]
fn persisted_matrix_results_are_schema_gated_and_reused() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);

    let mut config = evals(&append_command());
    let crate::core::Assertion::CommandCheck(check) = config.evals[0]
        .assertions
        .as_mut()
        .unwrap()
        .first_mut()
        .unwrap()
    else {
        panic!("expected command_check");
    };
    check.matrix = Some(std::collections::BTreeMap::from([(
        "TZ".into(),
        vec!["UTC".into(), "Europe/Berlin".into()],
    )]));

    let first = grade_frozen(&iteration_dir, config.clone(), &skill_dir, false);
    assert_eq!(first.executed, 1);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "xx"
    );
    let result_path =
        layout::cell_dir(&iteration_dir, "e1", "with_skill").join("command-checks/check.json");
    let result: CommandCheckResult =
        serde_json::from_str(&fs::read_to_string(&result_path).unwrap()).unwrap();
    assert_eq!(result.cells.as_ref().unwrap().len(), 2);

    let reused = grade_frozen(&iteration_dir, config.clone(), &skill_dir, false);
    assert_eq!(reused.executed, 0);
    assert_eq!(reused.reused, 1);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "xx"
    );

    let overwritten = grade_frozen(&iteration_dir, config.clone(), &skill_dir, true);
    assert_eq!(overwritten.executed, 1);
    assert_eq!(overwritten.reused, 0);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "xxxx"
    );
}

#[test]
fn shared_eval_root_is_rejected_with_fresh_iteration_guidance() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, true);

    let error = grade_command_checks(
        &iteration_dir,
        &GradingInstrument::frozen(evals(&exit_command(0)), &skill_dir.join("evals")),
        false,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("shares eval_root"), "{error}");
    assert!(error.contains("fresh iteration"), "{error}");
}

#[test]
fn multiple_checks_execute_in_declaration_order_against_one_env() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);
    let evals: EvalsConfig = serde_json::from_value(json!({
        "skill_name": "demo",
        "evals": [{
            "id": "e1",
            "prompt": "p",
            "expected_output": "o",
            "assertions": [
                {
                    "id": "first",
                    "type": "command_check",
                    "command": fixture(&["--text", "ready", "--write", "state.txt"])
                },
                {
                    "id": "second",
                    "type": "command_check",
                    "command": fixture(&["--require-file-text", "state.txt", "ready"])
                }
            ]
        }]
    }))
    .unwrap();

    let summary = grade_frozen(&iteration_dir, evals, &skill_dir, false);
    assert_eq!(summary.executed, 2);
    for id in ["first", "second"] {
        let result: CommandCheckResult = serde_json::from_str(
            &fs::read_to_string(
                layout::cell_dir(&iteration_dir, "e1", "with_skill")
                    .join(format!("command-checks/{id}.json")),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(result.passed, "{id}: {}", result.evidence);
    }
}

#[test]
fn result_files_for_removed_assertion_ids_are_deleted_when_the_cell_is_graded() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);
    let command_checks =
        layout::cell_dir(&iteration_dir, "e1", "with_skill").join("command-checks");
    fs::create_dir_all(&command_checks).unwrap();
    fs::write(command_checks.join("renamed-away.json"), "{}").unwrap();
    fs::write(command_checks.join("notes.txt"), "keep").unwrap();

    grade_frozen(&iteration_dir, evals(&exit_command(0)), &skill_dir, false);

    assert!(
        !command_checks.join("renamed-away.json").exists(),
        "a result for an id no command_check names any more must be removed"
    );
    assert!(command_checks.join("check.json").exists());
    assert_eq!(
        fs::read_to_string(command_checks.join("notes.txt")).unwrap(),
        "keep",
        "only *.json result files are removed"
    );
}

/// A plan-only run leaves `plan.md` in the cell's outputs directory. A check
/// reads it through `EVAL_MAGIC_OUTPUTS_DIR`, with no knowledge of the layout.
#[test]
fn a_check_reads_the_captured_plan_through_the_outputs_dir_variable() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    let outputs_dir = eval_root.join(".eval-magic-outputs/eval-e1/with_skill");
    fs::create_dir_all(skill_dir.join("evals")).unwrap();
    fs::create_dir_all(&outputs_dir).unwrap();
    fs::write(outputs_dir.join("plan.md"), "the plan").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);
    let evals: EvalsConfig = serde_json::from_value(json!({
        "skill_name": "demo",
        "evals": [{
            "id": "e1",
            "prompt": "p",
            "expected_output": "o",
            "assertions": [{
                "id": "plan-text",
                "type": "command_check",
                "command": fixture(&[
                    "--require-file-text",
                    "$EVAL_MAGIC_OUTPUTS_DIR/plan.md",
                    "the plan"
                ])
            }]
        }]
    }))
    .unwrap();

    let summary = grade_frozen(&iteration_dir, evals, &skill_dir, false);

    assert_eq!(summary.executed, 1);
    assert_eq!(summary.failed, 0, "the check could not read plan.md");
}

/// `grade` measures `diff-scope.json` into the run directory before it runs checks; every
/// command sees the file's absolute path as `EVAL_MAGIC_DIFF_SCOPE`.
#[test]
fn a_graded_check_gets_the_run_directorys_diff_scope_record() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);
    let scope = layout::cell_dir(&iteration_dir, "e1", "with_skill").join("diff-scope.json");
    fs::write(&scope, "{}").unwrap();
    let evals: EvalsConfig = serde_json::from_value(json!({
        "skill_name": "demo",
        "evals": [{
            "id": "e1",
            "prompt": "p",
            "expected_output": "o",
            "assertions": [{
                "id": "scope",
                "type": "command_check",
                "command": fixture(&[
                    "--require-env",
                    &format!("EVAL_MAGIC_DIFF_SCOPE={}", scope.display()),
                ])
            }]
        }]
    }))
    .unwrap();

    let summary = grade_frozen(&iteration_dir, evals, &skill_dir, false);

    assert_eq!(summary.executed, 1);
    assert_eq!(summary.failed, 0, "the check did not see the record's path");
}

/// A task env with a skill tree holding `holdout/secret.txt`, ready to grade.
fn setup_env(root: &Path) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let skill_dir = root.join("skill");
    let iteration_dir = root.join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);
    (skill_dir, iteration_dir, eval_root)
}

/// #361: a later `npm test` or linter must not see an earlier check's files.
#[test]
fn a_failing_check_still_removes_its_injected_files() {
    let root = tempfile::TempDir::new().unwrap();
    let (skill_dir, iteration_dir, eval_root) = setup_env(root.path());

    let summary = grade_frozen(&iteration_dir, evals(&exit_command(1)), &skill_dir, false);

    assert_eq!(summary.failed, 1);
    assert!(!eval_root.join("holdout").exists());
}

#[test]
fn an_overwritten_file_gets_its_previous_bytes_back() {
    let root = tempfile::TempDir::new().unwrap();
    let (skill_dir, iteration_dir, eval_root) = setup_env(root.path());
    fs::create_dir_all(eval_root.join("holdout")).unwrap();
    fs::write(eval_root.join("holdout/secret.txt"), "agent's own file").unwrap();

    let summary = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);

    assert_eq!(summary.executed, 1);
    assert_eq!(
        fs::read_to_string(eval_root.join("holdout/secret.txt")).unwrap(),
        "agent's own file"
    );
}

#[test]
fn files_the_command_creates_survive_cleanup_and_keep_their_directory() {
    let root = tempfile::TempDir::new().unwrap();
    let (skill_dir, iteration_dir, eval_root) = setup_env(root.path());
    let command = fixture(&["--text", "made", "--write", "holdout/made.txt"]);

    grade_frozen(&iteration_dir, evals(&command), &skill_dir, false);

    assert!(!eval_root.join("holdout/secret.txt").exists());
    assert_eq!(
        fs::read_to_string(eval_root.join("holdout/made.txt")).unwrap(),
        "made"
    );
}

#[test]
fn a_directory_entry_is_removed_with_every_file_and_subdirectory_it_created() {
    let root = tempfile::TempDir::new().unwrap();
    let (skill_dir, iteration_dir, eval_root) = setup_env(root.path());
    fs::create_dir_all(skill_dir.join("evals/holdout/nested")).unwrap();
    fs::write(skill_dir.join("evals/holdout/nested/leaf.txt"), "leaf").unwrap();
    fs::create_dir_all(eval_root.join("holdout")).unwrap();
    fs::write(eval_root.join("holdout/kept.txt"), "kept").unwrap();
    let config: EvalsConfig = serde_json::from_value(json!({
        "skill_name": "demo",
        "evals": [{ "id": "e1", "prompt": "p", "expected_output": "o", "assertions": [{
            "id": "check", "type": "command_check", "setup_files": ["holdout"],
            "command": fixture(&["--require-file", "holdout/nested/leaf.txt"])
        }]}]
    }))
    .unwrap();

    let summary = grade_frozen(&iteration_dir, config, &skill_dir, false);

    assert_eq!(summary.failed, 0);
    assert!(!eval_root.join("holdout/nested").exists());
    assert!(!eval_root.join("holdout/secret.txt").exists());
    assert_eq!(
        fs::read_to_string(eval_root.join("holdout/kept.txt")).unwrap(),
        "kept",
        "a directory that already existed, and its other files, stay"
    );
}

/// Injection happens once per assertion, so every matrix cell sees the files
/// and cleanup waits for the last cell.
#[test]
fn matrix_cells_all_see_the_files_and_cleanup_follows_the_last_cell() {
    let root = tempfile::TempDir::new().unwrap();
    let (skill_dir, iteration_dir, eval_root) = setup_env(root.path());
    let config: EvalsConfig = serde_json::from_value(json!({
        "skill_name": "demo",
        "evals": [{ "id": "e1", "prompt": "p", "expected_output": "o", "assertions": [{
            "id": "check", "type": "command_check", "setup_files": ["holdout/secret.txt"],
            "matrix": { "MODE": ["a", "b"] },
            "command": append_command()
        }]}]
    }))
    .unwrap();

    let summary = grade_frozen(&iteration_dir, config, &skill_dir, false);

    assert_eq!((summary.executed, summary.failed), (1, 0));
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "xx"
    );
    assert!(!eval_root.join("holdout").exists());
}

/// Restoration is not conditional on the command having run.
#[test]
fn an_error_before_the_command_launches_still_restores_the_env() {
    let root = tempfile::TempDir::new().unwrap();
    let (skill_dir, iteration_dir, eval_root) = setup_env(root.path());
    let config: EvalsConfig = serde_json::from_value(json!({
        "skill_name": "demo",
        "evals": [{ "id": "e1", "prompt": "p", "expected_output": "o", "assertions": [{
            "id": "check", "type": "command_check", "setup_files": ["holdout/secret.txt"],
            "env": { "BAD=NAME": "x" }, "command": exit_command(0)
        }]}]
    }))
    .unwrap();

    let error = grade_command_checks(
        &iteration_dir,
        &GradingInstrument::frozen(config, &skill_dir.join("evals")),
        false,
    )
    .unwrap_err()
    .to_string();

    assert!(error.contains("environment variable name"), "{error}");
    assert!(!eval_root.join("holdout").exists());
}

/// A evals file that skipped `validate` must still not inject into `.git`.
#[test]
fn git_metadata_setup_file_is_rejected_at_grade_time_before_anything_is_written() {
    let root = tempfile::TempDir::new().unwrap();
    let (skill_dir, iteration_dir, eval_root) = setup_env(root.path());
    fs::create_dir_all(skill_dir.join("evals/.git")).unwrap();
    fs::write(skill_dir.join("evals/.git/config"), "[core]").unwrap();
    let config: EvalsConfig = serde_json::from_value(json!({
        "skill_name": "demo",
        "evals": [{ "id": "e1", "prompt": "p", "expected_output": "o", "assertions": [{
            "id": "check", "type": "command_check", "setup_files": [".git/config"],
            "command": exit_command(0)
        }]}]
    }))
    .unwrap();

    let error = grade_command_checks(
        &iteration_dir,
        &GradingInstrument::frozen(config, &skill_dir.join("evals")),
        false,
    )
    .unwrap_err()
    .to_string();

    assert!(error.contains(".git/config"), "{error}");
    assert!(!eval_root.join(".git").exists());
}

/// An eval that authors no `command_check` is not this grader's concern, so a suite without one
/// grades without a dispatch file.
#[test]
fn a_suite_without_command_checks_needs_no_dispatch_json() {
    let root = tempfile::TempDir::new().unwrap();
    let config: EvalsConfig = serde_json::from_value(json!({
        "skill_name": "demo",
        "evals": [{ "id": "e1", "prompt": "p", "expected_output": "o" }]
    }))
    .unwrap();

    let summary = grade_command_checks(
        root.path(),
        &GradingInstrument::frozen(config, root.path()),
        false,
    )
    .unwrap();

    assert_eq!(summary, CheckSummary::default());
}

#[test]
fn a_missing_dispatch_json_is_an_error_naming_the_file() {
    let root = tempfile::TempDir::new().unwrap();

    let error = grade_command_checks(
        root.path(),
        &GradingInstrument::frozen(evals(&exit_command(0)), root.path()),
        false,
    )
    .unwrap_err()
    .to_string();

    assert!(error.contains("could not read"), "{error}");
    assert!(error.contains("dispatch.json"), "{error}");
    assert!(error.contains("for command_check grading"), "{error}");
}

#[test]
fn a_task_without_an_eval_root_is_rejected_with_fresh_iteration_guidance() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let run_record = layout::cell_dir(&iteration_dir, "e1", "with_skill").join("run.json");
    fs::create_dir_all(run_record.parent().unwrap()).unwrap();
    fs::write(&run_record, "{}").unwrap();
    fs::write(
        iteration_dir.join("dispatch.json"),
        serde_json::to_vec(&json!({ "tasks": [{
            "eval_id": "e1",
            "condition": "with_skill",
            "outputs_dir": iteration_dir.join("outputs"),
            "run_record_path": run_record
        }] }))
        .unwrap(),
    )
    .unwrap();

    let error = grade_command_checks(
        &iteration_dir,
        &GradingInstrument::frozen(evals(&exit_command(0)), &skill_dir.join("evals")),
        false,
    )
    .unwrap_err()
    .to_string();

    assert!(error.contains("does not record an eval_root"), "{error}");
    assert!(
        error.contains("command checks require task-scoped environments"),
        "{error}"
    );
    assert!(error.contains("fresh iteration"), "{error}");
}

/// The id names the result file, so it is vetted before any path derived from it is read. With the
/// results directory present, `../escape` resolves to the stray `escape.json` beside it; a check
/// that read that file first would fail on its schema instead of on the path-safety rule.
#[test]
fn an_assertion_id_that_is_not_one_path_component_is_rejected() {
    let root = tempfile::TempDir::new().unwrap();
    let (skill_dir, iteration_dir, eval_root) = setup_env(root.path());
    let run_dir = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    let results_dir = run_dir.join("command-checks");
    fs::create_dir_all(&results_dir).unwrap();
    fs::write(run_dir.join("escape.json"), "{}").unwrap();
    let config = evals_with(&exit_command(0), json!({ "id": "../escape" }));

    let error = grade_command_checks(
        &iteration_dir,
        &GradingInstrument::frozen(config, &skill_dir.join("evals")),
        false,
    )
    .unwrap_err()
    .to_string();

    assert!(
        error.contains("command_check assertion id must be one path-safe component: ../escape"),
        "{error}"
    );
    assert_eq!(
        fs::read_dir(&results_dir).unwrap().count(),
        0,
        "nothing was executed or persisted"
    );
    assert_eq!(
        fs::read_to_string(run_dir.join("escape.json")).unwrap(),
        "{}"
    );
    assert!(!eval_root.join("holdout").exists(), "nothing was injected");
}
