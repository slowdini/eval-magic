//! The environment preparation phase: `baseline_check` runs once in each task environment
//! before dispatch, and whatever it leaves behind becomes part of the start state.

use crate::helpers::*;
use assert_cmd::Command;
use eval_magic::core::layout;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

const FILES_COMMIT: &str = r#"{
    "message": "refactor: rework source",
    "author": "Priya Raman <priya@example.com>",
    "date": "2026-03-02T16:40:00Z"
}"#;

/// One eval `e1`, with a `baseline_check` at the config level, on the eval, or both.
fn evals_with(config_check: Option<Value>, eval_check: Option<Value>) -> String {
    let mut eval = json!({ "id": "e1", "prompt": "review this MR", "expected_output": "a review" });
    if let Some(check) = eval_check {
        eval["baseline_check"] = check;
    }
    config_with(config_check, vec![eval])
}

fn config_with(config_check: Option<Value>, evals: Vec<Value>) -> String {
    let mut config = json!({ "skill_name": "mr-review", "evals": evals });
    if let Some(check) = config_check {
        config["baseline_check"] = check;
    }
    config.to_string()
}

/// One eval `e1` that overlays `source.txt`, optionally as its own commit.
fn overlay_evals(check: Value, files_commit: bool) -> String {
    let mut eval = json!({
        "id": "e1",
        "prompt": "fix source.txt",
        "expected_output": "fixed",
        "skill_should_trigger": false,
        "files": ["source.txt"],
        "baseline_check": check,
    });
    if files_commit {
        eval["files_commit"] = serde_json::from_str(FILES_COMMIT).unwrap();
    }
    config_with(None, vec![eval])
}

pub(super) fn run_cmd(cwd: &Path, skill_dir: &Path) -> Command {
    let mut command = skill_eval();
    command
        .current_dir(cwd)
        .args(["run", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "claude-code",
            "--no-guard",
        ]);
    command
}

pub(super) struct Outcome {
    pub(super) stdout: String,
    pub(super) stderr: String,
}

pub(super) fn run_ok(cwd: &Path, skill_dir: &Path) -> Outcome {
    let output = run_cmd(cwd, skill_dir)
        .assert()
        .success()
        .get_output()
        .clone();
    Outcome {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

pub(super) fn record(cwd: &Path) -> Value {
    read_json(&iteration_dir(cwd).join("env-prep.json"))
}

pub(super) fn rev(env: &Path, name: &str) -> String {
    git_stdout(env, &["rev-parse", name]).trim().to_string()
}

pub(super) fn envs(cwd: &Path) -> [PathBuf; 2] {
    [
        cli_env_dir(cwd, "g1", "with_skill"),
        cli_env_dir(cwd, "g1", "without_skill"),
    ]
}

/// Build a workspace around `evals` and an `evals/source.txt` overlay source.
fn workspace(tmp: &Path, evals: &str) -> (PathBuf, PathBuf) {
    let (skill_dir, cwd) = setup(tmp, evals);
    fs::write(skill_dir.join("mr-review/evals/source.txt"), "old\n").unwrap();
    (skill_dir, cwd)
}

#[test]
fn a_passing_check_is_recorded_and_silent() {
    let tmp = tempfile::TempDir::new().unwrap();
    let check = fixture(&["--text", "ok"]);
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with(None, Some(json!({ "command": check }))),
    );

    let outcome = run_ok(&cwd, &skill_dir);

    assert!(
        !outcome.stderr.contains("baseline_check"),
        "{}",
        outcome.stderr
    );
    assert!(outcome.stdout.contains("env prep"), "{}", outcome.stdout);
    let record = record(&cwd);
    let recorded = record["envs"].as_array().unwrap();
    assert_eq!(recorded.len(), 2);
    for (entry, condition) in recorded.iter().zip(["with_skill", "without_skill"]) {
        assert_eq!(entry["condition"], condition);
        let run = &entry["baseline_check"];
        assert_eq!(run["passed"], true);
        assert_eq!(run["exit_code"], 0);
        assert_eq!(run["timed_out"], false);
        assert_eq!(run["timeout_seconds"], 600);
        let log = read_str(&iteration_dir(&cwd).join(run["log"].as_str().unwrap()));
        assert!(log.contains("--- stdout ---"), "{log}");
        assert!(log.contains("ok"), "{log}");
    }
    for env in envs(&cwd) {
        assert_eq!(rev(&env, BASELINE_REF), rev(&env, "HEAD"));
    }
}

#[test]
fn a_failing_check_warns_and_the_run_still_succeeds() {
    let tmp = tempfile::TempDir::new().unwrap();
    let check = fixture(&["--exit", "1", "--stderr", "lint exploded"]);
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with(None, Some(json!({ "command": check }))),
    );

    let outcome = run_ok(&cwd, &skill_dir);

    for needle in [
        "⚠ baseline_check",
        "exit code 1",
        "failed in eval 'e1', with_skill",
        "failed in eval 'e1', without_skill",
        "The environment does not pass the project's own check",
    ] {
        assert!(
            outcome.stderr.contains(needle),
            "{needle}: {}",
            outcome.stderr
        );
    }
    assert!(
        !outcome.stderr.contains("but fails in"),
        "{}",
        outcome.stderr
    );
    let record = record(&cwd);
    let run = &record["envs"][0]["baseline_check"];
    assert_eq!(run["passed"], false);
    assert_eq!(run["exit_code"], 1);
    let log = read_str(&iteration_dir(&cwd).join(run["log"].as_str().unwrap()));
    assert!(log.contains("lint exploded"), "{log}");
}

