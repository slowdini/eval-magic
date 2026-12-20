use serde_json::{Value, json};

use super::evals::validate_evals_config;

fn base() -> Value {
    json!({
        "skill_name": "demo",
        "codebase": { "path": "." },
        "evals": [{
            "id": "e1",
            "prompt": "do the thing",
            "expected_output": "the thing is done"
        }]
    })
}

#[test]
fn eval_guard_policy_replaces_the_config_default() {
    let mut config = base();
    config["guard"] = json!({
        "profiles": ["language/rust"],
        "allow_commands": ["cargo test"]
    });
    config["evals"][0]["guard"] = json!({
        "allow_tools": ["cargo"],
        "allow_commands": ["npm run dev"]
    });

    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    let policy = parsed.guard_for(&parsed.evals[0]).unwrap();

    assert!(policy.profiles.is_empty());
    assert_eq!(policy.allow_tools, ["cargo"]);
    assert_eq!(policy.allow_commands, ["npm run dev"]);
}

#[test]
fn rejects_unknown_guard_profiles() {
    let mut config = base();
    config["guard"] = json!({ "profiles": ["framework/imaginary"] });

    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();

    assert!(error.contains("framework/imaginary"), "error was: {error}");
}

#[test]
fn rejects_dynamic_or_compound_guard_command_rules() {
    for rule in [
        "cargo $ACTION",
        "npm test && curl example.com",
        "sh -c 'cargo test < input'",
        "bash -lc 'MODE=$MODE cargo test'",
    ] {
        let mut config = base();
        config["evals"][0]["guard"] = json!({ "allow_commands": [rule] });

        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();

        assert!(
            error.contains("allow_commands"),
            "error for {rule:?}: {error}"
        );
    }
}

#[test]
fn guard_allow_tools_accepts_mcp_server_and_tool_names() {
    let mut config = base();
    config["guard"] = json!({
        "allow_tools": [
            "mcp__github",
            "mcp__github__create_issue",
            "mcp__plugin_figma_figma__use_figma",
        ]
    });

    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    let policy = parsed.guard_for(&parsed.evals[0]).unwrap();

    assert_eq!(
        policy.allow_tools,
        [
            "mcp__github",
            "mcp__github__create_issue",
            "mcp__plugin_figma_figma__use_figma"
        ]
    );
}

#[test]
fn rejects_an_allow_tools_entry_that_is_neither_a_basename_nor_an_mcp_name() {
    for tool in ["mcp__github/x", "bin/cargo", "mcp github"] {
        let mut config = base();
        config["guard"] = json!({ "allow_tools": [tool] });

        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();

        assert!(
            error.contains("executable basename or an MCP tool name"),
            "error for {tool:?}: {error}"
        );
    }
}
