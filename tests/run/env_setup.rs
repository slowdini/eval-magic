//! The per-eval `setup` command: it runs first in each task environment's preparation, a failure
//! stops `run` before anything is dispatched, and what it leaves behind is the start state.

use super::env_prep::{SIX_HOURS, envs, guard_lifetime_seconds, record, rev, run_cmd, run_ok};
use crate::helpers::*;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

/// One eval `e1`, with `config_fields` merged into the top level and `eval_fields` into the eval.
pub(super) fn evals_with_fields(config_fields: Value, eval_fields: Value) -> String {
    let mut eval = json!({ "id": "e1", "prompt": "review this MR", "expected_output": "a review" });
    eval.as_object_mut()
        .unwrap()
        .extend(eval_fields.as_object().unwrap().clone());
    let mut config = json!({ "skill_name": "mr-review", "evals": [eval] });
    config
        .as_object_mut()
        .unwrap()
        .extend(config_fields.as_object().unwrap().clone());
    config.to_string()
}

/// An eval `e1` that declares only `setup`.
fn evals_with_setup(setup: Value) -> String {
    evals_with_fields(json!({}), json!({ "setup": setup }))
}

/// Run `run`, which must fail, and return what it printed on stderr.
pub(super) fn run_fails(cwd: &Path, skill_dir: &Path) -> String {
    let output = run_cmd(cwd, skill_dir)
        .assert()
        .failure()
        .get_output()
        .clone();
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn append_to(log: &Path, text: &str) -> String {
    fixture(&["--append", &wire_path(log), "--text", text, "--newline"])
}

#[test]
fn setup_runs_before_the_baseline_check_and_both_are_recorded() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("order.log");
    let evals = evals_with_fields(
        json!({}),
        json!({
            "setup": { "command": append_to(&log, "setup") },
            "baseline_check": { "command": append_to(&log, "check") },
        }),
    );
    let (skill_dir, cwd) = setup(tmp.path(), &evals);

    let outcome = run_ok(&cwd, &skill_dir);

    assert_eq!(read_str(&log), "setup\ncheck\nsetup\ncheck\n");
    let record = record(&cwd);
    let recorded = record["envs"].as_array().unwrap();
    assert_eq!(recorded.len(), 2);
    for (entry, condition) in recorded.iter().zip(["with_skill", "without_skill"]) {
        assert_eq!(entry["condition"], condition);
        assert_eq!(entry["setup"]["passed"], true, "{entry}");
        assert_eq!(entry["baseline_check"]["passed"], true, "{entry}");
        for (key, name) in [
            ("setup", format!("e1-{condition}-setup.log")),
            (
                "baseline_check",
                format!("e1-{condition}-baseline-check.log"),
            ),
        ] {
            assert_eq!(entry[key]["log"], format!("env-prep/{name}"));
            assert!(iteration_dir(&cwd).join("env-prep").join(&name).is_file());
        }
    }
    let setup_line = outcome.stdout.find("env prep (1/2): setup `").unwrap();
    let check_line = outcome
        .stdout
        .find("env prep (1/2): baseline_check `")
        .unwrap();
    assert!(setup_line < check_line, "{}", outcome.stdout);
}

#[test]
fn an_eval_with_only_a_setup_is_prepared_and_recorded() {
    let tmp = tempfile::TempDir::new().unwrap();
    let command = fixture(&["--write", "ran.txt", "--text", "ok"]);
    let (skill_dir, cwd) = setup(tmp.path(), &evals_with_setup(json!({ "command": command })));

    let outcome = run_ok(&cwd, &skill_dir);

    for entry in record(&cwd)["envs"].as_array().unwrap() {
        assert_eq!(entry["setup"]["passed"], true, "{entry}");
        assert!(entry.get("baseline_check").is_none(), "{entry}");
    }
    for env in envs(&cwd) {
        assert!(env.join("ran.txt").is_file());
    }
    assert!(!outcome.stderr.contains('⚠'), "{}", outcome.stderr);
}

