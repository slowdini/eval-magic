use super::*;
use std::path::PathBuf;

/// The guard marker `run --guard` arms in an env's skills directory.
fn guard_marker(cwd: &Path, condition: &str) -> PathBuf {
    cli_env_dir(cwd, "g1", condition).join(".claude/skills/.slow-powers-eval-guard.json")
}

/// Run `mr-review` with the write guard armed in every env; returns `(skill_dir, cwd)`.
fn armed_run(root: &Path) -> (PathBuf, PathBuf) {
    let (skill_dir, cwd) = setup(root, DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--guard"])
        .assert()
        .success();
    (skill_dir, cwd)
}

/// `--discard` removes the named iteration although it holds results that were never
/// promoted, together with the task environments that live outside its directory.
#[test]
fn teardown_discard_removes_an_iteration_with_unpromoted_results_and_its_envs() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = armed_run(tmp.path());
    fs::write(iteration_dir(&cwd).join("benchmark.json"), "{}").unwrap();
    let scope = cli_env_dir(&cwd, "g1", "with_skill")
        .parent()
        .unwrap()
        .to_path_buf();
    assert!(scope.is_dir());

    skill_eval()
        .current_dir(&cwd)
        .args(["teardown", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1", "--discard"])
        .assert()
        .success()
        .stdout(contains("Discarded iteration-1"));

    assert!(!iteration_dir(&cwd).exists());
    assert!(!scope.exists(), "the iteration's envs outlived it");
}

/// A `--iteration` that names nothing fails before any guard is disarmed or anything is
/// deleted: `--discard` is permanent, so a typo must cost nothing.
#[test]
fn teardown_discard_of_a_missing_iteration_leaves_env_guards_armed() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = armed_run(tmp.path());
    assert!(guard_marker(&cwd, "with_skill").exists());

    skill_eval()
        .current_dir(&cwd)
        .args(["teardown", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "9", "--discard"])
        .assert()
        .failure()
        .stderr(contains("not found:"));

    assert!(guard_marker(&cwd, "with_skill").exists());
    assert!(iteration_dir(&cwd).exists());
}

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
