//! Unit tests for the Claude Code stream-json transcript parser.

use crate::adapters::{McpEvidence, McpServer};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

pub(super) fn write_jsonl(path: &Path, lines: &[Value]) {
    let body = lines
        .iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(path, format!("{body}\n")).unwrap();
}

pub(super) fn usage() -> Value {
    json!({
        "input_tokens": 4932,
        "output_tokens": 139,
        "cache_creation_input_tokens": 8287,
        "cache_read_input_tokens": 33490,
    })
}

#[test]
fn extracts_tool_use_and_result_skipping_non_message_events() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "system", "subtype": "init", "cwd": "/env", "model": "claude-opus-4-8", "tools": ["Bash"]}),
            json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant", "usage": usage(), "content": [
                {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls"}}
            ]}}),
            json!({"type": "rate_limit_event", "rate_limit_info": {}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "a.txt"}
            ]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 5637, "usage": usage()}),
        ],
    );

    let result = super::parse_claude_stream_json(&path).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].name, "Bash");
    assert_eq!(result[0].ordinal, 0);
    assert_eq!(result[0].args, Some(json!({"command": "ls"})));
    assert_eq!(result[0].result, Some(Value::String("a.txt".into())));
}

#[test]
fn result_event_supplies_final_text_duration_and_tokens() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "system", "subtype": "init", "session_id": "session-claude-1"}),
            json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant", "content": [{"type": "text", "text": "working"}]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 5637, "usage": usage()}),
        ],
    );

    let summary = super::parse_claude_stream_json_full(&path).unwrap();
    assert_eq!(summary.session_id.as_deref(), Some("session-claude-1"));
    assert_eq!(
        serde_json::to_value(&summary.events).unwrap(),
        json!([
            {
                "type": "assistant_message",
                "ordinal": 0,
                "text": "working"
            },
            {
                "type": "assistant_message",
                "ordinal": 1,
                "text": "Done"
            }
        ])
    );
    assert_eq!(summary.final_text, Some("Done".into()));
    assert_eq!(summary.duration_ms, Some(5637));
    // 4932 + 139 + 8287 + 33490
    assert_eq!(summary.total_tokens, Some(46848));
}

#[test]
fn skill_tool_use_is_preserved_for_meta_check() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant", "content": [
                {"type": "tool_use", "id": "toolu_s", "name": "Skill", "input": {"command": "slow-powers-eval-mr-review"}}
            ]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "ok", "duration_ms": 10, "usage": usage()}),
        ],
    );
    let result = super::parse_claude_stream_json(&path).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].name, "Skill");
    assert_eq!(
        result[0].args,
        Some(json!({"command": "slow-powers-eval-mr-review"}))
    );
}

#[test]
fn final_text_falls_back_to_last_assistant_text_when_result_is_error() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant", "content": [{"type": "text", "text": "partial work"}]}}),
            json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "result": "Execution error", "duration_ms": 12, "usage": usage()}),
        ],
    );
    let summary = super::parse_claude_stream_json_full(&path).unwrap();
    assert_eq!(summary.final_text, Some("partial work".into()));
}

#[test]
fn skips_malformed_jsonl_lines() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    let good = json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant", "content": [
        {"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "/tmp/x"}}
    ]}});
    let result_line = json!({"type": "result", "is_error": false, "result": "Done", "duration_ms": 1, "usage": usage()});
    let body = format!("{good}\nnot valid json\n{result_line}\n");
    fs::write(&path, body).unwrap();

    let result = super::parse_claude_stream_json(&path).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].name, "Read");
}

#[test]
fn null_duration_and_tokens_when_no_result_event() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "system", "subtype": "init"}),
            json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant", "content": [{"type": "text", "text": "incomplete"}]}}),
        ],
    );
    let summary = super::parse_claude_stream_json_full(&path).unwrap();
    assert_eq!(summary.duration_ms, None);
    assert_eq!(summary.total_tokens, None);
    assert_eq!(summary.usage, None);
    assert_eq!(summary.final_text, Some("incomplete".into()));
}