#[test]
fn a_failing_setup_stops_run_before_the_second_environment_starts() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("order.log");
    let failing = fixture(&[
        "--append",
        &wire_path(&log),
        "--write",
        "partial.txt",
        "--text",
        "setup",
        "--newline",
        "--exit",
        "1",
        "--stderr",
        "npm exploded",
    ]);
    let evals = evals_with_fields(
        json!({}),
        json!({
            "setup": { "command": failing },
            "baseline_check": { "command": append_to(&log, "check") },
        }),
    );
    let (skill_dir, cwd) = setup(tmp.path(), &evals);

    let stderr = run_fails(&cwd, &skill_dir);

    for needle in [
        "error: setup `",
        "failed in eval 'e1', with_skill",
        "exit code 1",
        "last output:",
        "npm exploded",
        "full log: ",
        "is incomplete: fix the setup command, then rerun with --iteration 1",
    ] {
        assert!(stderr.contains(needle), "{needle}: {stderr}");
    }
    assert!(
        stderr.contains("  last output:\n    setup\n    npm exploded\n  full log: "),
        "the block holds what the command printed, stdout then stderr, without the log's headings: {stderr}"
    );
    assert!(!stderr.contains("--- stdout ---"), "{stderr}");
    assert_eq!(
        read_str(&log),
        "setup\n",
        "neither the second environment's setup nor any check ran"
    );
    let record = record(&cwd);
    let recorded = record["envs"].as_array().unwrap();
    assert_eq!(recorded.len(), 1, "{record}");
    assert_eq!(recorded[0]["condition"], "with_skill");
    assert_eq!(recorded[0]["setup"]["passed"], false);
    assert!(recorded[0].get("baseline_check").is_none(), "{record}");
    let log_file = recorded[0]["setup"]["log"].as_str().unwrap();
    assert!(stderr.contains(&iteration_dir(&cwd).join(log_file).display().to_string()));
    assert!(read_str(&iteration_dir(&cwd).join(log_file)).contains("npm exploded"));

    // The environment is left as the command left it: its start state was not recorded.
    let [failed_env, _] = envs(&cwd);
    assert!(failed_env.join("partial.txt").is_file());
    assert_eq!(rev(&failed_env, BASELINE_REF), rev(&failed_env, "HEAD"));
}

#[test]
fn a_silent_failing_setup_prints_no_output_block() {
    let tmp = tempfile::TempDir::new().unwrap();
    let command = fixture(&["--exit", "3"]);
    let (skill_dir, cwd) = setup(tmp.path(), &evals_with_setup(json!({ "command": command })));

    let stderr = run_fails(&cwd, &skill_dir);

    assert!(stderr.contains("exit code 3"), "{stderr}");
    assert!(stderr.contains("full log: "), "{stderr}");
    assert!(!stderr.contains("last output:"), "{stderr}");
}

#[test]
fn a_setup_that_fails_only_in_the_second_environment_keeps_the_first_record() {
    let tmp = tempfile::TempDir::new().unwrap();
    // The staged skill exists only in the treatment environment.
    let slug = cli_staged_slug(
        &tmp.path().join("work"),
        "claude-code",
        "with_skill",
        "mr-review",
    );
    let command = fixture(&["--require-file", &format!(".claude/skills/{slug}/SKILL.md")]);
    let (skill_dir, cwd) = setup(tmp.path(), &evals_with_setup(json!({ "command": command })));

    let stderr = run_fails(&cwd, &skill_dir);

    assert!(
        stderr.contains("failed in eval 'e1', without_skill"),
        "{stderr}"
    );
    let record = record(&cwd);
    let recorded = record["envs"].as_array().unwrap();
    assert_eq!(recorded.len(), 2, "{record}");
    assert_eq!(recorded[0]["condition"], "with_skill");
    assert_eq!(recorded[0]["setup"]["passed"], true);
    assert_eq!(recorded[1]["condition"], "without_skill");
    assert_eq!(recorded[1]["setup"]["passed"], false);
}

#[test]
fn a_setup_timeout_stops_run() {
    let tmp = tempfile::TempDir::new().unwrap();
    let command = fixture(&["--sleep-ms", "5000"]);
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with_setup(json!({ "command": command, "timeout_seconds": 1 })),
    );

    let stderr = run_fails(&cwd, &skill_dir);

    assert!(stderr.contains("timed out after 1s"), "{stderr}");
    let record = record(&cwd);
    let run = &record["envs"][0]["setup"];
    assert_eq!(run["timed_out"], true);
    assert!(run["exit_code"].is_null());
    assert!(
        run["duration_ms"].as_u64().unwrap() < 4_500,
        "the command was not killed at its timeout: {run}"
    );
}

#[test]
fn a_setup_that_cannot_be_started_stops_run() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &evals_with_setup(json!({ "command": "true" })));

    let output = run_cmd(&cwd, &skill_dir)
        .env("EVAL_MAGIC_SH", "/nonexistent/sh")
        .assert()
        .failure()
        .get_output()
        .clone();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("could not be run"), "{stderr}");
    assert!(
        !stderr.contains("last output:"),
        "a command that never started printed nothing: {stderr}"
    );
    let record = record(&cwd);
    let run = &record["envs"][0]["setup"];
    assert!(run["error"].is_string(), "{run}");
    assert!(run["exit_code"].is_null());
}

