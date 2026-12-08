use super::*;

/// A `--runs 2` iteration keeps each run's `run.json` in a `run-<k>/` slot below the cell, not
/// in the cell itself. `teardown` must treat an ingested one as holding results.
#[test]
fn teardown_keeps_an_ingested_multi_run_iteration() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--no-guard",
            "--runs",
            "2",
        ])
        .assert()
        .success();

    let slot = layout::cell_dir(&iteration_dir(&cwd), "e1", "with_skill").join("run-1");
    fs::create_dir_all(&slot).unwrap();
    fs::write(slot.join("run.json"), r#"{"eval_id":"e1"}"#).unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["teardown", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review"])
        .assert()
        .success()
        .stderr(contains("Kept 1 workspace iteration(s)"));

    assert!(iteration_dir(&cwd).exists());
}