#[test]
fn permission_denials_carry_tool_refusal_reason_and_sorted_input_keys() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant", "content": [
                {"type": "tool_use", "id": "toolu_ok", "name": "Read", "input": {"file_path": "/env/a.txt"}},
                {"type": "tool_use", "id": "toolu_no", "name": "Bash", "input": {"command": "TZ='America/Los_Angeles' node -e \"1\"", "description": "shifted clock"}}
            ]}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_ok", "content": "contents", "is_error": false},
                {"type": "tool_result", "tool_use_id": "toolu_no", "content": "This command requires approval", "is_error": true}
            ]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 12, "usage": usage(),
            "permission_denials": [
                {"tool_name": "Bash", "tool_use_id": "toolu_no", "tool_input": {"command": "TZ='America/Los_Angeles' node -e \"1\"", "description": "shifted clock"}}
            ]}),
        ],
    );

    let denials = super::parse_claude_permission_denials(&path).unwrap();
    assert_eq!(denials.len(), 1);
    assert_eq!(denials[0].tool, "Bash");
    assert_eq!(
        denials[0].reason.as_deref(),
        Some("This command requires approval")
    );
    assert_eq!(denials[0].input_keys, vec!["command", "description"]);
}

#[test]
fn no_permission_denials_when_the_result_event_reports_none() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant", "content": [
                {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls"}}
            ]}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "a.txt", "is_error": false}
            ]}}),
            // A build that predates the field omits it entirely; an allowed
            // run reports an empty array. Both mean "nothing was refused".
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 12, "usage": usage()}),
        ],
    );
    assert!(
        super::parse_claude_permission_denials(&path)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn no_permission_denials_when_the_run_never_reached_a_result_event() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(&path, &[json!({"type": "system", "subtype": "init"})]);
    assert!(
        super::parse_claude_permission_denials(&path)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_denial_without_a_matching_tool_result_keeps_the_tool_and_drops_the_reason() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 12, "usage": usage(),
            "permission_denials": [
                {"tool_name": "Write", "tool_use_id": "toolu_absent", "tool_input": {"file_path": "/tmp/x", "content": "…"}}
            ]}),
        ],
    );

    let denials = super::parse_claude_permission_denials(&path).unwrap();
    assert_eq!(denials.len(), 1);
    assert_eq!(denials[0].tool, "Write");
    assert_eq!(denials[0].reason, None);
    assert_eq!(denials[0].input_keys, vec!["content", "file_path"]);
}

#[test]
fn a_guard_blocked_call_is_reported_with_the_guard_reason_verbatim() {
    // The eval write guard denies through a PreToolUse hook, which Claude
    // Code reports in `permission_denials` like any other refusal. Keeping
    // the reason verbatim is what lets the pipeline attribute it to the
    // guard instead of double-reporting it.
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_g", "content": "eval guard: Write to /etc/passwd is outside the eval sandbox", "is_error": true}
            ]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 12, "usage": usage(),
            "permission_denials": [
                {"tool_name": "Write", "tool_use_id": "toolu_g", "tool_input": {"file_path": "/etc/passwd"}}
            ]}),
        ],
    );

    let denials = super::parse_claude_permission_denials(&path).unwrap();
    assert_eq!(denials.len(), 1);
    assert_eq!(
        denials[0].reason.as_deref(),
        Some("eval guard: Write to /etc/passwd is outside the eval sandbox")
    );
}

#[test]
fn a_hook_error_wrapped_guard_block_is_reported_with_the_wrapper_stripped() {
    // Claude Code reports a PreToolUse hook's refusal as
    // `PreToolUse:<Tool> hook error: <hook output>`. The wrapper must not
    // hide the guard's own message from attribution, whatever the tool.
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_b", "content": "PreToolUse:Bash hook error: eval guard: blocked Bash (writes outside)", "is_error": true},
                {"type": "tool_result", "tool_use_id": "toolu_w", "content": "PreToolUse:Write hook error: eval guard: Write to /etc/passwd is outside the eval sandbox", "is_error": true},
                {"type": "tool_result", "tool_use_id": "toolu_o", "content": "PreToolUse:Bash hook error: operator hook said no", "is_error": true}
            ]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 12, "usage": usage(),
            "permission_denials": [
                {"tool_name": "Bash", "tool_use_id": "toolu_b", "tool_input": {"command": "x"}},
                {"tool_name": "Write", "tool_use_id": "toolu_w", "tool_input": {"file_path": "/etc/passwd"}},
                {"tool_name": "Bash", "tool_use_id": "toolu_o", "tool_input": {"command": "y"}}
            ]}),
        ],
    );

    let reasons: Vec<Option<String>> = super::parse_claude_permission_denials(&path)
        .unwrap()
        .into_iter()
        .map(|denial| denial.reason)
        .collect();
    assert_eq!(
        reasons,
        vec![
            Some("eval guard: blocked Bash (writes outside)".to_string()),
            Some("eval guard: Write to /etc/passwd is outside the eval sandbox".to_string()),
            // Not the guard's message: kept verbatim so it stays a harness refusal.
            Some("PreToolUse:Bash hook error: operator hook said no".to_string()),
        ]
    );
}

