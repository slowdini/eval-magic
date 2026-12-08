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

/// From inside a task env, a bare `teardown-guard` has no target flags to resolve a run
/// from; the env's own path names its siblings, so every env of the iteration is disarmed,
/// not only the one the operator stands in.
#[test]
fn bare_teardown_guard_inside_a_task_env_disarms_every_env_of_the_iteration() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = armed_run(tmp.path());
    assert!(guard_marker(&cwd, "with_skill").exists());
    assert!(guard_marker(&cwd, "without_skill").exists());

    skill_eval()
        .current_dir(cli_env_dir(&cwd, "g1", "with_skill"))
        .arg("teardown-guard")
        .assert()
        .success()
        .stdout(contains("Write guard removed"))
        .stdout(contains("1 task env in iteration 1"))
        .stderr(contains("Task env guards were not checked").not());

    assert!(!guard_marker(&cwd, "with_skill").exists());
    assert!(!guard_marker(&cwd, "without_skill").exists());
}

/// The iteration directory holds `dispatch.json`, which marks it as a run's, so a bare
/// `teardown-guard` run there reaches the iteration's envs too.
#[test]
fn bare_teardown_guard_in_the_iteration_directory_disarms_every_env() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = armed_run(tmp.path());

    skill_eval()
        .current_dir(iteration_dir(&cwd))
        .arg("teardown-guard")
        .assert()
        .success()
        .stdout(contains("2 task envs in iteration 1"))
        .stderr(contains("Task env guards were not checked").not());

    assert!(!guard_marker(&cwd, "with_skill").exists());
    assert!(!guard_marker(&cwd, "without_skill").exists());
}

/// A target flag is a statement about which run to disarm. When it resolves nothing,
/// `teardown-guard` says so rather than guessing a run from the working directory.
#[test]
fn teardown_guard_with_target_flags_does_not_fall_back_to_discovery() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = armed_run(tmp.path());

    skill_eval()
        .current_dir(cli_env_dir(&cwd, "g1", "with_skill"))
        .args(["teardown-guard", "--skill", "no-such-skill"])
        .assert()
        .success()
        .stderr(contains("Task env guards were not checked"))
        .stderr(contains("Add the run's target flags"))
        .stderr(contains("this directory is not inside a run").not());

    // The cwd sweep still ran; the sibling env was not reached.
    assert!(!guard_marker(&cwd, "with_skill").exists());
    assert!(guard_marker(&cwd, "without_skill").exists());
}
