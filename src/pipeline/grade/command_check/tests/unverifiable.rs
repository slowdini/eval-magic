//! Commands that established neither a pass nor a failure: a timeout, or a command that could
//! not be run.

use super::*;
use crate::core::CheckUnverifiable;
use crate::validation::validate_against_schema;
use std::os::unix::fs::PermissionsExt;

fn run(assertion: &AssertionCommandCheck) -> CommandCheckResult {
    let root = tempfile::TempDir::new().unwrap();
    execute_command_check(assertion, root.path(), root.path(), None).unwrap()
}

/// A `PROGRAM` matrix over the test binary and a path that does not exist.
fn program_matrix() -> BTreeMap<String, Vec<String>> {
    BTreeMap::from([(
        "PROGRAM".into(),
        vec![
            crate::core::runtime::test_binary_path()
                .display()
                .to_string(),
            "/nonexistent/program".into(),
        ],
    )])
}

#[test]
fn a_command_that_outruns_its_timeout_is_unverifiable_timed_out() {
    let mut assertion = check(&fixture(&["--sleep-ms", "5000"]));
    assertion.timeout_seconds = Some(1);

    let result = run(&assertion);

    assert!(!result.passed);
    assert_eq!(result.unverifiable, Some(CheckUnverifiable::TimedOut));
    assert_eq!(result.actual_exit_code, None);
    assert_eq!(result.evidence, "command timed out after 1s");
}

#[test]
fn a_timed_out_command_keeps_the_output_it_had_written() {
    let mut assertion = check(&format!(
        "{} ; {}",
        fixture(&["--text", "before", "--stderr", "warned"]),
        fixture(&["--sleep-ms", "5000"])
    ));
    assertion.timeout_seconds = Some(1);

    let result = run(&assertion);

    assert_eq!(result.unverifiable, Some(CheckUnverifiable::TimedOut));
    assert_eq!(result.stdout, "before");
    assert_eq!(result.stderr, "warned");
}