#[test]
fn a_refused_bash_call_records_its_command_and_a_refused_write_records_none() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 12, "usage": usage(),
            "permission_denials": [
                {"tool_name": "Bash", "tool_use_id": "toolu_b", "tool_input": {"command": "TZ=UTC bun run repro.ts", "description": "repro"}},
                {"tool_name": "Write", "tool_use_id": "toolu_w", "tool_input": {"file_path": "/tmp/x", "content": "secret body"}}
            ]}),
        ],
    );

    let denials = super::parse_claude_permission_denials(&path).unwrap();
    assert_eq!(denials.len(), 2);
    assert_eq!(
        denials[0].command.as_deref(),
        Some("TZ=UTC bun run repro.ts")
    );
    assert_eq!(denials[1].command, None);
    assert!(!format!("{:?}", denials[1]).contains("secret body"));
}

#[test]
fn a_long_refused_command_is_cut_to_300_bytes() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    let command = format!("echo {}", "é".repeat(400));
    write_jsonl(
        &path,
        &[
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 12, "usage": usage(),
            "permission_denials": [
                {"tool_name": "Bash", "tool_use_id": "toolu_b", "tool_input": {"command": command}}
            ]}),
        ],
    );

    let denials = super::parse_claude_permission_denials(&path).unwrap();
    let recorded = denials[0]
        .command
        .as_deref()
        .expect("the command is recorded");
    assert!(recorded.len() <= 300, "{} bytes", recorded.len());
    assert!(recorded.ends_with('…'));
    assert!(command.starts_with(recorded.trim_end_matches('…')));
}

#[test]
fn a_hook_error_wrapped_guard_block_keeps_its_command() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_b", "content": "PreToolUse:Bash hook error: eval guard: blocked Bash (writes outside)", "is_error": true}
            ]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 12, "usage": usage(),
            "permission_denials": [
                {"tool_name": "Bash", "tool_use_id": "toolu_b", "tool_input": {"command": "echo hi > /etc/hosts"}}
            ]}),
        ],
    );

    let denials = super::parse_claude_permission_denials(&path).unwrap();
    assert_eq!(denials.len(), 1);
    assert_eq!(denials[0].command.as_deref(), Some("echo hi > /etc/hosts"));
    assert_eq!(
        denials[0].reason.as_deref(),
        Some("eval guard: blocked Bash (writes outside)")
    );
}

/// A capture whose session loaded a plugin, shaped from an observed 2.1.220
/// dispatch: plugin entries are objects, and a plugin's skills are advertised
/// under `<plugin-name>:<skill>`.
fn init_event_with_a_loaded_plugin() -> Value {
    json!({
        "type": "system",
        "subtype": "init",
        "session_id": "session-1",
        "plugins": [
            {"name": "slow-powers", "path": "/cache/slowdini/slow-powers/0.5.2",
             "source": "slow-powers@slowdini", "version": "0.5.2"}
        ],
        "skills": ["mr-review", "slow-powers:hardening-plans", "staged-slug__subject"],
    })
}

#[test]
fn session_surface_reports_loaded_plugins_and_namespaced_plugin_skills() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(&path, &[init_event_with_a_loaded_plugin()]);

    let surface = super::parse_claude_session_surface(&path)
        .unwrap()
        .expect("an init event carrying plugins/skills is evidence");
    assert_eq!(surface.loaded_plugins.len(), 1);
    let plugin = &surface.loaded_plugins[0];
    assert_eq!(plugin.name, "slow-powers");
    // `source` is the enabledPlugins key an operator disables, so it has to
    // survive verbatim for matching against ShadowSource::plugin.
    assert_eq!(plugin.source.as_deref(), Some("slow-powers@slowdini"));
    assert_eq!(plugin.version.as_deref(), Some("0.5.2"));
    assert!(
        surface
            .advertised_skills
            .contains(&"slow-powers:hardening-plans".to_string())
    );
}

