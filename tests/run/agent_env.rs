//! Cross-harness eval-agent environment configuration and provenance.

use std::fs;
use std::path::Path;

use predicates::prelude::PredicateBooleanExt;

use crate::helpers::{
    DEFAULT_EVALS, fixture, iteration_dir, read_json, read_str, set_dispatch_exec_template, setup,
    skill_eval,
};

/// Stands in for `claude -p` with a command that records the
/// `ENABLE_CLAUDEAI_MCP_SERVERS` value it was spawned with.
fn record_claudeai_env(cwd: &Path, record: &Path) {
    // Besides recording the variable, the stub leaves a stream-json `result`
    // event where the real command's stream goes, so the task's transcript
    // parses. claude-code declares [plan_mode], so the template keeps its
    // `{mode_args}` slot; the `:` builtin ignores the words it expands to.
    let template = format!(
        "{} && {} > <outputs_dir>/claude-events.jsonl && : {{mode_args}}",
        fixture(&[
            "--echo-env",
            "ENABLE_CLAUDEAI_MCP_SERVERS",
            "--write",
            record.to_str().unwrap(),
        ]),
        fixture(&[
            "--text",
            r#"{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\"}"#,
            "--newline",
        ]),
    );
    set_dispatch_exec_template(cwd, &template);
}

#[test]
fn claude_code_agent_dispatch_disables_claudeai_connectors() {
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
            "--harness",
            "claude-code",
            "--no-guard",
        ])
        .assert()
        .success();
    let record = tmp.path().join("agent-claudeai-env.txt");
    record_claudeai_env(&cwd, &record);

    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--skill-dir"])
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

    assert_eq!(fs::read_to_string(&record).unwrap(), "false");
}

#[test]
fn agent_env_flag_overrides_the_claude_code_claudeai_default() {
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
            "--harness",
            "claude-code",
            "--no-guard",
            "--agent-env",
            "ENABLE_CLAUDEAI_MCP_SERVERS=true",
        ])
        .assert()
        .success();
    let record = tmp.path().join("agent-claudeai-env.txt");
    record_claudeai_env(&cwd, &record);

    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--skill-dir"])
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

    assert_eq!(fs::read_to_string(&record).unwrap(), "true");
    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    assert_eq!(dispatch["agent_env"]["ENABLE_CLAUDEAI_MCP_SERVERS"], "true");
    assert_eq!(
        dispatch["capture_capabilities"]["initial"]["profile"],
        "unverified-override"
    );
    assert!(dispatch["capture_capabilities"]["initial"]["claude_roster"].is_null());
}

#[test]
fn descriptor_defaults_and_cli_overrides_are_recorded_and_rendered() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let descriptor_dir = cwd.join(".eval-magic").join("harnesses");
    fs::create_dir_all(&descriptor_dir).unwrap();
    fs::write(
        descriptor_dir.join("claude-code.toml"),
        "label = \"claude-code\"\n\n[dispatch.env]\nTZ = \"UTC\"\nMODE = \"descriptor\"\n",
    )
    .unwrap();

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
            "--no-guard",
            "--agent-env",
            "MODE=cli",
            "--agent-env",
            "EMPTY=",
        ])
        .assert()
        .success();

    let iteration = iteration_dir(&cwd);
    // The claude-code built-in contributes ENABLE_CLAUDEAI_MCP_SERVERS; the
    // local descriptor layers its keys on top of it.
    let expected = serde_json::json!({
        "ENABLE_CLAUDEAI_MCP_SERVERS": "false",
        "EMPTY": "",
        "MODE": "cli",
        "TZ": "UTC"
    });
    assert_eq!(
        read_json(&iteration.join("conditions.json"))["agent_env"],
        expected
    );
    assert_eq!(
        read_json(&iteration.join("dispatch.json"))["agent_env"],
        expected
    );

    // The environment travels in the dispatch envelope, not in pasted `export`
    // lines: the runner applies it per task when it spawns the harness, so
    // neither the manifest nor the runbook restates it.
    let runbook = read_str(&iteration.join("RUNBOOK.md"));
    assert!(!runbook.contains("export TZ=UTC"), "{runbook}");
}

#[test]
fn cli_agent_environment_renders_for_every_builtin_harness() {
    let tmp = tempfile::TempDir::new().unwrap();
    for harness in ["antigravity", "claude-code", "cline", "codex", "opencode"] {
        let root = tmp.path().join(harness);
        let (skill_dir, cwd) = setup(&root, DEFAULT_EVALS);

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
                harness,
                "--no-guard",
                "--agent-env",
                "TZ=UTC",
            ])
            .assert()
            .success();

        // Recorded once, in the envelope the runner dispatches from, for every
        // built-in harness.
        let envelope = read_json(&iteration_dir(&cwd).join("dispatch.json"));
        assert_eq!(envelope["agent_env"]["TZ"], "UTC", "{harness}: {envelope}");
    }
}

#[test]
fn invalid_agent_environment_fails_before_creating_a_workspace() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--agent-env", "GIT_DIR=/outside"])
        .assert()
        .failure()
        .stderr(
            predicates::str::contains("GIT_DIR").and(predicates::str::contains("task repository")),
        );

    assert!(!cwd.join(".eval-magic").join("mr-review").exists());
}

#[test]
fn dispatch_task_revalidates_persisted_agent_environment() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{
      "skill_name": "mr-review",
      "evals": [{
        "id": "clarify",
        "prompt": "Fix the date.",
        "expected_output": "asks before editing",
        "turns": [{ "prompt": "It is date-only.", "deliver_when": "always" }]
      }]
    }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    let dispatch_path = iteration_dir(&cwd).join("dispatch.json");
    let mut dispatch = read_json(&dispatch_path);
    dispatch["agent_env"] = serde_json::json!({ "BAD-NAME": "value" });
    fs::write(
        &dispatch_path,
        format!("{}\n", serde_json::to_string_pretty(&dispatch).unwrap()),
    )
    .unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
            "--task-index",
            "0",
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains("BAD-NAME"));
}
