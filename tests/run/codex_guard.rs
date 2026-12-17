//! Codex guard arguments across eval-agent and judge dispatch.

use crate::helpers::*;

/// A guarded eval agent receives the hook-trust bypass for the staged hook. A judge
/// runs in its own scratch directory outside guarded task envs and must not inherit it. The runner applies the
/// distinction when it spawns, so what is checkable from the artifacts is the
/// command the manifest says it will spawn. The judge half is pinned in
/// `tests/run/judges.rs`.
#[test]
fn a_guarded_eval_dispatch_keeps_the_hook_bypass() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let output = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--harness", "codex", "--guard"])
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&output.get_output().stdout);
    for expected in [
        "guard: staging requested for Codex (--no-guard to opt out)",
        "🛡 Write guard staged: a PreToolUse hook is staged in .codex/hooks.json",
        "Codex hook loading and enforcement are unverified.",
    ] {
        assert!(stdout.contains(expected), "{stdout}");
    }
    let conditions = read_json(&iteration_dir(&cwd).join("conditions.json"));
    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    assert_eq!(conditions["guard_armed"], true);
    assert_eq!(dispatch["guard"], true);
    for task in dispatch["tasks"].as_array().unwrap() {
        let root = std::path::Path::new(task["eval_root"].as_str().unwrap());
        assert!(root.join(".codex/hooks.json").is_file(), "{root:?}");
    }

    let manifest = read_str(&iteration_dir(&cwd).join("dispatch-manifest.md"));
    assert!(
        manifest.contains("--dangerously-bypass-hook-trust"),
        "guarded eval agents must trust their staged hook: {manifest}"
    );

    // The runbook is harness-agnostic now — it names runner commands, so no
    // harness flag of either kind appears in it.
    let runbook = read_str(&iteration_dir(&cwd).join("RUNBOOK.md"));
    assert!(
        !runbook.contains("--dangerously-bypass-hook-trust"),
        "{runbook}"
    );
}

#[test]
fn codex_guard_dry_run_projects_staging_without_writing_hooks() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let ws = tmp.path().join("ws");
    let output = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "codex",
            "--guard",
            "--dry-run",
            "--workspace-dir",
        ])
        .arg(&ws)
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&output.get_output().stdout);
    assert!(
        stdout.contains("guard: would stage for Codex (--no-guard to opt out)"),
        "{stdout}"
    );
    assert!(!stdout.contains("Write guard staged"));
    assert!(!ws.exists());
}

const WARNING: &str = "⚠ This Codex plan was prepared with the write guard. Hook loading and enforcement are unverified. An empty guard denial log is inconclusive. See `eval-magic docs guard`.";
const JUDGED: &str = r#"{"skill_name":"mr-review","evals":[{"id":"e1","prompt":"Review the MR.","expected_output":"a review","assertions":[{"id":"clear","type":"llm_judge","rubric":"Was it clear?"}]}]}"#;

fn install_events(cwd: &std::path::Path) {
    let event = r#"{\"type\":\"item.completed\",\"item\":{\"id\":\"m1\",\"type\":\"agent_message\",\"text\":\"Done.\"}}"#;
    let command = format!(
        "{} > <outputs_dir>/codex-events.jsonl && : <eval-root> <dispatch_prompt_path>",
        fixture(&["--text", event])
    );
    set_dispatch_exec_template(cwd, &command);
}

fn dispatch(
    cwd: &std::path::Path,
    skill_dir: &std::path::Path,
    extra: &[&str],
) -> assert_cmd::assert::Assert {
    skill_eval()
        .current_dir(cwd)
        .args(["dispatch", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
        ])
        .args(extra)
        .assert()
        .success()
}

#[test]
fn codex_guard_dispatch_reports_unverified_once_for_the_selected_batch() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), JUDGED);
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
            "codex",
            "--guard",
        ])
        .assert()
        .success();
    install_events(&cwd);
    let first = dispatch(&cwd, &skill_dir, &[]);
    let stdout = String::from_utf8_lossy(&first.get_output().stdout);
    assert!(stdout.contains("2 completed"), "{stdout}");
    let stderr = String::from_utf8_lossy(&first.get_output().stderr);
    assert_eq!(stderr.matches(WARNING).count(), 1, "{stderr}");
    let cached = dispatch(&cwd, &skill_dir, &[]);
    assert!(String::from_utf8_lossy(&cached.get_output().stdout).contains("2 skipped"));
    assert_eq!(
        String::from_utf8_lossy(&cached.get_output().stderr)
            .matches(WARNING)
            .count(),
        1
    );
    let empty = dispatch(&cwd, &skill_dir, &["--skip", "e1"]);
    assert_eq!(
        String::from_utf8_lossy(&empty.get_output().stderr)
            .matches(WARNING)
            .count(),
        0
    );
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
            "codex",
        ])
        .assert()
        .success();
    let tasks = read_json(&iteration_dir(&cwd).join("judge-tasks.json"));
    assert!(!tasks["tasks"].as_array().unwrap().is_empty());
    let judge = format!(
        "{} && : <eval-root> <dispatch_prompt_path> <outputs_dir>",
        fixture(&[
            "--text",
            r#"{\"passed\":true,\"evidence\":\"stub\",\"confidence\":0.8}"#,
            "--write",
            "verdict.json"
        ])
    );
    set_dispatch_field(&cwd, "judge_exec_template", &judge);
    let result = dispatch(&cwd, &skill_dir, &["--judges"]);
    assert!(!String::from_utf8_lossy(&result.get_output().stderr).contains(WARNING));
}

#[test]
fn codex_guard_dispatch_stays_quiet_for_unguarded_plans() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--harness", "codex", "--no-guard"])
        .assert()
        .success();
    install_events(&cwd);
    let result = dispatch(&cwd, &skill_dir, &[]);
    assert!(!String::from_utf8_lossy(&result.get_output().stderr).contains(WARNING));
}