#[test]
fn a_missing_or_unexecutable_program_is_unverifiable_could_not_run() {
    let root = tempfile::TempDir::new().unwrap();

    let missing = root.path().join("missing");
    let result = run(&check(&format!("\"{}\"", missing.display())));
    assert!(!result.passed);
    assert_eq!(result.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert_eq!(result.actual_exit_code, Some(127));
    assert_eq!(
        result.evidence,
        "command not found or not executable (exit 127)"
    );

    let unexecutable = root.path().join("not-executable");
    fs::write(&unexecutable, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&unexecutable, fs::Permissions::from_mode(0o644)).unwrap();
    let result = run(&check(&format!("\"{}\"", unexecutable.display())));
    assert!(!result.passed);
    assert_eq!(result.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert_eq!(result.actual_exit_code, Some(126));
    assert_eq!(
        result.evidence,
        "command not found or not executable (exit 126)"
    );
}

#[test]
fn an_expected_exit_code_of_127_is_judged_normally() {
    let mut assertion = check(&exit_command(127));
    assertion.expect_exit_code = 127;

    let result = run(&assertion);

    assert!(result.passed, "{}", result.evidence);
    assert_eq!(result.unverifiable, None);
}

#[test]
fn the_declared_unverifiable_exit_code_is_could_not_run_and_other_codes_are_ordinary_failures() {
    let mut declared = check(&exit_command(125));
    declared.unverifiable_exit_code = Some(125);
    let result = run(&declared);
    assert!(!result.passed);
    assert_eq!(result.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert_eq!(result.actual_exit_code, Some(125));
    assert_eq!(
        result.evidence,
        "command exited 125, which this check declares as \"could not run\""
    );

    let mut other = check(&exit_command(3));
    other.unverifiable_exit_code = Some(125);
    let result = run(&other);
    assert!(!result.passed);
    assert_eq!(result.unverifiable, None);
    assert_eq!(result.actual_exit_code, Some(3));
    assert!(
        result.evidence.contains("expected exit code 0, got 3"),
        "{}",
        result.evidence
    );
}

#[test]
fn a_command_that_could_not_run_is_not_also_judged_on_its_stdout() {
    // Classification runs before `expect_stdout` is looked at, so a command that could not run
    // is not also reported as a stdout mismatch.
    let mut assertion = check(&exit_command(127));
    assertion.expect_stdout = Some("never printed".into());

    let result = run(&assertion);

    assert_eq!(result.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert_eq!(
        result.evidence,
        "command not found or not executable (exit 127)"
    );
}

#[test]
fn a_matrix_check_is_unverifiable_when_every_unsuccessful_cell_could_not_run() {
    let mut assertion = check("\"$PROGRAM\" __fixture");
    assertion.matrix = Some(program_matrix());

    let result = run(&assertion);

    assert!(!result.passed);
    assert_eq!(result.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert!(
        result.evidence.starts_with(
            "1/2 matrix cells passed; failed cells: PROGRAM=/nonexistent/program \
             (command not found or not executable (exit 127))"
        ),
        "{}",
        result.evidence
    );
    let cells = result.cells.as_ref().unwrap();
    assert_eq!(cells[0].unverifiable, None);
    assert_eq!(cells[1].unverifiable, Some(CheckUnverifiable::CouldNotRun));
}

#[test]
fn a_definitive_cell_failure_makes_a_matrix_check_an_ordinary_failure() {
    let mut assertion = check("\"$PROGRAM\" __fixture --exit \"$CODE\"");
    let mut matrix = program_matrix();
    matrix.insert("CODE".into(), vec!["0".into(), "3".into()]);
    assertion.matrix = Some(matrix);

    let result = run(&assertion);

    assert!(!result.passed);
    assert_eq!(
        result.unverifiable, None,
        "a cell that ran and failed outweighs a cell that could not run"
    );
    // Cell order is CODE, then PROGRAM: (0, exe) passes, (0, nonexistent) could not run,
    // (3, exe) failed, (3, nonexistent) could not run.
    let cells = result.cells.as_ref().unwrap();
    assert_eq!(
        cells
            .iter()
            .map(|cell| cell.unverifiable)
            .collect::<Vec<_>>(),
        vec![
            None,
            Some(CheckUnverifiable::CouldNotRun),
            None,
            Some(CheckUnverifiable::CouldNotRun),
        ]
    );
    assert_eq!(
        cells.iter().map(|cell| cell.passed).collect::<Vec<_>>(),
        vec![true, false, false, false]
    );
}

#[test]
fn unverifiable_results_are_counted_separately_and_cached() {
    let root = tempfile::TempDir::new().unwrap();
    let skill_dir = root.path().join("skill");
    let iteration_dir = root.path().join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(skill_dir.join("evals/holdout")).unwrap();
    fs::create_dir_all(&eval_root).unwrap();
    fs::write(skill_dir.join("evals/holdout/secret.txt"), "held out").unwrap();
    write_dispatch(&iteration_dir, &eval_root, false);
    let config = || evals_with(&exit_command(125), json!({ "unverifiable_exit_code": 125 }));

    let first = grade_frozen(&iteration_dir, config(), &skill_dir, false);
    assert_eq!(first.executed, 1);
    assert_eq!(first.unverifiable, 1);
    assert_eq!(first.failed, 0);

    let result_path =
        layout::cell_dir(&iteration_dir, "e1", "with_skill").join("command-checks/check.json");
    let written: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&result_path).unwrap()).unwrap();
    validate_against_schema::<CommandCheckResult>(
        SchemaName::CommandCheck,
        &written,
        &result_path.to_string_lossy(),
    )
    .unwrap();
    assert_eq!(written["unverifiable"], json!("could_not_run"));
    assert_eq!(written["passed"], json!(false));

    let second = grade_frozen(&iteration_dir, config(), &skill_dir, false);
    assert_eq!((second.executed, second.reused), (0, 1));
    assert_eq!(
        second.unverifiable, 0,
        "a reused result is not re-tallied as executed"
    );
}
