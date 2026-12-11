use super::*;
use crate::adapters::capabilities::TranscriptParser;
use crate::adapters::extract::ExtractSpec;
use crate::adapters::{McpEvidence, McpServer};

fn load(toml_src: &str) -> Result<HarnessDescriptor, DescriptorError> {
    load_descriptor(toml_src, "test.toml")
}

#[test]
fn transcript_section_prefers_an_explicit_session_surface_extractor() {
    let transcript = load(
        r#"
label = "demo"
skills_dir = ".demo/skills"
config_dirs = [".demo"]

[tools]
write = ["file_change"]
shell = ["command_execution"]

[transcript]
events_filename = "demo-events.jsonl"
parser = "codex-items"

[transcript.extract.session_surface]
where = { kind = "roster" }
skills_field = "surface.skills"
"#,
    )
    .unwrap()
    .transcript
    .unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("demo-events.jsonl");
    std::fs::write(
        &path,
        "{\"kind\":\"roster\",\"surface\":{\"skills\":[\"demo:one\"]}}\n",
    )
    .unwrap();

    assert!(transcript.surfaces_session_surface());
    assert_eq!(
        transcript
            .parse_session_surface(&path)
            .unwrap()
            .unwrap()
            .advertised_skills,
        vec!["demo:one"]
    );
}

#[test]
fn explicit_session_surface_unavailability_does_not_fall_back_to_the_parser() {
    let transcript = load(
        r#"
label = "demo"
skills_dir = ".demo/skills"
config_dirs = [".demo"]

[tools]
write = ["file_change"]
shell = ["command_execution"]

[transcript]
events_filename = "demo-events.jsonl"
parser = "claude-stream-json"

[transcript.extract.session_surface]
where = { type = "future-roster" }
skills_field = "skills"
"#,
    )
    .unwrap()
    .transcript
    .unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("demo-events.jsonl");
    std::fs::write(
        &path,
        "{\"type\":\"system\",\"subtype\":\"init\",\"skills\":[\"legacy\"]}\n",
    )
    .unwrap();

    assert_eq!(transcript.parse_session_surface(&path).unwrap(), None);
}

#[test]
fn parser_only_descriptor_retains_legacy_session_surface_support() {
    let transcript = load(
        r#"
label = "demo"
skills_dir = ".demo/skills"
config_dirs = [".demo"]

[tools]
write = ["Edit"]
shell = ["Bash"]

[transcript]
events_filename = "demo-events.jsonl"
parser = "claude-stream-json"
"#,
    )
    .unwrap()
    .transcript
    .unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("demo-events.jsonl");
    std::fs::write(
        &path,
        "{\"type\":\"system\",\"subtype\":\"init\",\"skills\":[\"legacy\"],\"plugins\":[]}\n",
    )
    .unwrap();

    assert!(transcript.surfaces_session_surface());
    assert_eq!(
        transcript
            .parse_session_surface(&path)
            .unwrap()
            .unwrap()
            .advertised_skills,
        vec!["legacy"]
    );
}

const MCP_SURFACE_DESCRIPTOR: &str = r#"
label = "demo"
skills_dir = ".demo/skills"
config_dirs = [".demo"]

[tools]
write = ["Edit"]
shell = ["Bash"]

[transcript]
events_filename = "demo-events.jsonl"
parser = "claude-stream-json"

[transcript.extract.session_surface]
where = { type = "system", subtype = "init" }
skills_field = "skills"
plugins_field = "plugins"
plugin_name_field = "name"
"#;

fn write_events(lines: &[&str]) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("demo-events.jsonl");
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
    (dir, path)
}

const INIT_WITH_MCP_SERVER: &str = r#"{"type":"system","subtype":"init","skills":["demo:one"],"plugins":[],"mcp_servers":[{"name":"claude.ai Notion","status":"connected","source":"claudeai"}]}"#;
const COMMANDS_WITH_MCP_PROMPT: &str = r#"{"type":"system","subtype":"commands_changed","commands":[{"name":"mcp__claude_ai_Figma__create"}]}"#;

