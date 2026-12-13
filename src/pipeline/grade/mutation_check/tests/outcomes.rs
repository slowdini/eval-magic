//! What one check establishes in one task environment, and what it leaves behind.

use super::*;
use std::os::unix::fs::PermissionsExt;

fn verdict(world: &World, check: &AssertionMutationCheck) -> MutationVerdict {
    execute_mutation_check(
        check,
        &world.evals_dir,
        &world.eval_root,
        &world.outputs(),
        None,
    )
    .unwrap()
}

fn error(world: &World, check: &AssertionMutationCheck) -> String {
    execute_mutation_check(
        check,
        &world.evals_dir,
        &world.eval_root,
        &world.outputs(),
        None,
    )
    .unwrap_err()
    .to_string()
}

fn lib_text(world: &World) -> String {
    fs::read_to_string(world.lib()).unwrap()
}

/// A command that records that it ran.
fn marker_command() -> String {
    fixture(&["--text", "x", "--append", "marker.txt"])
}

#[test]
fn a_mutant_that_fails_the_suite_is_killed_and_passes() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());

    let verdict = verdict(&world, &mutant_check(&suite("good")));

    assert!(verdict.passed);
    assert_eq!(verdict.unverifiable, None);
    assert_eq!(
        verdict.evidence,
        "mutant killed: the command exited 1 with the mutant applied"
    );
    assert_eq!(verdict.mutant.unwrap().exit_code, Some(1));
    assert!(verdict.reference.is_none());
    assert_eq!(lib_text(&world), "good");
}

#[test]
fn a_mutant_the_suite_does_not_notice_survives_and_fails() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());

    let verdict = verdict(&world, &mutant_check(&fixture(&["--exit", "0"])));

    assert!(!verdict.passed);
    assert_eq!(verdict.unverifiable, None);
    assert_eq!(
        verdict.evidence,
        "mutant survived: the command exited 0 with the mutant applied"
    );
    assert_eq!(lib_text(&world), "good");
}

#[test]
fn a_mutation_check_sees_the_diff_scope_path() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let scope = root.path().join("diff-scope.json");
    fs::write(&scope, "{}").unwrap();
    let mut check = mutant_check(&fixture(&["--require-file", "$EVAL_MAGIC_DIFF_SCOPE"]));
    check.reference = Some(replace(&[("src/lib.txt", "reference/good.txt")]));

    let verdict = execute_mutation_check(
        &check,
        &world.evals_dir,
        &world.eval_root,
        &world.outputs(),
        Some(scope.as_path()),
    )
    .unwrap();

    // The command exits 0 with the record visible, so the mutant survives.
    assert_eq!(verdict.reference.unwrap().exit_code, Some(0));
    assert_eq!(verdict.mutant.unwrap().exit_code, Some(0));
}

#[test]
fn a_reference_the_suite_accepts_lets_the_mutant_run() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let mut check = mutant_check(&suite("good"));
    check.reference = Some(replace(&[("src/lib.txt", "reference/good.txt")]));

    let verdict = verdict(&world, &check);

    assert!(verdict.passed);
    assert_eq!(verdict.reference.unwrap().exit_code, Some(0));
    assert_eq!(verdict.mutant.unwrap().exit_code, Some(1));
    assert_eq!(lib_text(&world), "good");
}

#[test]
fn a_reference_the_suite_rejects_is_inconclusive_and_the_mutant_never_runs() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let mut check = mutant_check(&suite("good"));
    check.reference = Some(replace(&[("src/lib.txt", "mutants/bad.txt")]));

    let verdict = verdict(&world, &check);

    assert!(!verdict.passed);
    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::Inconclusive));
    assert_eq!(
        verdict.evidence,
        "inconclusive: the command exited 1 on the reference implementation, so its failure on \
         the mutant proves nothing"
    );
    assert_eq!(verdict.reference.unwrap().exit_code, Some(1));
    assert!(verdict.mutant.is_none());
    assert_eq!(lib_text(&world), "good");
}

#[test]
fn a_destination_missing_from_the_environment_is_could_not_run() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    fs::remove_dir_all(world.eval_root.join("src")).unwrap();

    let verdict = verdict(&world, &mutant_check(&marker_command()));

    assert!(!verdict.passed);
    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert_eq!(
        verdict.evidence,
        "mutant does not apply: src/lib.txt does not exist in the task environment"
    );
    assert!(
        !world.eval_root.join("marker.txt").exists(),
        "the command ran"
    );
    assert!(!world.eval_root.join("src").exists(), "src/ was recreated");
}

#[test]
fn a_reference_that_does_not_apply_stops_before_the_mutant() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let mut check = mutant_check(&marker_command());
    check.reference = Some(replace(&[("src/gone.txt", "reference/good.txt")]));

    let verdict = verdict(&world, &check);

    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert!(verdict.evidence.starts_with("reference does not apply: "));
    assert!(verdict.reference.is_none() && verdict.mutant.is_none());
    assert!(!world.eval_root.join("marker.txt").exists());
}

#[test]
fn a_symlink_destination_is_not_written_through() {
    let root = tempfile::TempDir::new().unwrap();
    if crate::core::fs::skip_without_symlinks(
        root.path(),
        "a_symlink_destination_is_not_written_through",
    ) {
        return;
    }
    let world = world(root.path());
    let outside = root.path().join("outside.txt");
    fs::write(&outside, "good").unwrap();
    fs::remove_file(world.lib()).unwrap();
    std::os::unix::fs::symlink(&outside, world.lib()).unwrap();

    let verdict = verdict(&world, &mutant_check(&suite("good")));

    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert_eq!(
        verdict.evidence,
        "mutant does not apply: src/lib.txt is not a regular file"
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), "good");
}

