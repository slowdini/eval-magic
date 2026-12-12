//! Command-check cache eligibility across definition, run, and completion changes.

use super::*;

/// #295: a `command_check` written after the run names a held-out setup file
/// that exists only in the live skill tree, so setup files have to follow the
/// assertions that reference them rather than the copy the run froze.
#[test]
fn setup_files_for_an_assertion_added_after_the_run_come_from_the_live_tree() {
    use crate::pipeline::grade::instrument::resolve_grading_instrument;

    let root = tempfile::TempDir::new().unwrap();
    let frozen_dir = root.path().join("frozen");
    let live_dir = root.path().join("live");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(&eval_root).unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);

    let base = json!({
        "skill_name": "demo",
        "codebase": { "path": "." },
        "evals": [{ "id": "e1", "prompt": "p", "expected_output": "o" }],
    });
    fs::create_dir_all(frozen_dir.join("evals")).unwrap();
    fs::write(
        frozen_dir.join("evals/evals.json"),
        serde_json::to_vec(&base).unwrap(),
    )
    .unwrap();

    // The assertion and its held-out file exist only in the live tree.
    let mut authored = base.clone();
    authored["evals"][0]["assertions"] = json!([{
        "id": "check",
        "type": "command_check",
        "setup_files": ["holdout/secret.txt"],
        "command": append_command(),
    }]);
    fs::create_dir_all(live_dir.join("evals/holdout")).unwrap();
    fs::write(
        live_dir.join("evals/evals.json"),
        serde_json::to_vec(&authored).unwrap(),
    )
    .unwrap();
    fs::write(live_dir.join("evals/holdout/secret.txt"), "held out").unwrap();

    let instrument =
        resolve_grading_instrument(&frozen_dir.join("evals"), &live_dir.join("evals")).unwrap();
    let summary = grade_command_checks(&iteration_dir, &instrument, false).unwrap();

    assert_eq!(summary.executed, 1);
    assert!(
        !eval_root.join("holdout/secret.txt").exists(),
        "injected files are removed once the check finishes"
    );
}

/// A cached result is reusable only for the authored check that produced it.
#[test]
fn a_changed_command_check_is_executed_instead_of_reusing_the_old_result() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);

    let first = grade_frozen(&iteration_dir, evals(&exit_command(0)), &skill_dir, false);
    assert_eq!(first.executed, 1);
    assert!(first.warnings.is_empty());

    // Same assertion id, different command.
    let edited = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);

    assert_eq!(edited.executed, 1);
    assert_eq!(edited.reused, 0);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "x"
    );

    let unchanged = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!(unchanged.reused, 1);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "x"
    );
}

#[test]
fn a_result_for_another_run_record_is_executed_once_then_reused() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    let run_record = layout::cell_dir(&iteration_dir, "e1", "with_skill").join("run.json");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);

    let first = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!(first.executed, 1);
    let first_result = fs::read_to_string(
        layout::cell_dir(&iteration_dir, "e1", "with_skill").join("command-checks/check.json"),
    )
    .unwrap();
    let first_digest =
        serde_json::from_str::<serde_json::Value>(&first_result).unwrap()["run_record_digest"]
            .as_str()
            .unwrap()
            .to_string();

    fs::write(&run_record, r#"{"run":"replacement"}"#).unwrap();
    let replacement = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!(replacement.executed, 1);
    assert_eq!(replacement.reused, 0);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "xx"
    );
    let replacement_result = fs::read_to_string(
        layout::cell_dir(&iteration_dir, "e1", "with_skill").join("command-checks/check.json"),
    )
    .unwrap();
    let replacement_digest = serde_json::from_str::<serde_json::Value>(&replacement_result)
        .unwrap()["run_record_digest"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(replacement_digest, first_digest);

    let reused = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!(reused.executed, 0);
    assert_eq!(reused.reused, 1);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "xx"
    );
}

#[test]
fn a_legacy_result_without_run_identity_is_executed_once_then_reused() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);

    let legacy = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!(legacy.executed, 1);
    let result_path =
        layout::cell_dir(&iteration_dir, "e1", "with_skill").join("command-checks/check.json");
    let mut legacy_value: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&result_path).unwrap()).unwrap();
    legacy_value
        .as_object_mut()
        .unwrap()
        .remove("run_record_digest");
    fs::write(&result_path, serde_json::to_vec(&legacy_value).unwrap()).unwrap();

    let refreshed = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!(refreshed.executed, 1);
    assert_eq!(refreshed.reused, 0);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "xx"
    );

    let reused = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!(reused.executed, 0);
    assert_eq!(reused.reused, 1);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "xx"
    );
}

