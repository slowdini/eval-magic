//! End-to-end guard-policy resolution and artifact freezing.

use std::fs;

use crate::helpers::*;

#[test]
fn automatic_profiles_compose_and_are_frozen_into_dispatch_and_marker() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{
      "skill_name": "mr-review",
      "evals": [{
        "id": "e1",
        "prompt": "build the app",
        "expected_output": "built",
        "files": ["frontend/package.json", "backend/pyproject.toml"]
      }]
    }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let eval_dir = skill_dir.join("mr-review/evals");
    fs::create_dir_all(eval_dir.join("frontend")).unwrap();
    fs::write(
        eval_dir.join("frontend/package.json"),
        r#"{"dependencies":{"next":"15.0.0"}}"#,
    )
    .unwrap();
    fs::create_dir_all(eval_dir.join("backend")).unwrap();
    fs::write(eval_dir.join("backend/pyproject.toml"), "").unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--guard"])
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let policy = &dispatch["tasks"][0]["guard_policy"];
    assert_eq!(
        policy["profiles"],
        serde_json::json!(["framework/nextjs", "language/javascript", "language/python"])
    );
    assert!(
        policy["allow_commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|command| command == "npm run dev")
    );
    assert!(
        policy["allow_commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|command| command == "python -m pytest")
    );
    // No packaged profile claims `npx` or `bunx`, so neither is restricted.
    assert!(
        !policy["allow_commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|command| {
                let command = command.as_str().unwrap();
                command.starts_with("npx ") || command.starts_with("bunx ")
            })
    );

    let marker = read_json(
        &cli_env_dir(&cwd, "g1", "with_skill").join(".claude/skills/.slow-powers-eval-guard.json"),
    );
    assert_eq!(marker["guardPolicy"], *policy);
}

#[test]
fn per_eval_guard_replaces_the_default_and_disables_detection() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{
      "skill_name": "mr-review",
      "guard": { "profiles": ["language/rust"] },
      "evals": [{
        "id": "e1",
        "prompt": "serve the app",
        "expected_output": "served",
        "files": ["package.json"],
        "guard": { "allow_commands": ["npm run dev"] }
      }]
    }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    fs::write(
        skill_dir.join("mr-review/evals/package.json"),
        r#"{"dependencies":{"next":"15.0.0"}}"#,
    )
    .unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let policy = &dispatch["tasks"][0]["guard_policy"];
    assert_eq!(
        policy,
        &serde_json::json!({ "allow_commands": ["npm run dev"] })
    );
}

/// Issue #297: the pinned default fixture (Vite + React, no `next` dependency)
/// must detect `language/javascript` alone, and the frozen policy must allow
/// the lifecycle scripts a browser check needs.
#[test]
fn a_plain_package_json_detects_language_javascript_with_dev_and_start() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{
      "skill_name": "mr-review",
      "evals": [{
        "id": "e1",
        "prompt": "build the app",
        "expected_output": "built",
        "files": ["package.json"]
      }]
    }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    fs::write(
        skill_dir.join("mr-review/evals/package.json"),
        r#"{"dependencies":{"vite":"5.0.0","react":"18.0.0"}}"#,
    )
    .unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--guard"])
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let policy = &dispatch["tasks"][0]["guard_policy"];
    assert_eq!(
        policy["profiles"],
        serde_json::json!(["language/javascript"])
    );
    let commands: Vec<&str> = policy["allow_commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|command| command.as_str())
        .collect();
    assert!(commands.contains(&"npm run dev"), "{commands:?}");
    assert!(commands.contains(&"npm run start"), "{commands:?}");
    for command in ["npm run", "npm exec", "npm ls", "npm view", "npm pkg get"] {
        assert!(commands.contains(&command), "{command}: {commands:?}");
    }
    assert!(!commands.contains(&"npx next dev"), "{commands:?}");
}

/// A claude-code run hooks the native tools the guard checks, and an MCP
/// allowance authored in `evals.json` reaches the dispatch and the marker.
#[test]
fn a_guarded_claude_run_hooks_native_tools_and_freezes_an_mcp_allowance() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{
      "skill_name": "mr-review",
      "guard": { "allow_tools": ["mcp__github"] },
      "evals": [{
        "id": "e1",
        "prompt": "triage the issue",
        "expected_output": "triaged"
      }]
    }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--guard"])
        .assert()
        .success();

    let env = cli_env_dir(&cwd, "g1", "with_skill");
    let settings = read_json(&env.join(".claude/settings.local.json"));
    let matcher = settings["hooks"]["PreToolUse"][0]["matcher"]
        .as_str()
        .unwrap();
    for token in ["^Bash$", "^EnterWorktree$", "^mcp__"] {
        assert!(matcher.contains(token), "{token} in {matcher}");
    }

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let policy = &dispatch["tasks"][0]["guard_policy"];
    assert_eq!(policy["allow_tools"], serde_json::json!(["mcp__github"]));
    let marker = read_json(&env.join(".claude/skills/.slow-powers-eval-guard.json"));
    assert_eq!(marker["guardPolicy"], *policy);
}

/// A plan-only dry run still rejects an eval's unknown guard profile: the suite is validated
/// while the request resolves, before any directory exists.
#[test]
fn dry_run_rejects_an_unknown_guard_profile() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = r#"{
      "skill_name": "mr-review",
      "evals": [{
        "id": "e1",
        "prompt": "triage the issue",
        "expected_output": "triaged",
        "guard": { "profiles": ["nope/nothing"] }
      }]
    }"#;
    let (skill_dir, cwd) = setup(tmp.path(), evals);
    let ws = tmp.path().join("ws");

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--dry-run"])
        .arg("--workspace-dir")
        .arg(&ws)
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "unknown guard profile \"nope/nothing\"",
        ));

    assert!(!ws.exists());
}
