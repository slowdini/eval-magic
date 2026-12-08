use super::*;
use assert_cmd::assert::Assert;
use serde_json::json;

/// `run --dry-run` against `ws`, a workspace path the caller leaves nonexistent, so any directory
/// the dry run created at it shows.
fn dry_run(skill_dir: &Path, cwd: &Path, ws: &Path) -> Assert {
    skill_eval()
        .current_dir(cwd)
        .args(["run", "--skill-dir"])
        .arg(skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--dry-run"])
        .arg("--workspace-dir")
        .arg(ws)
        .assert()
}

/// What a dry run prints last: what it did not write and what it did not check.
const DRY_RUN_FOOTER: &str = "\
--dry-run: nothing was written. Run without --dry-run to prepare iteration-1.
  Not checked in a dry run: the plugin-shadow preflight, ignore-file detection, task-environment
  setup, codebase checkout, and each eval's starting_state, setup and baseline_check. `run` itself
  spends no model usage; to inspect the generated prompts and RUNBOOK.md, run it normally and
  discard the iteration with `eval-magic teardown`.
";

fn stdout_of(assert: &Assert) -> String {
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

/// The `N dispatches required (…)` line of a run's stdout.
fn dispatch_count_line(stdout: &str) -> &str {
    stdout
        .lines()
        .find(|line| line.contains("dispatches required"))
        .unwrap_or_else(|| panic!("no dispatch count line: {stdout}"))
}

#[test]
fn dry_run_writes_nothing_to_the_workspace() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let ws = tmp.path().join("ws");

    let assert = dry_run(&skill_dir, &cwd, &ws).success();
    let stdout = stdout_of(&assert);

    assert!(!ws.exists(), "a dry run created the workspace: {stdout}");
    assert_eq!(fs::read_dir(&cwd).unwrap().count(), 0);
    for expected in [
        "Planning mr-review iteration-1 (new-skill) — dry run, nothing is written",
        "guard: would arm",
        "dispatches required",
        DRY_RUN_FOOTER,
    ] {
        assert!(stdout.contains(expected), "missing {expected:?}: {stdout}");
    }
    for unexpected in ["Workspace prepared", "guard: armed"] {
        assert!(
            !stdout.contains(unexpected),
            "unexpected {unexpected:?}: {stdout}"
        );
    }
}

#[test]
fn repeated_dry_runs_name_the_same_iteration() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let ws = tmp.path().join("ws");

    for _ in 0..2 {
        let stdout = stdout_of(&dry_run(&skill_dir, &cwd, &ws).success());
        assert!(
            stdout.contains("Planning mr-review iteration-1"),
            "{stdout}"
        );
        assert!(!stdout.contains("iteration-2"), "{stdout}");
    }

    assert!(!ws.exists());
}

#[test]
fn dry_run_after_a_real_run_names_the_next_iteration() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let ws = tmp.path().join("ws");
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .arg("--workspace-dir")
        .arg(&ws)
        .assert()
        .success();

    let stdout = stdout_of(&dry_run(&skill_dir, &cwd, &ws).success());

    assert!(
        stdout.contains("Planning mr-review iteration-2"),
        "{stdout}"
    );
    assert!(!ws.join("mr-review/iteration-2").exists());
}

/// The plan-only count and the count a real run prints are the same text for the same config.
#[test]
fn dry_run_dispatch_count_matches_a_real_run() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{ "skill_name": "mr-review", "evals": [
        { "id": "e1", "prompt": "review MR 1", "expected_output": "a review" },
        { "id": "e2", "prompt": "review MR 2", "expected_output": "a review", "runs": 3 } ] }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let ws = tmp.path().join("ws");
    let planned = stdout_of(&dry_run(&skill_dir, &cwd, &ws).success());

    let real = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .arg("--workspace-dir")
        .arg(&ws)
        .assert()
        .success();
    let real = stdout_of(&real);

    let expected = "8 dispatches required (2 evals × 2 conditions, per-eval run counts).";
    assert_eq!(dispatch_count_line(&planned), expected, "{planned}");
    assert_eq!(dispatch_count_line(&real), expected, "{real}");
}

/// The preparation commands a suite declares run inside a built task environment, and a dry run
/// builds none, so none of them runs and nothing they would write appears.
#[test]
fn dry_run_runs_no_environment_preparation() {
    let tmp = tempfile::TempDir::new().unwrap();
    let marker = tmp.path().join("prep-ran.log");
    let command = fixture(&[
        "--append",
        &wire_path(&marker),
        "--text",
        "ran",
        "--newline",
    ]);
    let evals = json!({
        "skill_name": "mr-review",
        "evals": [{
            "id": "e1",
            "prompt": "review this MR",
            "expected_output": "a review",
            "setup": { "command": command },
            "baseline_check": { "command": command },
        }],
    });
    let (skill_dir, cwd) = setup(tmp.path(), &evals.to_string());
    let ws = tmp.path().join("ws");

    dry_run(&skill_dir, &cwd, &ws).success();

    assert!(!marker.exists(), "a dry run ran an environment command");
    assert!(!ws.exists());
}

/// A mutation check's source files are validated while the request resolves, which a dry run
/// still does: a missing one is reported without a workspace.
#[test]
fn dry_run_still_reports_a_missing_mutant_source() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = json!({
        "skill_name": "mr-review",
        "evals": [{
            "id": "pager",
            "prompt": "do the task",
            "expected_output": "the tests notice the planted bug",
            "assertions": [{
                "id": "caught",
                "type": "mutation_check",
                "command": "exit 1",
                "mutant": { "replace": { "src/lib.txt": "mutants/missing.txt" } },
            }],
        }],
    });
    let (skill_dir, cwd) = setup(tmp.path(), &evals.to_string());
    let ws = tmp.path().join("ws");

    dry_run(&skill_dir, &cwd, &ws)
        .failure()
        .stderr(contains("mutation_check source not found"))
        .stderr(contains("mutants/missing.txt"));

    assert!(!ws.exists());
}
