//! Persistence, reuse, isolation and the summary, through `grade_mutation_checks`.

use super::*;

fn grade(world: &World, config: EvalsConfig, overwrite: bool) -> CheckSummary {
    grade_mutation_checks(
        &world.iteration_dir,
        &GradingInstrument::frozen(config, &world.skill_dir),
        overwrite,
    )
    .unwrap()
}

fn result_path(world: &World, id: &str) -> PathBuf {
    world.run_dir().join(format!("mutation-checks/{id}.json"))
}

/// Kills the mutant (exit 1) and records each run.
fn counting_command() -> String {
    fixture(&["--exit", "1", "--text", "x", "--append", "runs.txt"])
}

fn runs(world: &World) -> String {
    fs::read_to_string(world.eval_root.join("runs.txt")).unwrap_or_default()
}

#[test]
fn results_are_written_reused_and_overwrite_executes_again() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let config = || config_with(vec![check_json("catches", &counting_command())]);

    let first = grade(&world, config(), false);
    assert_eq!((first.executed, first.reused), (1, 0));
    let stored: Value =
        serde_json::from_str(&fs::read_to_string(result_path(&world, "catches")).unwrap()).unwrap();
    crate::validation::validate_against_schema::<Value>(
        SchemaName::MutationCheck,
        &stored,
        "catches.json",
    )
    .unwrap();

    let second = grade(&world, config(), false);
    assert_eq!((second.executed, second.reused), (0, 1));
    assert_eq!(runs(&world), "x");

    let third = grade(&world, config(), true);
    assert_eq!((third.executed, third.reused), (1, 0));
    assert_eq!(runs(&world), "xx");
}

#[test]
fn editing_the_mutant_source_executes_again() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let config = || config_with(vec![check_json("catches", &counting_command())]);
    grade(&world, config(), false);

    fs::write(world.skill_dir.join("evals/mutants/bad.txt"), "worse").unwrap();

    assert_eq!(grade(&world, config(), false).executed, 1);
}

#[test]
fn editing_the_definition_executes_again() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    grade(
        &world,
        config_with(vec![check_json("catches", &counting_command())]),
        false,
    );
    let mut edited = check_json("catches", &counting_command());
    edited["timeout_seconds"] = json!(60);

    assert_eq!(grade(&world, config_with(vec![edited]), false).executed, 1);
}

#[test]
fn editing_only_the_weight_reuses_the_result() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    grade(
        &world,
        config_with(vec![check_json("catches", &counting_command())]),
        false,
    );
    let mut weighted = check_json("catches", &counting_command());
    weighted["weight"] = json!(0.25);

    let summary = grade(&world, config_with(vec![weighted]), false);

    assert_eq!((summary.executed, summary.reused), (0, 1));
}

#[test]
fn a_result_for_another_run_record_executes_again() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let config = || config_with(vec![check_json("catches", &counting_command())]);
    grade(&world, config(), false);

    fs::write(world.run_dir().join("run.json"), "{\"run\":\"redone\"}").unwrap();

    assert_eq!(grade(&world, config(), false).executed, 1);
}

#[test]
fn a_task_without_run_json_is_skipped_untouched_and_warns_when_results_exist() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    fs::remove_file(world.run_dir().join("run.json")).unwrap();
    fs::create_dir_all(result_path(&world, "catches").parent().unwrap()).unwrap();
    fs::write(result_path(&world, "catches"), "{}").unwrap();

    let summary = grade(
        &world,
        config_with(vec![check_json("catches", &counting_command())]),
        false,
    );

    assert_eq!((summary.executed, summary.skipped_incomplete), (0, 1));
    let warning = summary.warnings.join("\n");
    assert!(
        warning.contains("mutation_check results already exist for e1/with_skill"),
        "{warning}"
    );
    assert!(warning.contains("must not be resumed"), "{warning}");
    assert_eq!(fs::read_to_string(world.lib()).unwrap(), "good");
    assert!(runs(&world).is_empty(), "the command ran");
}

#[test]
fn result_files_for_removed_assertion_ids_are_deleted() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    grade(
        &world,
        config_with(vec![check_json("old-id", &counting_command())]),
        false,
    );
    assert!(result_path(&world, "old-id").exists());

    grade(
        &world,
        config_with(vec![check_json("new-id", &counting_command())]),
        false,
    );

    assert!(!result_path(&world, "old-id").exists());
    assert!(result_path(&world, "new-id").exists());
}

#[test]
fn a_shared_eval_root_is_rejected_with_fresh_iteration_guidance() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    write_dispatch(&world, true);

    let error = grade_mutation_checks(
        &world.iteration_dir,
        &GradingInstrument::frozen(
            config_with(vec![check_json("catches", &counting_command())]),
            &world.skill_dir,
        ),
        false,
    )
    .unwrap_err()
    .to_string();

    assert!(error.contains("mutation_check task"), "{error}");
    assert!(error.contains("shares eval_root"), "{error}");
    assert!(
        error.contains("mutation checks require task-scoped environments"),
        "{error}"
    );
}

#[test]
fn the_summary_counts_survivors_as_failed_and_unverifiable_results_separately() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    let mut rejected = check_json("rejected", &suite("good"));
    rejected["reference"] = json!({ "replace": { "src/lib.txt": "mutants/bad.txt" } });

    let summary = grade(
        &world,
        config_with(vec![
            check_json("killed", &suite("good")),
            check_json("survived", &fixture(&["--exit", "0"])),
            rejected,
        ]),
        false,
    );

    assert_eq!(
        (summary.executed, summary.failed, summary.unverifiable),
        (3, 1, 1)
    );
}

#[test]
fn a_suite_without_mutation_checks_needs_no_dispatch_json() {
    let root = tempfile::TempDir::new().unwrap();
    let config = config_with(Vec::new());

    let summary = grade_mutation_checks(
        root.path(),
        &GradingInstrument::frozen(config, root.path()),
        false,
    )
    .unwrap();

    assert_eq!(summary, CheckSummary::default());
}

#[test]
fn an_error_in_a_later_stage_still_restores_the_environment() {
    let root = tempfile::TempDir::new().unwrap();
    let world = world(root.path());
    // The reference swaps in the bad file and passes; the mutant's destination is invalid, which
    // is only noticed once the reference stage is over.
    let mut check = check_json("catches", &fixture(&["--exit", "0"]));
    check["reference"] = json!({ "replace": { "src/lib.txt": "mutants/bad.txt" } });
    check["mutant"] = json!({ "replace": { "../x": "mutants/bad.txt" } });

    let error = grade_mutation_checks(
        &world.iteration_dir,
        &GradingInstrument::frozen(config_with(vec![check]), &world.skill_dir),
        false,
    )
    .unwrap_err()
    .to_string();

    assert!(error.contains("mutation_check destination path"), "{error}");
    assert_eq!(fs::read_to_string(world.lib()).unwrap(), "good");
}