#[test]
fn session_surface_distinguishes_an_empty_plugin_list_from_a_missing_report() {
    let dir = TempDir::new().unwrap();

    // An isolated dispatch: the harness reported a surface, and it is empty.
    // That is proof of absence, not absence of proof.
    let isolated = dir.path().join("isolated.jsonl");
    write_jsonl(
        &isolated,
        &[json!({"type": "system", "subtype": "init", "plugins": [], "skills": []})],
    );
    let surface = super::parse_claude_session_surface(&isolated)
        .unwrap()
        .expect("an explicit empty surface is still evidence");
    assert!(surface.loaded_plugins.is_empty());
    assert!(surface.advertised_skills.is_empty());

    // A capture with no init event at all reports nothing knowable.
    let silent = dir.path().join("silent.jsonl");
    write_jsonl(
        &silent,
        &[
            json!({"type": "result", "subtype": "success", "is_error": false,
                     "result": "Done", "duration_ms": 1, "usage": usage()}),
        ],
    );
    assert_eq!(super::parse_claude_session_surface(&silent).unwrap(), None);
}

#[test]
fn session_surface_ignores_a_system_event_that_is_not_init() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    // Observed ordering: a guarded dispatch opens with `hook_started`, so
    // matching on `type == "system"` alone reads the wrong record.
    write_jsonl(
        &path,
        &[
            json!({"type": "system", "subtype": "hook_started", "session_id": "session-1"}),
            json!({"type": "system", "subtype": "hook_response", "session_id": "session-1"}),
            init_event_with_a_loaded_plugin(),
        ],
    );

    let surface = super::parse_claude_session_surface(&path).unwrap().unwrap();
    assert_eq!(surface.loaded_plugins.len(), 1);
}

#[test]
fn session_surface_tolerates_a_plugin_entry_without_a_version_or_source() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[json!({"type": "system", "subtype": "init",
                     "plugins": [{"name": "context7", "path": "/cache/context7/unknown"}],
                     "skills": ["context7:query"]})],
    );

    let surface = super::parse_claude_session_surface(&path).unwrap().unwrap();
    assert_eq!(surface.loaded_plugins.len(), 1);
    assert_eq!(surface.loaded_plugins[0].name, "context7");
    assert_eq!(surface.loaded_plugins[0].source, None);
    assert_eq!(surface.loaded_plugins[0].version, None);
}

#[test]
fn session_surface_is_none_for_an_init_event_carrying_neither_field() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    // An older CLI that emits `init` without the roster fields tells us
    // nothing about what loaded — that must not read as an empty surface.
    write_jsonl(
        &path,
        &[json!({"type": "system", "subtype": "init", "session_id": "session-1"})],
    );

    assert_eq!(super::parse_claude_session_surface(&path).unwrap(), None);
}

fn init_with_mcp_servers() -> Value {
    json!({"type": "system", "subtype": "init", "session_id": "s1", "skills": [], "plugins": [],
               "mcp_servers": [
                   {"name": "claude.ai Notion", "status": "connected", "source": "claudeai"},
                   {"name": "plugin:context7:context7", "status": "connected", "source": "plugin"},
                   {"name": "claude.ai PostHog", "status": "needs-auth", "source": "claudeai"},
                   {"name": "claude.ai langfuse (2)", "status": "pending", "source": "claudeai"}]})
}

fn commands_changed_with_mcp_prompts() -> Value {
    json!({"type": "system", "subtype": "commands_changed", "uuid": "u1",
               "session_id": "s1", "written_at": "2026-12-05T00:00:00.000Z",
               "commands": [
                   {"name": "mcp", "description": "Manage MCP servers", "argumentHint": "", "builtin": true},
                   {"name": "mcp__claude_ai_Notion__make-this-a-notion-page", "description": "x", "argumentHint": ""},
                   {"name": "mcp__claude_ai_langfuse_2__summarize", "description": "x", "argumentHint": ""},
                   {"name": "mcp__claude_ai_Figma__create_design_system_rules", "description": "x", "argumentHint": ""}]})
}

fn init_server(name: &str, status: &str, source: &str) -> McpServer {
    McpServer {
        name: name.to_string(),
        status: Some(status.to_string()),
        source: Some(source.to_string()),
        evidence: McpEvidence::Init,
    }
}

fn prompt_server(name: &str) -> McpServer {
    McpServer {
        name: name.to_string(),
        status: None,
        source: None,
        evidence: McpEvidence::CommandsChanged,
    }
}