#[test]
fn a_named_parser_adds_mcp_servers_to_a_declarative_session_surface() {
    let transcript = load(MCP_SURFACE_DESCRIPTOR).unwrap().transcript.unwrap();
    let (_dir, path) = write_events(&[INIT_WITH_MCP_SERVER, COMMANDS_WITH_MCP_PROMPT]);

    let surface = transcript.parse_session_surface(&path).unwrap().unwrap();
    assert_eq!(surface.advertised_skills, vec!["demo:one"]);
    assert_eq!(
        surface.mcp_servers,
        vec![
            McpServer {
                name: "claude.ai Notion".to_string(),
                status: Some("connected".to_string()),
                source: Some("claudeai".to_string()),
                evidence: McpEvidence::Init,
            },
            McpServer {
                name: "claude_ai_Figma".to_string(),
                status: None,
                source: None,
                evidence: McpEvidence::CommandsChanged,
            },
        ]
    );
}

#[test]
fn mcp_servers_never_turn_an_unreported_surface_into_a_reported_one() {
    let transcript = load(MCP_SURFACE_DESCRIPTOR).unwrap().transcript.unwrap();
    // No `skills` or `plugins` roster, so the transcript reported no surface; the
    // MCP command alone must not invent an empty one.
    let (_dir, path) = write_events(&[
        r#"{"type":"system","subtype":"init","session_id":"s1"}"#,
        COMMANDS_WITH_MCP_PROMPT,
    ]);

    assert_eq!(transcript.parse_session_surface(&path).unwrap(), None);
}

#[test]
fn a_descriptor_without_a_named_parser_reports_no_mcp_servers() {
    let transcript = load(
        r#"
label = "demo"
skills_dir = ".demo/skills"
config_dirs = [".demo"]

[tools]
write = ["Edit"]
shell = ["Bash"]

[transcript]
events_filename = "demo-events.jsonl"

[transcript.extract.final_text]
field = "text"

[transcript.extract.session_surface]
where = { type = "system", subtype = "init" }
skills_field = "skills"
plugins_field = "plugins"
plugin_name_field = "name"
"#,
    )
    .unwrap()
    .transcript
    .unwrap();
    let (_dir, path) = write_events(&[INIT_WITH_MCP_SERVER, COMMANDS_WITH_MCP_PROMPT]);

    let surface = transcript.parse_session_surface(&path).unwrap().unwrap();
    assert_eq!(surface.advertised_skills, vec!["demo:one"]);
    assert!(surface.mcp_servers.is_empty());
}

#[test]
fn the_builtin_claude_descriptor_keeps_the_named_parser_the_mcp_overlay_needs() {
    let (path, source) = EMBEDDED_DESCRIPTORS
        .iter()
        .find(|(_, source)| source.contains("label = \"claude-code\""))
        .unwrap();
    let claude = load_descriptor(source, path).unwrap().transcript.unwrap();

    assert_eq!(claude.parser, Some(TranscriptParser::ClaudeStreamJson));
}

#[test]
fn transcript_section_routes_denials_through_the_independent_parser() {
    let transcript = load(
        r#"
label = "demo"
skills_dir = ".demo/skills"
config_dirs = [".demo"]

[tools]
write = ["file_change"]
shell = ["command_execution"]

[transcript]
events_filename = "demo-events.jsonl"
permission_denials_parser = "codex-items"

[transcript.extract.final_text]
field = "text"
"#,
    )
    .unwrap()
    .transcript
    .unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("demo-events.jsonl");
    std::fs::write(&path, "{\"text\":\"done\"}\n").unwrap();

    assert!(transcript.surfaces_permission_denials());
    assert_eq!(transcript.parse_permission_denials(&path).unwrap(), vec![]);
}

#[test]
fn builtins_declare_composed_transcript_capabilities() {
    let load_builtin = |label: &str| {
        let (path, source) = EMBEDDED_DESCRIPTORS
            .iter()
            .find(|(_, source)| source.contains(&format!("label = \"{label}\"")))
            .unwrap();
        load_descriptor(source, path).unwrap()
    };

    let claude = load_builtin("claude-code").transcript.unwrap();
    assert_eq!(
        claude.permission_denials_parser,
        Some(TranscriptParser::ClaudeStreamJson)
    );
    assert!(
        claude
            .extract
            .as_ref()
            .and_then(|extract| extract.session_surface.as_ref())
            .is_some()
    );

    let codex = load_builtin("codex").transcript.unwrap();
    assert!(codex.parser.is_none());
    assert!(
        codex
            .extract
            .as_ref()
            .is_some_and(ExtractSpec::has_summary_outputs)
    );
    assert_eq!(
        codex.permission_denials_parser,
        Some(TranscriptParser::CodexItems)
    );

    let opencode = load_builtin("opencode").transcript.unwrap();
    assert_eq!(
        opencode.permission_denials_parser,
        Some(TranscriptParser::OpencodeEvents)
    );
}