#[test]
fn a_check_that_fails_in_one_arm_only_adds_the_asymmetry_warning() {
    let tmp = tempfile::TempDir::new().unwrap();
    // The staged skill exists only in the treatment environment. Its slug is a function of the
    // skill, the iteration and the condition, so it is known before the run builds anything.
    let slug = cli_staged_slug(
        &tmp.path().join("work"),
        "claude-code",
        "with_skill",
        "mr-review",
    );
    let check = fixture(&["--require-file", &format!(".claude/skills/{slug}/SKILL.md")]);
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with(None, Some(json!({ "command": check }))),
    );

    let outcome = run_ok(&cwd, &skill_dir);

    assert!(
        outcome
            .stderr
            .contains("passes in eval 'e1', with_skill but fails in without_skill"),
        "{}",
        outcome.stderr
    );
}

#[test]
fn a_check_that_times_out_is_reported_and_killed() {
    let tmp = tempfile::TempDir::new().unwrap();
    let check = fixture(&["--sleep-ms", "5000"]);
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with(
            None,
            Some(json!({ "command": check, "timeout_seconds": 1 })),
        ),
    );

    let outcome = run_ok(&cwd, &skill_dir);

    assert!(
        outcome.stderr.contains("timed out after 1s"),
        "{}",
        outcome.stderr
    );
    for entry in record(&cwd)["envs"].as_array().unwrap() {
        let run = &entry["baseline_check"];
        assert_eq!(run["timed_out"], true);
        assert!(run["exit_code"].is_null());
        assert_eq!(run["passed"], false);
        assert!(
            run["duration_ms"].as_u64().unwrap() < 4_500,
            "the command was not killed at its timeout: {run}"
        );
    }
}

/// An eval that overlays `source.txt` and runs a check that leaves `cache.bin` behind.
fn leaves_cache_behind(tmp: &Path, files_commit: bool) -> (PathBuf, PathBuf) {
    let check = json!({ "command": fixture(&["--write", "cache.bin", "--text", "cache"]) });
    let (skill_dir, cwd) = workspace(tmp, &overlay_evals(check, files_commit));
    run_ok(&cwd, &skill_dir);
    (skill_dir, cwd)
}

#[test]
fn a_file_the_check_leaves_behind_is_not_the_agents_change() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = leaves_cache_behind(tmp.path(), false);

    for env in envs(&cwd) {
        let baseline = git_stdout(&env, &["ls-tree", "-r", "--name-only", BASELINE_REF]);
        let head = git_stdout(&env, &["ls-tree", "-r", "--name-only", "HEAD"]);
        assert!(
            baseline.lines().any(|name| name == "cache.bin"),
            "{baseline}"
        );
        assert!(!head.lines().any(|name| name == "cache.bin"), "{head}");
        assert_eq!(
            git_stdout(&env, &["status", "--porcelain"]).trim(),
            "?? cache.bin"
        );
        assert_eq!(rev(&env, &format!("{BASELINE_REF}^")), rev(&env, "HEAD"));
    }

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    for task in dispatch["tasks"].as_array().unwrap() {
        write_default_task_result(&cwd, task, "done");
        if task["condition"] == "with_skill" {
            let eval_root = Path::new(task["eval_root"].as_str().unwrap());
            fs::write(eval_root.join("source.txt"), "new\n").unwrap();
        }
    }
    skill_eval()
        .current_dir(&cwd)
        .args(["ingest", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "claude-code",
        ])
        .assert()
        .success();

    let with = read_json(
        &layout::cell_dir(&iteration_dir(&cwd), "e1", "with_skill").join("diff-scope.json"),
    );
    assert_eq!(with["files_touched"], 1, "{with}");
    assert_eq!(with["diffs"][0]["files"][0]["path"], "source.txt");
    let without = read_json(
        &layout::cell_dir(&iteration_dir(&cwd), "e1", "without_skill").join("diff-scope.json"),
    );
    assert_eq!(without["files_touched"], 0, "{without}");
}