fn mcp_servers_of(lines: &[Value]) -> Vec<McpServer> {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(&path, lines);
    super::parse_claude_mcp_servers(&path).unwrap()
}

#[test]
fn mcp_servers_come_from_the_init_event_with_status_and_source() {
    assert_eq!(
        mcp_servers_of(&[init_with_mcp_servers()]),
        [
            init_server("claude.ai Notion", "connected", "claudeai"),
            init_server("plugin:context7:context7", "connected", "plugin"),
            init_server("claude.ai PostHog", "needs-auth", "claudeai"),
            init_server("claude.ai langfuse (2)", "pending", "claudeai"),
        ]
    );
}

#[test]
fn an_empty_init_roster_plus_commands_changed_prompts_yields_commands_derived_servers() {
    let init = json!({"type": "system", "subtype": "init", "skills": [], "plugins": [],
                          "mcp_servers": []});
    assert_eq!(
        mcp_servers_of(&[init, commands_changed_with_mcp_prompts()]),
        [
            prompt_server("claude_ai_Figma"),
            prompt_server("claude_ai_Notion"),
            prompt_server("claude_ai_langfuse_2"),
        ]
    );
}

#[test]
fn a_server_seen_in_both_events_is_listed_once_as_init() {
    assert_eq!(
        mcp_servers_of(&[init_with_mcp_servers(), commands_changed_with_mcp_prompts()]),
        [
            init_server("claude.ai Notion", "connected", "claudeai"),
            init_server("plugin:context7:context7", "connected", "plugin"),
            init_server("claude.ai PostHog", "needs-auth", "claudeai"),
            init_server("claude.ai langfuse (2)", "pending", "claudeai"),
            prompt_server("claude_ai_Figma"),
        ]
    );
}

#[test]
fn commands_from_every_commands_changed_event_are_unioned() {
    let first = json!({"type": "system", "subtype": "commands_changed",
                           "commands": [{"name": "mcp__alpha__one"}]});
    let second = json!({"type": "system", "subtype": "commands_changed",
                            "commands": [{"name": "mcp__beta__one"}, {"name": "mcp__alpha__two"}]});
    assert_eq!(
        mcp_servers_of(&[first, second]),
        [prompt_server("alpha"), prompt_server("beta")]
    );
}

#[test]
fn commands_that_are_not_mcp_prompts_are_ignored() {
    let commands = json!({"type": "system", "subtype": "commands_changed", "commands": [
        {"name": "mcp"},
        {"name": "mcp__solo"},
        {"name": "mcp____p"},
        {"name": "compact"},
        {"description": "no name at all"},
        {"name": 7},
    ]});
    assert_eq!(mcp_servers_of(&[commands]), []);
}

#[test]
fn a_capture_with_no_mcp_evidence_yields_no_servers() {
    assert_eq!(
        mcp_servers_of(&[json!({"type": "result", "result": "ok"})]),
        []
    );
    let init_without_the_key = json!({"type": "system", "subtype": "init", "skills": [],
                                          "plugins": []});
    assert_eq!(mcp_servers_of(&[init_without_the_key]), []);
}

#[test]
fn the_last_init_with_an_mcp_array_wins_and_nameless_entries_are_skipped() {
    let early = json!({"type": "system", "subtype": "init",
                           "mcp_servers": [{"name": "early", "status": "connected"}]});
    let late = json!({"type": "system", "subtype": "init",
                          "mcp_servers": [{"status": "connected"}, {"name": 3},
                                          {"name": "late", "status": "failed"}]});
    let without_roster = json!({"type": "system", "subtype": "init", "skills": []});
    assert_eq!(
        mcp_servers_of(&[early, late, without_roster]),
        [McpServer {
            name: "late".to_string(),
            status: Some("failed".to_string()),
            source: None,
            evidence: McpEvidence::Init,
        }]
    );
}

#[test]
fn the_loose_key_drops_case_and_every_non_alphanumeric_character() {
    assert_eq!(
        super::loose_key("claude.ai langfuse (2)"),
        super::loose_key("claude_ai_langfuse_2")
    );
    assert_eq!(super::loose_key("claude.ai Notion"), "claudeainotion");
    assert_ne!(
        super::loose_key("claude.ai Notion"),
        super::loose_key("claude.ai Figma")
    );
}