#[test]
fn a_setup_that_enables_git_hooks_does_not_leave_them_enabled() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with_setup(json!({ "command": "git config core.hooksPath .husky" })),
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
fn files_a_setup_leaves_behind_are_the_start_state_not_the_agents_change() {
    let tmp = tempfile::TempDir::new().unwrap();
    let command = fixture(&["--write", "deps.lock", "--text", "locked"]);
    let (skill_dir, cwd) = setup(tmp.path(), &evals_with_setup(json!({ "command": command })));

    run_ok(&cwd, &skill_dir);

    for env in envs(&cwd) {
        let baseline = git_stdout(&env, &["ls-tree", "-r", "--name-only", BASELINE_REF]);
        let head = git_stdout(&env, &["ls-tree", "-r", "--name-only", "HEAD"]);
        assert!(
            baseline.lines().any(|name| name == "deps.lock"),
            "{baseline}"
        );
        assert!(!head.lines().any(|name| name == "deps.lock"), "{head}");
        assert_eq!(
            git_stdout(&env, &["status", "--porcelain"]).trim(),
            "?? deps.lock"
        );
        assert_eq!(rev(&env, &format!("{BASELINE_REF}^")), rev(&env, "HEAD"));
    }
}

#[test]
fn a_setup_that_stages_a_change_leaves_it_staged_and_captured() {
    let tmp = tempfile::TempDir::new().unwrap();
    let command = format!(
        "{} && git add staged.txt",
        fixture(&["--write", "staged.txt", "--text", "x"])
    );
    let (skill_dir, cwd) = setup(tmp.path(), &evals_with_setup(json!({ "command": command })));

    run_ok(&cwd, &skill_dir);

    for env in envs(&cwd) {
        assert_eq!(
            git_stdout(&env, &["status", "--porcelain"]).trim_end(),
            "A  staged.txt"
        );
        let baseline = git_stdout(&env, &["ls-tree", "-r", "--name-only", BASELINE_REF]);
        assert!(
            baseline.lines().any(|name| name == "staged.txt"),
            "{baseline}"
        );
    }
}

#[test]
fn a_setup_that_commits_leaves_the_baseline_ref_at_head() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(
        tmp.path(),
        &evals_with_setup(json!({ "command": "git commit --allow-empty -q -m prep" })),
    );

    run_ok(&cwd, &skill_dir);

    for env in envs(&cwd) {
        assert_eq!(
            git_stdout(&env, &["log", "-1", "--format=%s"]).trim(),
            "prep"
        );
        assert_eq!(rev(&env, BASELINE_REF), rev(&env, "HEAD"));
        let unreachable = git_stdout(
            &env,
            &[
                "for-each-ref",
                &format!("--no-merged={BASELINE_REF}"),
                "refs/heads",
            ],
        );
        assert_eq!(unreachable.trim(), "", "a branch the baseline cannot reach");
    }
}

#[test]
fn setup_sees_the_environment_root_and_the_evals_directory() {
    let tmp = tempfile::TempDir::new().unwrap();
    let command = fixture(&[
        "--echo-env",
        "EVAL_MAGIC_EVALS_DIR",
        "--write",
        "evals-dir.txt",
    ]);
    let (skill_dir, cwd) = setup(tmp.path(), &evals_with_setup(json!({ "command": command })));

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
fn a_config_default_setup_applies_and_a_per_eval_setup_replaces_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("appended.txt");
    let evals = json!({
        "skill_name": "mr-review",
        "setup": { "command": append_to(&log, "default") },
        "evals": [
            { "id": "e1", "prompt": "p", "expected_output": "o" },
            {
                "id": "e2", "prompt": "p", "expected_output": "o",
                "setup": { "command": append_to(&log, "override") }
            },
        ],
    })
    .to_string();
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
                entry["setup"]["command"]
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
fn a_guarded_run_counts_the_setup_timeout_in_the_guard_lifetime() {
    let tmp = tempfile::TempDir::new().unwrap();
    let ok = fixture(&["--text", "ok"]);
    let evals = evals_with_fields(
        json!({}),
        json!({
            "setup": { "command": ok.clone(), "timeout_seconds": 200 },
            "baseline_check": { "command": ok, "timeout_seconds": 100 },
        }),
    );
    let (skill_dir, cwd) = setup(tmp.path(), &evals);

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
            (SIX_HOURS + 590..=SIX_HOURS + 615).contains(&lifetime),
            "two environments at 300s each extend the default lifetime by 600s, got {lifetime}"
        );
    }
}
