//! `promote-baseline` for a suite given by `--evals-dir`: the baseline lands in the suite, and
//! `BASELINE.md` names the suite rather than one of its skills.

use super::*;

/// A graded cell per condition and the aggregate, as `finalize` would leave them.
fn grade_by_hand(iteration: &Path) {
    fs::write(
        iteration.join("benchmark.json"),
        r#"{"delta":{"pass_rate":0.5}}"#,
    )
    .unwrap();
    for condition in ["with_skill", "without_skill"] {
        let cell = layout::cell_dir(iteration, "e1", condition);
        fs::create_dir_all(&cell).unwrap();
        fs::write(cell.join("grading.json"), r#"{"summary":{"pass_rate":1}}"#).unwrap();
        fs::write(cell.join("judge-evidence.md"), "# Judge evidence bundle\n").unwrap();
    }
}

#[test]
fn a_suite_baseline_is_promoted_into_the_suite_and_names_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "beta"]));
    run_suite(&plugin, &[]);
    let iteration = suite_iteration(&plugin.cwd);
    grade_by_hand(&iteration);

    suite_command(&plugin, "promote-baseline", &["--iteration", "1"])
        .assert()
        .success()
        .stdout(contains("Promoted baseline for plugin"))
        .stdout(contains("2 grading files"));

    let baseline = plugin.suite.join("baseline");
    assert!(baseline.join("benchmark.json").is_file());
    assert!(baseline.join("grading/e1__with_skill.json").is_file());
    assert!(baseline.join("grading/e1__without_skill.json").is_file());
    let record = read_str(&baseline.join("BASELINE.md"));
    assert!(record.starts_with("# Baseline — plugin\n"), "{record}");
    assert!(
        record.contains("| Eval suite | plugin: <suite>"),
        "{record}"
    );
    assert!(
        !record.contains(&wire_path(&resolved(&plugin.suite))),
        "{record}"
    );
    assert!(record.contains("| Skill sources | alpha: "), "{record}");
    assert!(read_str(&baseline.join("NOTES.md")).starts_with("# Notes — plugin\n"));
    assert!(iteration.join(".promoted.json").is_file());

    // No member's own evals/ received the plugin's baseline.
    for member in ["alpha", "beta"] {
        assert!(!plugin.skills.join(member).join("evals/baseline").exists());
    }

    // The promoted iteration is reclaimed by a teardown that names the same suite.
    suite_command(&plugin, "teardown", &[]).assert().success();
    assert!(!iteration.exists());
}