#[test]
fn an_incomplete_task_with_a_cached_result_is_never_touched_and_warns() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    let run_record = layout::cell_dir(&iteration_dir, "e1", "with_skill").join("run.json");
    let result_path =
        layout::cell_dir(&iteration_dir, "e1", "with_skill").join("command-checks/check.json");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);
    fs::remove_file(run_record).unwrap();
    fs::create_dir_all(result_path.parent().unwrap()).unwrap();
    let legacy = json!({
        "id": "check",
        "passed": true,
        "evidence": "old result",
        "expected_exit_code": 0,
        "actual_exit_code": 0,
        "stdout": "",
        "stderr": ""
    })
    .to_string();
    fs::write(&result_path, &legacy).unwrap();

    for overwrite in [false, true] {
        let summary = grade_frozen(
            &iteration_dir,
            evals(&append_command()),
            &skill_dir,
            overwrite,
        );
        assert_eq!(summary.skipped_incomplete, 1);
        assert_eq!(summary.executed, 0);
        assert_eq!(summary.reused, 0);
        let warning = summary.warnings.join("\n");
        assert!(warning.contains("e1/with_skill"), "{warning}");
        assert!(warning.contains("may already be contaminated"), "{warning}");
        assert!(warning.contains("must not be resumed"), "{warning}");
        assert!(warning.contains("fresh iteration"), "{warning}");
        assert_eq!(fs::read_to_string(&result_path).unwrap(), legacy);
        assert!(!eval_root.join("holdout/secret.txt").exists());
        assert!(!eval_root.join("command-runs.txt").exists());
    }
}

/// #361: editing a held-out file must re-run the check that injects it.
#[test]
fn an_edited_setup_file_is_executed_instead_of_reusing_the_old_result() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);

    let first = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!(first.executed, 1);
    let unchanged = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!((unchanged.executed, unchanged.reused), (0, 1));

    fs::write(skill_dir.join("evals/holdout/secret.txt"), "edited").unwrap();
    let edited = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!((edited.executed, edited.reused), (1, 0));
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "xx"
    );
}

#[test]
fn an_edited_file_inside_a_setup_directory_is_executed_again() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout/nested")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/nested/leaf.txt"), "one").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);
    let config = || -> EvalsConfig {
        serde_json::from_value(json!({
            "skill_name": "demo",
            "evals": [{ "id": "e1", "prompt": "p", "expected_output": "o", "assertions": [{
                "id": "check", "type": "command_check", "setup_files": ["holdout"],
                "command": fixture(&["--require-file", "holdout/nested/leaf.txt"])
            }]}]
        }))
        .unwrap()
    };

    let first = grade_frozen(&iteration_dir, config(), &skill_dir, false);
    assert_eq!(first.executed, 1);
    let second = grade_frozen(&iteration_dir, config(), &skill_dir, false);
    assert_eq!(second.reused, 1);
    fs::write(skill_dir.join("evals/holdout/nested/leaf.txt"), "two").unwrap();
    let edited = grade_frozen(&iteration_dir, config(), &skill_dir, false);
    assert_eq!((edited.executed, edited.reused), (1, 0));
}

#[test]
fn a_result_without_a_setup_digest_is_executed_once_then_reused() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);

    grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    let result_path =
        layout::cell_dir(&iteration_dir, "e1", "with_skill").join("command-checks/check.json");
    let mut value: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&result_path).unwrap()).unwrap();
    assert!(value.get("setup_digest").is_some(), "the result records it");
    value.as_object_mut().unwrap().remove("setup_digest");
    fs::write(&result_path, serde_json::to_vec(&value).unwrap()).unwrap();

    let refreshed = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!((refreshed.executed, refreshed.reused), (1, 0));
    let reused = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!((reused.executed, reused.reused), (0, 1));
}

/// A weight is applied when results are folded into `grading.json`; it does not
/// change what the command does, so editing only it must not run the command again.
#[test]
fn editing_only_the_weight_reuses_the_cached_result() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);

    let first = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!(first.executed, 1);

    let weighted = grade_frozen(
        &iteration_dir,
        evals_with(&append_command(), json!({ "weight": 0.1 })),
        &skill_dir,
        false,
    );

    assert_eq!(weighted.executed, 0);
    assert_eq!(weighted.reused, 1);
    assert_eq!(
        fs::read_to_string(eval_root.join("command-runs.txt")).unwrap(),
        "x",
        "the command must not have run a second time"
    );
}

/// The timeout bounds what the command may do, so a result produced under one limit is not
/// evidence for another.
#[test]
fn editing_timeout_seconds_executes_again() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);

    let first = grade_frozen(&iteration_dir, evals(&append_command()), &skill_dir, false);
    assert_eq!(first.executed, 1);

    let timed = || evals_with(&append_command(), json!({ "timeout_seconds": 60 }));
    let edited = grade_frozen(&iteration_dir, timed(), &skill_dir, false);
    assert_eq!((edited.executed, edited.reused), (1, 0));

    let unchanged = grade_frozen(&iteration_dir, timed(), &skill_dir, false);
    assert_eq!((unchanged.executed, unchanged.reused), (0, 1));
}

/// Declaring an exit code as "could not run" changes how a result is read, so it is part of what
/// makes a cached result current.
#[test]
fn editing_unverifiable_exit_code_executes_again() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);

    let first = grade_frozen(&iteration_dir, evals(&exit_command(125)), &skill_dir, false);
    assert_eq!(
        (first.executed, first.failed, first.unverifiable),
        (1, 1, 0)
    );

    let declared = evals_with(&exit_command(125), json!({ "unverifiable_exit_code": 125 }));
    let edited = grade_frozen(&iteration_dir, declared, &skill_dir, false);
    assert_eq!(
        (
            edited.executed,
            edited.reused,
            edited.failed,
            edited.unverifiable
        ),
        (1, 0, 0, 1)
    );
}
