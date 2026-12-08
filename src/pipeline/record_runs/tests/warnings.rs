//! `RecordRunsResult::transcript_warning` copy: when it fires and which
//! harness-native events file it points the operator at.

use super::*;

#[test]
fn no_transcript_warning_when_all_transcripts_matched() {
    let result = RecordRunsResult {
        recorded: 4,
        missing_transcript: 0,
        ..Default::default()
    };
    assert!(
        result
            .transcript_warning(Harness::resolve("claude-code").unwrap())
            .is_none()
    );
}

#[test]
fn claude_code_warning_fires_on_partial_miss() {
    let result = RecordRunsResult {
        recorded: 4,
        missing_transcript: 1,
        ..Default::default()
    };
    let warning = result
        .transcript_warning(Harness::resolve("claude-code").unwrap())
        .unwrap();
    assert!(warning.contains('1'), "names the count: {warning}");
}

#[test]
fn codex_warning_points_at_events_file() {
    let result = RecordRunsResult {
        recorded: 2,
        missing_transcript: 2,
        ..Default::default()
    };
    let warning = result
        .transcript_warning(Harness::resolve("codex").unwrap())
        .unwrap();
    assert!(
        warning.contains("codex-events.jsonl"),
        "names the Codex source: {warning}"
    );
    assert!(
        warning.contains("under task outputs"),
        "covers one-shot and per-turn transcript locations: {warning}"
    );
    assert!(
        !warning.contains("agent_description"),
        "Codex doesn't use agent_description: {warning}"
    );
}

#[test]
fn claude_warning_points_at_events_file() {
    let result = RecordRunsResult {
        recorded: 2,
        missing_transcript: 2,
        ..Default::default()
    };
    let warning = result
        .transcript_warning(Harness::resolve("claude-code").unwrap())
        .unwrap();
    assert!(
        warning.contains("claude-events.jsonl"),
        "names the Claude CLI events source: {warning}"
    );
    assert!(
        !warning.contains("agent_description"),
        "CLI dispatch doesn't use agent_description: {warning}"
    );
}

const MCP_WARNING_TAIL: &str = "An eval agent can call their tools, and they change the tool \
     surface and token counts. See mcp_servers in session-surface.json; `eval-magic docs \
     isolation` covers keeping claude.ai connectors out.";

fn mcp_result(dispatches: usize, names: &[&str]) -> RecordRunsResult {
    RecordRunsResult {
        dispatches_with_mcp_servers: dispatches,
        mcp_server_names: names.iter().map(|name| (*name).to_string()).collect(),
        ..Default::default()
    }
}

#[test]
fn no_mcp_warning_when_no_dispatch_had_a_callable_server() {
    assert_eq!(RecordRunsResult::default().mcp_server_warning(), None);
    // Names alone never warn; the dispatch count is the trigger.
    assert_eq!(
        mcp_result(0, &["claude_ai_Notion"]).mcp_server_warning(),
        None
    );
}

#[test]
fn mcp_warning_names_the_count_and_servers() {
    let warning = mcp_result(3, &["claude_ai_Notion", "plugin:context7:context7"])
        .mcp_server_warning()
        .unwrap();
    assert_eq!(
        warning,
        format!(
            "⚠ 3 dispatches had MCP servers attached: claude_ai_Notion, \
             plugin:context7:context7. {MCP_WARNING_TAIL}"
        )
    );

    let singular = mcp_result(1, &["claude_ai_Notion"])
        .mcp_server_warning()
        .unwrap();
    assert_eq!(
        singular,
        format!("⚠ 1 dispatch had MCP servers attached: claude_ai_Notion. {MCP_WARNING_TAIL}")
    );
}

#[test]
fn mcp_warning_caps_the_names_at_five() {
    let names = ["a", "b", "c", "d", "e", "f", "g"];
    let warning = mcp_result(2, &names).mcp_server_warning().unwrap();
    assert_eq!(
        warning,
        format!(
            "⚠ 2 dispatches had MCP servers attached: a, b, c, d, e, and 2 more. \
             {MCP_WARNING_TAIL}"
        )
    );

    let exactly_five = mcp_result(2, &names[..5]).mcp_server_warning().unwrap();
    assert!(
        exactly_five.contains("a, b, c, d, e. An eval agent"),
        "{exactly_five}"
    );
}
