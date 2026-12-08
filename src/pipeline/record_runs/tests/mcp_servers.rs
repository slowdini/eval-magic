//! `record-runs` MCP evidence: the servers a Claude Code dispatch showed reach
//! `session-surface.json`, and only servers an agent could call are counted for
//! the warning.

use super::*;

/// A one-task iteration plus a second task so a test can compare an arm that
/// showed servers with one that showed none.
fn two_arm_iteration(iter: &Path) -> Vec<TaskPaths> {
    write_iteration(
        iter,
        &[
            FixtureTask {
                eval_id: "tz-bug",
                condition: "with_skill",
            },
            FixtureTask {
                eval_id: "tz-bug",
                condition: "without_skill",
            },
        ],
    )
}

fn init_event(mcp_servers: Value) -> Value {
    json!({"type": "system", "subtype": "init", "session_id": "s1",
           "skills": [], "plugins": [], "mcp_servers": mcp_servers})
}

fn result_event() -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false, "result": "done",
           "duration_ms": 30_000,
           "usage": {"input_tokens": 100, "output_tokens": 20,
                     "cache_creation_input_tokens": 0, "cache_read_input_tokens": 5}})
}

fn notion() -> Value {
    json!({"name": "claude.ai Notion", "status": "connected", "source": "claudeai"})
}

fn context7() -> Value {
    json!({"name": "plugin:context7:context7", "status": "connected", "source": "plugin"})
}

fn posthog() -> Value {
    json!({"name": "claude.ai PostHog", "status": "needs-auth", "source": "claudeai"})
}

fn langfuse() -> Value {
    json!({"name": "claude.ai langfuse (2)", "status": "pending", "source": "claudeai"})
}

fn commands_changed() -> Value {
    json!({"type": "system", "subtype": "commands_changed", "uuid": "u1", "session_id": "s1",
           "written_at": "2026-12-05T00:00:00.000Z",
           "commands": [
               {"name": "mcp", "description": "Manage MCP servers", "argumentHint": "", "builtin": true},
               {"name": "mcp__claude_ai_Notion__make-this-a-notion-page", "description": "x", "argumentHint": ""},
               {"name": "mcp__claude_ai_langfuse_2__summarize", "description": "x", "argumentHint": ""},
               {"name": "mcp__claude_ai_Figma__create_design_system_rules", "description": "x", "argumentHint": ""}]})
}

fn write_claude_capture(outputs_dir: &Path, lines: &[Value]) {
    write_transcript_file(outputs_dir, "claude-events.jsonl", jsonl(lines));
}

fn read_surface_report(iteration_dir: &Path) -> Value {
    let raw = fs::read_to_string(iteration_dir.join("session-surface.json")).unwrap();
    serde_json::from_str(&raw).unwrap()
}

/// The round-1 surface of the task recorded for `condition`.
fn round_one_surface(report: &Value, condition: &str) -> Value {
    report["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["condition"] == condition)
        .unwrap()["rounds"][0]["surface"]
        .clone()
}

#[test]
fn records_the_mcp_servers_a_claude_dispatch_reported_and_counts_the_callable_ones() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = two_arm_iteration(&iter);
    write_claude_capture(
        &paths[0].outputs_dir,
        &[
            init_event(json!([notion(), context7(), posthog(), langfuse()])),
            result_event(),
        ],
    );
    write_claude_capture(
        &paths[1].outputs_dir,
        &[init_event(json!([])), result_event()],
    );

    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();

    let report = read_surface_report(&iter);
    let with_skill = round_one_surface(&report, "with_skill");
    assert_eq!(
        with_skill["mcp_servers"],
        json!([
            {"name": "claude.ai Notion", "status": "connected", "source": "claudeai",
             "evidence": "init"},
            {"name": "plugin:context7:context7", "status": "connected", "source": "plugin",
             "evidence": "init"},
            {"name": "claude.ai PostHog", "status": "needs-auth", "source": "claudeai",
             "evidence": "init"},
            {"name": "claude.ai langfuse (2)", "status": "pending", "source": "claudeai",
             "evidence": "init"},
        ])
    );
    let without_skill = round_one_surface(&report, "without_skill");
    assert!(
        without_skill.get("mcp_servers").is_none(),
        "an empty roster is omitted, not written as []: {without_skill}"
    );

    assert_eq!(result.dispatches_with_mcp_servers, 1);
    // Byte-wise ascending, so `N` sorts before `l`; the `needs-auth` PostHog
    // server is recorded above but never counted.
    assert_eq!(
        result.mcp_server_names,
        [
            "claude.ai Notion",
            "claude.ai langfuse (2)",
            "plugin:context7:context7"
        ]
    );
    assert!(result.mcp_server_warning().is_some());
}

#[test]
fn commands_changed_prompts_flag_a_dispatch_whose_init_listed_none() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "tz-bug",
            condition: "with_skill",
        }],
    );
    write_claude_capture(
        &paths[0].outputs_dir,
        &[init_event(json!([])), commands_changed(), result_event()],
    );

    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();

    assert_eq!(result.dispatches_with_mcp_servers, 1);
    assert_eq!(
        result.mcp_server_names,
        [
            "claude_ai_Figma",
            "claude_ai_Notion",
            "claude_ai_langfuse_2"
        ]
    );
    let surface = round_one_surface(&read_surface_report(&iter), "with_skill");
    assert_eq!(
        surface["mcp_servers"][0],
        json!({"name": "claude_ai_Figma", "evidence": "commands_changed"})
    );
}

#[test]
fn a_dispatch_with_only_unusable_servers_is_recorded_but_not_flagged() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "tz-bug",
            condition: "with_skill",
        }],
    );
    write_claude_capture(
        &paths[0].outputs_dir,
        &[init_event(json!([posthog()])), result_event()],
    );

    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();

    let surface = round_one_surface(&read_surface_report(&iter), "with_skill");
    assert_eq!(surface["mcp_servers"][0]["name"], "claude.ai PostHog");
    assert_eq!(result.dispatches_with_mcp_servers, 0);
    assert!(result.mcp_server_names.is_empty());
    assert_eq!(result.mcp_server_warning(), None);
}

#[test]
fn a_harness_that_cannot_report_a_surface_writes_no_file_and_flags_nothing() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "tz-bug",
            condition: "with_skill",
        }],
    );
    write_codex_events(&paths[0].outputs_dir, "done");

    let result = record_runs(&iter, 1, Harness::resolve("codex").unwrap(), false).unwrap();

    assert!(!iter.join("session-surface.json").exists());
    assert_eq!(result.dispatches_with_mcp_servers, 0);
    assert!(result.mcp_server_names.is_empty());
    assert_eq!(result.mcp_server_warning(), None);
}