#[test]
fn an_eval_without_a_check_writes_no_record_and_keeps_the_baseline_at_head() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &evals_with(None, None));

    let outcome = run_ok(&cwd, &skill_dir);

    assert!(!iteration_dir(&cwd).join("env-prep.json").exists());
    assert!(!iteration_dir(&cwd).join("env-prep").exists());
    assert!(!outcome.stdout.contains("env prep"), "{}", outcome.stdout);
    for env in envs(&cwd) {
        assert_eq!(rev(&env, BASELINE_REF), rev(&env, "HEAD"));
    }
}

#[test]
fn a_config_default_applies_and_a_per_eval_value_replaces_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("appended.txt");
    let log_arg = wire_path(&log);
    let default = fixture(&["--append", &log_arg, "--text", "default", "--newline"]);
    let own = fixture(&["--append", &log_arg, "--text", "override", "--newline"]);
    let evals = config_with(
        Some(json!({ "command": default })),
        vec![
            json!({ "id": "e1", "prompt": "p", "expected_output": "o" }),
            json!({
                "id": "e2", "prompt": "p", "expected_output": "o",
                "baseline_check": { "command": own }
            }),
        ],
    );
    let (skill_dir, cwd) = setup(tmp.path(), &evals);

    run_ok(&cwd, &skill_dir);

    let appended = read_str(&log);
    assert_eq!(appended.matches("default").count(), 2, "{appended}");
    assert_eq!(appended.matches("override").count(), 2, "{appended}");
    let record = record(&cwd);
    let commands: Vec<(&str, bool)> = record["envs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["eval_id"].as_str().unwrap(),
                entry["baseline_check"]["command"]
                    .as_str()
                    .unwrap()
                    .contains("override"),
            )
        })
        .collect();
    assert_eq!(
        commands,
        [("e1", false), ("e1", false), ("e2", true), ("e2", true)]
    );
}

#[test]
fn a_rebuild_removes_a_stale_record() {
    let tmp = tempfile::TempDir::new().unwrap();
    let check = fixture(&["--text", "ok"]);
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with(None, Some(json!({ "command": check }))),
    );
    run_ok(&cwd, &skill_dir);
    assert!(iteration_dir(&cwd).join("env-prep.json").exists());
    assert!(iteration_dir(&cwd).join("env-prep").is_dir());

    let evals_path = skill_dir.join("mr-review/evals/evals.json");
    let mut config = read_json(&evals_path);
    config["evals"][0]
        .as_object_mut()
        .unwrap()
        .remove("baseline_check");
    fs::write(&evals_path, config.to_string()).unwrap();
    run_cmd(&cwd, &skill_dir)
        .args(["--iteration", "1"])
        .assert()
        .success();

    assert!(!iteration_dir(&cwd).join("env-prep.json").exists());
    assert!(!iteration_dir(&cwd).join("env-prep").exists());
}

#[test]
fn a_command_that_enables_git_hooks_does_not_leave_them_enabled() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with(
            None,
            Some(json!({ "command": "git config core.hooksPath .husky" })),
        ),
    );

    run_ok(&cwd, &skill_dir);

    for env in envs(&cwd) {
        let hooks = git_stdout(&env, &["config", "--get", "core.hooksPath"]);
        let hooks = hooks.trim();
        let disabled = fs::canonicalize(env.join(".git/eval-magic-disabled-hooks")).unwrap();
        assert_eq!(
            fs::canonicalize(hooks).ok(),
            Some(disabled),
            "core.hooksPath is {hooks:?}, not the runner's empty hooks directory"
        );
    }
}

#[test]
fn the_command_runs_in_the_environment_root_and_sees_the_evals_directory() {
    let tmp = tempfile::TempDir::new().unwrap();
    let check = fixture(&[
        "--echo-env",
        "EVAL_MAGIC_EVALS_DIR",
        "--write",
        "evals-dir.txt",
    ]);
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with(None, Some(json!({ "command": check }))),
    );

    run_ok(&cwd, &skill_dir);

    for env in envs(&cwd) {
        let seen = read_str(&env.join("evals-dir.txt"));
        assert_eq!(
            resolved(Path::new(seen.trim())),
            resolved(&skill_dir.join("mr-review/evals"))
        );
    }
}