#[test]
fn a_destination_under_a_symlinked_directory_is_refused() {
    let root = tempfile::TempDir::new().unwrap();
    if crate::core::fs::skip_without_symlinks(
        root.path(),
        "a_destination_under_a_symlinked_directory_is_refused",
    ) {
        return;
    }
    let world = world(root.path());
    let outside = root.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("lib.txt"), "good").unwrap();
    fs::remove_dir_all(world.eval_root.join("src")).unwrap();
    std::os::unix::fs::symlink(&outside, world.eval_root.join("src")).unwrap();

    let verdict = verdict(&world, &mutant_check(&suite("good")));

    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert_eq!(
        verdict.evidence,
        "mutant does not apply: src/lib.txt resolves outside the task environment"
    );
    assert_eq!(fs::read_to_string(outside.join("lib.txt")).unwrap(), "good");
}

#[test]
fn a_command_that_outruns_its_timeout_is_timed_out() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let mut check = mutant_check(&fixture(&["--sleep-ms", "5000"]));
    check.timeout_seconds = Some(1);

    let verdict = verdict(&world, &check);

    assert!(!verdict.passed);
    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::TimedOut));
    assert_eq!(
        verdict.evidence,
        "command timed out after 1s with the mutant applied"
    );
    assert_eq!(verdict.mutant.unwrap().exit_code, None);
    assert_eq!(lib_text(&world), "good");
}

#[test]
fn a_missing_program_is_could_not_run() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());

    let verdict = verdict(&world, &mutant_check("/nonexistent/program"));

    assert!(!verdict.passed);
    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert_eq!(
        verdict.evidence,
        "command not found or not executable (exit 127) with the mutant applied"
    );
}

#[test]
fn a_command_ended_by_a_signal_is_inconclusive_not_a_kill() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());

    let verdict = verdict(&world, &mutant_check("kill -TERM $$"));

    assert!(!verdict.passed);
    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::Inconclusive));
    assert_eq!(
        verdict.evidence,
        "inconclusive: command terminated by signal 15 with the mutant applied, so its result \
         proves nothing"
    );
}

#[test]
fn the_command_runs_in_the_environment_root_with_the_outputs_variable() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let outputs = format!("EVAL_MAGIC_OUTPUTS_DIR={}", world.outputs().display());
    let command = fixture(&["--require-file", "src/lib.txt", "--require-env", &outputs]);

    let verdict = verdict(&world, &mutant_check(&command));

    // A failed requirement exits 1, which would read as a kill.
    assert!(!verdict.passed);
    assert_eq!(verdict.unverifiable, None);
    assert_eq!(
        verdict.evidence,
        "mutant survived: the command exited 0 with the mutant applied"
    );
}

#[test]
fn stage_output_is_cut_to_two_kib() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());

    let verdict = verdict(
        &world,
        &mutant_check(&fixture(&["--pad", "5000", "--exit", "1"])),
    );

    assert_eq!(verdict.mutant.unwrap().stdout.len(), 2048);
}

#[test]
fn restoration_keeps_bytes_and_permissions() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    fs::set_permissions(world.lib(), fs::Permissions::from_mode(0o755)).unwrap();

    let verdict = verdict(&world, &mutant_check(&suite("good")));

    assert!(verdict.passed);
    assert_eq!(lib_text(&world), "good");
    assert_eq!(
        fs::metadata(world.lib()).unwrap().permissions().mode() & 0o777,
        0o755
    );
}

#[test]
fn a_multi_file_replace_with_one_missing_destination_changes_nothing() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let mut check = mutant_check(&marker_command());
    check.mutant = replace(&[
        ("src/lib.txt", "mutants/bad.txt"),
        ("src/other.txt", "mutants/bad.txt"),
    ]);

    let verdict = verdict(&world, &check);

    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert_eq!(lib_text(&world), "good");
    assert!(!world.eval_root.join("marker.txt").exists());
}

#[test]
fn a_missing_source_is_a_hard_error_and_changes_nothing() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let mut check = mutant_check(&marker_command());
    check.mutant = replace(&[("src/lib.txt", "mutants/nope.txt")]);

    let error = error(&world, &check);

    assert!(
        error.contains("mutation_check source not found during grading"),
        "{error}"
    );
    assert_eq!(lib_text(&world), "good");
}

#[test]
fn an_invalid_destination_or_source_is_a_hard_error() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    for (destination, source) in [
        ("../x", "mutants/bad.txt"),
        (".GIT/config", "mutants/bad.txt"),
        ("src/lib.txt", "../x"),
        ("src/lib.txt", "/abs"),
    ] {
        let mut check = mutant_check(&marker_command());
        check.mutant = replace(&[(destination, source)]);

        let error = error(&world, &check);

        assert!(
            error.contains("mutation_check"),
            "{destination} <- {source}: {error}"
        );
        assert_eq!(lib_text(&world), "good");
    }
}

#[test]
fn a_source_that_is_a_directory_is_a_hard_error() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let mut check = mutant_check(&marker_command());
    check.mutant = replace(&[("src/lib.txt", "mutants")]);

    let error = error(&world, &check);

    assert!(
        error.contains("mutation_check source is not a file"),
        "{error}"
    );
}
