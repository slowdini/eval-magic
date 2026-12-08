//! Arbiter tests for the native tools the guard checks beyond writes and
//! shell commands: MCP tools and worktree-entering tools.

use super::*;
use crate::sandbox::now_ms;
use serde_json::json;

fn decide_now(tool: &str, input: Value, m: Option<&GuardMarker>) -> GuardDecision {
    decide(tool, &input, m, now_ms())
}

/// A marker rooted at one task env whose policy carries only `allow_tools`.
fn marker_allowing(allow_tools: &[&str]) -> GuardMarker {
    serde_json::from_value(json!({
        "active": true,
        "allowedRoots": ["/work/.eval-magic/task"],
        "guardPolicy": { "allow_tools": allow_tools },
    }))
    .unwrap()
}

fn native_call(tool: &str, input: Value, marker: &GuardMarker, cwd: &str) -> GuardEvaluation {
    decide_with_cwd(tool, &input, Some(marker), now_ms(), Path::new(cwd))
}

#[test]
fn an_mcp_tool_is_denied_without_an_allowance() {
    let evaluation = native_call(
        "mcp__github__create_issue",
        json!({ "title": "x" }),
        &marker_allowing(&[]),
        "/work/.eval-magic/task",
    );

    assert!(!evaluation.decision.allow);
    assert_eq!(
        evaluation.decision.reason.as_deref(),
        Some(
            "eval guard: blocked mcp__github__create_issue (MCP tools are not permitted in \
             this environment)"
        )
    );
    assert!(evaluation.resolved_targets.is_empty());
}

#[test]
fn an_mcp_allowance_names_one_tool_or_a_whole_server_on_the_double_underscore_boundary() {
    let allowed = |allow: &[&str], tool: &str| {
        native_call(
            tool,
            json!({}),
            &marker_allowing(allow),
            "/work/.eval-magic/task",
        )
        .decision
        .allow
    };

    assert!(allowed(&["mcp__github"], "mcp__github__create_issue"));
    assert!(allowed(&["mcp__github"], "mcp__github__list_issues"));
    assert!(allowed(
        &["mcp__github__create_issue"],
        "mcp__github__create_issue"
    ));
    assert!(!allowed(
        &["mcp__github__create_issue"],
        "mcp__github__list_issues"
    ));
    assert!(!allowed(&["mcp__git"], "mcp__github__create_issue"));
    assert!(!allowed(&["mcp__github"], "mcp__githubx__create_issue"));
    assert!(allowed(
        &["mcp__plugin_figma_figma"],
        "mcp__plugin_figma_figma__use_figma"
    ));
    assert!(!allowed(&["cargo", "npm"], "mcp__github__create_issue"));
}

#[test]
fn a_disarmed_guard_leaves_mcp_and_worktree_tools_alone() {
    assert!(decide_now("mcp__github__create_issue", json!({}), None).allow);
    assert!(decide_now("EnterWorktree", json!({ "path": "/etc/wt" }), None).allow);
}

#[test]
fn enter_worktree_without_a_path_is_allowed() {
    let marker = marker_allowing(&[]);
    for input in [json!({}), json!({ "name": "feature-x" })] {
        let evaluation = native_call("EnterWorktree", input, &marker, "/work/.eval-magic/task");
        assert!(
            evaluation.decision.allow,
            "{:?}",
            evaluation.decision.reason
        );
    }
}

#[test]
fn enter_worktree_path_outside_the_env_is_denied_with_its_resolved_target() {
    let evaluation = native_call(
        "EnterWorktree",
        json!({ "path": "/etc/wt" }),
        &marker_allowing(&[]),
        "/work/.eval-magic/task",
    );

    assert_eq!(
        evaluation.decision.reason.as_deref(),
        Some(
            "eval guard: EnterWorktree path /etc/wt is outside the eval sandbox \
             (allowed: /work/.eval-magic/task)"
        )
    );
    assert_eq!(evaluation.resolved_targets, vec!["/etc/wt".to_string()]);
}

#[test]
fn enter_worktree_resolves_a_relative_path_from_the_payload_cwd() {
    let marker = marker_allowing(&[]);
    let inside = native_call(
        "EnterWorktree",
        json!({ "path": "wt" }),
        &marker,
        "/work/.eval-magic/task/sub",
    );
    assert!(inside.decision.allow);
    let outside = native_call(
        "EnterWorktree",
        json!({ "path": "wt" }),
        &marker,
        "/elsewhere",
    );
    assert!(!outside.decision.allow);
    assert_eq!(outside.resolved_targets, vec!["/elsewhere/wt".to_string()]);
}

/// The worktree policy is decided once: the shell route and the native tool
/// give the same answer for the same location.
#[test]
fn enter_worktree_and_git_worktree_add_agree_on_every_location() {
    let marker = marker_allowing(&[]);
    let cwd = "/work/.eval-magic/task";
    for (location, inside) in [
        ("/work/.eval-magic/task/.claude/worktrees/x", true),
        ("wt-x", true),
        ("./wt-x", true),
        ("/work/.eval-magic/wt", false),
        ("/work/.eval-magic/task/../wt", false),
        ("/work/.eval-magic/task-evil/wt", false),
        ("/etc/wt", false),
        ("../wt", false),
    ] {
        let native = native_call("EnterWorktree", json!({ "path": location }), &marker, cwd)
            .decision
            .allow;
        let shell = native_call(
            "Bash",
            json!({ "command": format!("git worktree add {location}") }),
            &marker,
            cwd,
        )
        .decision
        .allow;
        assert_eq!(native, inside, "EnterWorktree {location}");
        assert_eq!(shell, inside, "git worktree add {location}");
    }
}

/// Needs the shell scanner to read `( … )`, `$( … )` and `-lc` wrappers.
/// If this fails on a fresh branch, the `fix/350-guard-subshell-parsing`
/// change is not on the base.
#[test]
fn a_worktree_add_hidden_in_a_group_substitution_or_login_shell_is_denied() {
    let marker = marker_allowing(&[]);
    for command in [
        "(git worktree add /tmp/wt)",
        "echo $(git worktree add /tmp/wt)",
        "bash -lc \"git worktree add /tmp/wt\"",
    ] {
        let evaluation = native_call(
            "Bash",
            json!({ "command": command }),
            &marker,
            "/work/.eval-magic/task",
        );
        assert!(!evaluation.decision.allow, "{command}");
    }
}

#[test]
fn other_native_tools_are_not_path_checked_or_blocked() {
    let marker = marker_allowing(&[]);
    for tool in [
        "ExitWorktree",
        "Agent",
        "ListMcpResourcesTool",
        "ReadMcpResourceTool",
    ] {
        let evaluation = native_call(
            tool,
            json!({ "path": "/etc/x" }),
            &marker,
            "/work/.eval-magic/task",
        );
        assert!(evaluation.decision.allow, "{tool}");
    }
}