#[test]
fn a_check_that_moves_head_leaves_no_reflog() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with(
            None,
            Some(json!({ "command": "git checkout -q -b moved-by-the-check" })),
        ),
    );

    run_ok(&cwd, &skill_dir);

    for env in envs(&cwd) {
        assert_eq!(
            git_stdout(&env, &["branch", "--show-current"]).trim(),
            "moved-by-the-check"
        );
        assert!(!env.join(".git/logs").exists());
    }
}

#[test]
fn a_check_that_cannot_be_started_warns_and_the_run_succeeds() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with(None, Some(json!({ "command": "true" }))),
    );

    let output = run_cmd(&cwd, &skill_dir)
        .env("EVAL_MAGIC_SH", "/nonexistent/sh")
        .assert()
        .success()
        .get_output()
        .clone();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("could not be run"), "{stderr}");
    let record = record(&cwd);
    let run = &record["envs"][0]["baseline_check"];
    assert!(run["error"].is_string(), "{run}");
    assert!(run["exit_code"].is_null());
    assert_eq!(run["passed"], false);
}

/// The guard marker's `expiresAt` minus the moment it was written, as seconds.
pub(super) fn guard_lifetime_seconds(env: &Path) -> i64 {
    let marker = env.join(".claude/skills/.slow-powers-eval-guard.json");
    let expires =
        chrono::DateTime::parse_from_rfc3339(read_json(&marker)["expiresAt"].as_str().unwrap())
            .unwrap();
    let written = fs::metadata(&marker)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    expires.timestamp() - written as i64
}

pub(super) const SIX_HOURS: i64 = 6 * 60 * 60;

#[test]
fn a_guarded_run_with_a_check_lengthens_the_guard_marker_by_the_commands_timeouts() {
    let tmp = tempfile::TempDir::new().unwrap();
    let check = fixture(&["--text", "ok"]);
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with(
            None,
            Some(json!({ "command": check, "timeout_seconds": 100 })),
        ),
    );

    let mut command = skill_eval();
    command
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "claude-code",
        ])
        .assert()
        .success();

    for env in envs(&cwd) {
        let lifetime = guard_lifetime_seconds(&env);
        assert!(
            (SIX_HOURS + 190..=SIX_HOURS + 215).contains(&lifetime),
            "two environments at 100s each extend the default lifetime by 200s, got {lifetime}"
        );
    }
}

#[test]
fn a_guarded_run_without_a_check_keeps_the_default_marker_lifetime() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &evals_with(None, None));

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "claude-code",
        ])
        .assert()
        .success();

    for env in envs(&cwd) {
        let lifetime = guard_lifetime_seconds(&env);
        assert!(
            (SIX_HOURS - 5..=SIX_HOURS + 30).contains(&lifetime),
            "got {lifetime}"
        );
    }
}

#[test]
fn the_snapshot_commit_is_visible_only_when_the_tree_changed() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_, changed) = leaves_cache_behind(&tmp.path().join("changed"), false);
    let check = fixture(&["--text", "ok"]);
    let quiet_tmp = tmp.path().join("quiet");
    let (quiet_skill, quiet) = setup(
        &quiet_tmp,
        &evals_with(None, Some(json!({ "command": check }))),
    );
    run_ok(&quiet, &quiet_skill);

    for env in envs(&changed) {
        let subjects = git_stdout(&env, &["log", "--all", "--format=%s"]);
        assert!(subjects.contains("eval-magic start state"), "{subjects}");
    }
    for env in envs(&quiet) {
        let subjects = git_stdout(&env, &["log", "--all", "--format=%s"]);
        assert!(!subjects.contains("eval-magic start state"), "{subjects}");
    }
}

#[test]
fn a_file_a_check_leaves_behind_sits_on_top_of_the_overlay_commit() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_, cwd) = leaves_cache_behind(tmp.path(), true);

    for env in envs(&cwd) {
        assert_eq!(
            git_stdout(&env, &["log", "-1", "--format=%s", "HEAD"]).trim(),
            "refactor: rework source"
        );
        assert_eq!(
            git_stdout(&env, &["show", "--name-only", "--format=", "HEAD"]).trim(),
            "source.txt",
            "the overlay commit is still HEAD and lists only the overlay"
        );
        assert_eq!(
            git_stdout(&env, &["log", "-1", "--format=%s", BASELINE_REF]).trim(),
            "eval-magic start state"
        );
        assert_eq!(rev(&env, &format!("{BASELINE_REF}^")), rev(&env, "HEAD"));
        assert_eq!(
            git_stdout(&env, &["log", "-1", "--format=%cI", BASELINE_REF]),
            git_stdout(&env, &["log", "-1", "--format=%cI", "HEAD"])
        );
    }
}
