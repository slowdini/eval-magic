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

#[test]
fn auxiliary_observations_compose_with_both_primary_tiers() {
    use crate::adapters::observations::read_positioned_jsonl;
    use crate::core::ObservationKind::{AssistantMessage, InitialMode, TurnEnd};

    let base = r#"
label = "demo"
[tools]
write = ["write"]
shell = ["shell"]
[transcript]
events_filename = "demo-events.jsonl"
"#;
    let mapping = r#"
[[transcript.extract.observations]]
kind = "initial_mode"
where = { type = "init" }
mode = "session.mode"
"#;
    let (_dir, path) = write_events(&[
        r#"{"type":"init","session":{"mode":"act"}}"#,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"done"}}"#,
    ]);
    let input = read_positioned_jsonl(&path);
    for primary in [
        "parser = \"codex-items\"\n",
        "[transcript.extract.assistant_messages]\nfield = \"item.text\"\n",
    ] {
        let plain = format!("{base}{primary}");
        let with_mapping = format!("{plain}{mapping}");
        let original = load(&plain).unwrap().transcript.unwrap();
        let composed = load(&with_mapping).unwrap().transcript.unwrap();
        assert_eq!(
            original.parse_full(&path).unwrap(),
            composed.parse_full(&path).unwrap()
        );
        let support = composed.observation_support();
        assert!(original.observation_support().kinds.is_empty());
        assert!(support.kinds.contains(&InitialMode));
        assert_eq!(
            support.kinds.contains(&AssistantMessage),
            composed.parser.is_none()
        );
        assert!(!support.requires_terminal);
        let observations = composed.read_observations(&input, 1);
        assert!(
            observations
                .events
                .iter()
                .any(|item| item.event.kind == InitialMode)
        );

        let mut value = parse_descriptor_value(&with_mapping, "base.toml").unwrap();
        let overlay = parse_descriptor_value(
            &format!("{base}\n[[transcript.extract.observations]]\nkind = \"turn_end\"\noutcome = \"status\"\n"),
            "overlay.toml",
        )
        .unwrap();
        merge_descriptor_value(&mut value, overlay);
        let merged = finalize_descriptor(&value, "base.toml + overlay.toml")
            .unwrap()
            .transcript
            .unwrap();
        let support = merged.observation_support();
        assert!(!support.kinds.contains(&InitialMode));
        assert!(support.kinds.contains(&TurnEnd));
        assert!(support.requires_terminal);

        let clear = parse_descriptor_value(
            &format!("{base}\n[transcript.extract]\nobservations = []\n"),
            "clear.toml",
        )
        .unwrap();
        merge_descriptor_value(&mut value, clear);
        let cleared = finalize_descriptor(&value, "base.toml + overlay.toml + clear.toml")
            .unwrap()
            .transcript
            .unwrap();
        assert!(cleared.observation_support().kinds.is_empty());
        assert!(cleared.read_observations(&input, 1).events.is_empty());
    }
}

#[test]
fn flat_observations_keep_good_events_around_bad_values() {
    use crate::adapters::observations::read_positioned_jsonl;
    use crate::core::{
        CoverageGapReason, ObservationActor, ObservationKind::*, ObservationOrder,
        ObservationOutcome, ObservationTimestamp,
    };
    use std::cmp::Ordering;

    let transcript = load(
        r#"
label = "demo"
[tools]
write = ["write"]
shell = ["shell"]
[transcript]
events_filename = "demo-events.jsonl"
[transcript.extract.assistant_messages]
where = { type = "item" }
field = "item.text"
[transcript.extract.tools]
where = { type = "item" }
item = "item"
name_field = "type"
skip_names = ["message"]
result_coalesce = ["output", "error"]
[[transcript.extract.observations]]
kind = "initial_mode"
where = { type = "init" }
mode = "session.mode"
[[transcript.extract.observations]]
kind = "plan_draft"
where = { type = "item", "item.type" = "message" }
text = "item.text"
phase = "item.phase"
plan_id = "item.id"
timestamp = "at"
[[transcript.extract.observations]]
kind = "plan_approved"
where = { type = "approval" }
actor = "actor"
outcome = "status"
[[transcript.extract.observations]]
kind = "turn_end"
where = { type = "turn.done" }
turn_id = "turn.id"
outcome = "turn.status"
"#,
    )
    .unwrap()
    .transcript
    .unwrap();
    let (_dir, path) = write_events(&[
        r#"{"type":"init","session":{"mode":"plan"}}"#,
        r#"{"type":"init","session":{"mode":null}}"#,
        r#"{"type":"init","session":{"mode":"act"}}"#,
        "",
        r#"{"type":"item","at":0.5,"item":{"type":"message","text":"Plan","phase":"commentary","id":17}}"#,
        r#"{"type":"item","item":{"type":"message","text":"done","phase":"final","id":4}}"#,
        r#"{"type":"item","item":{"type":"shell","output":null,"error":"ignored"}}"#,
        r#"{"type":"approval","actor":"user","status":"succeeded"}"#,
        r#"{"type":"turn.done","turn":{"id":42,"status":"unknown"}}"#,
        r#"{"type":"turn.done","turn":{"id":1.5,"status":"completed"}}"#,
    ]);
    let observed = transcript.read_observations(&read_positioned_jsonl(&path), 2);
    let events: Vec<_> = observed.events.iter().map(|item| &item.event).collect();
    assert_eq!(
        events.iter().map(|event| event.line).collect::<Vec<_>>(),
        [
            Some(1),
            Some(3),
            Some(5),
            Some(5),
            Some(6),
            Some(7),
            Some(7),
            Some(9)
        ]
    );
    assert_eq!(events[0].actor, ObservationActor::Harness);
    assert_eq!(events[0].initiator, None);
    assert_eq!(events[0].mode.as_deref(), Some("plan"));
    assert_eq!(events[0].relative_order(events[1]), Some(Ordering::Less));
    let draft = events.iter().find(|event| event.kind == PlanDraft).unwrap();
    let message = events
        .iter()
        .find(|event| event.kind == AssistantMessage)
        .unwrap();
    assert_eq!(draft.relative_order(message), None);
    assert_eq!(draft.text.as_deref(), Some("Plan"));
    assert_eq!(draft.phase.as_deref(), Some("commentary"));
    assert_eq!(draft.plan_id.as_deref(), Some("17"));
    assert!(matches!(
        draft.timestamp,
        Some(ObservationTimestamp::Number(_))
    ));
    assert!(!transcript.observation_support().kinds.contains(&Reply));
    assert_eq!(observed.gaps[&InitialMode].line, Some(2));
    assert_eq!(observed.gaps[&PlanDraft].line, Some(6));
    assert_eq!(
        observed.gaps[&PlanApproved].reason,
        CoverageGapReason::Malformed
    );
    assert_eq!(observed.gaps[&TurnEnd].line, Some(10));
    assert!(!observed.terminal_seen);
    assert_eq!(
        observed
            .events
            .iter()
            .find(|item| item.event.kind == ToolResult)
            .unwrap()
            .summary_index,
        Some(2)
    );
    assert_eq!(
        events
            .iter()
            .find(|event| event.kind == ToolCall)
            .unwrap()
            .order,
        ObservationOrder::Unknown
    );
    assert_eq!(events.last().unwrap().turn_id.as_deref(), Some("42"));
    assert_eq!(
        events.last().unwrap().outcome,
        Some(ObservationOutcome::Unknown)
    );
}

fn flat_transcript(body: &str) -> TranscriptSection {
    load(&format!(
        "label = \"demo\"\n[tools]\nwrite = [\"write\"]\nshell = [\"shell\"]\n\
         [transcript]\nevents_filename = \"demo.jsonl\"\n{body}"
    ))
    .unwrap()
    .transcript
    .unwrap()
}

#[test]
fn flat_primary_gaps_on_malformed_anchor_selectors() {
    use crate::adapters::observations::read_positioned_jsonl;
    use crate::core::ObservationKind::{AssistantMessage, ToolCall, ToolResult};
    let transcript = flat_transcript(
        "[transcript.extract.assistant_messages]\nwhere = {type = \"message\"}\nfield = \"text\"\n\
         [transcript.extract.tools]\nwhere = {type = \"tool\"}\nname_field = \"name\"\n\
         [[transcript.extract.observations]]\nkind = \"wait\"\nwhere = {type = \"wait\"}\n",
    );
    let (_dir, path) = write_events(&[
        r#"{"type":"message","text":"done"}"#,
        r#"{"type":"message","text":false}"#,
        r#"{"type":"tool","wrong_name":"shell"}"#,
    ]);
    let read = transcript.read_observations(&read_positioned_jsonl(&path), 1);
    assert_eq!(
        (
            read.gaps.get(&AssistantMessage).and_then(|gap| gap.line),
            read.gaps.get(&ToolCall).and_then(|gap| gap.line),
            transcript.observation_support().kinds.contains(&ToolResult),
        ),
        (Some(2), Some(3), false)
    );
    assert_eq!(
        transcript.parse_full(&path).unwrap().final_text.as_deref(),
        Some("done")
    );
}

#[test]
fn flat_turn_boundary_requires_normal_outcome_after_work() {
    use crate::adapters::observations::read_positioned_jsonl;
    let transcript = flat_transcript(
        "[transcript.extract.assistant_messages]\nwhere = {type = \"message\"}\nfield = \"text\"\n\
         [[transcript.extract.observations]]\nkind = \"turn_end\"\nwhere = {type = \"end\"}\noutcome = \"status\"\n",
    );
    let message = r#"{"type":"message","text":"done"}"#;
    let end = r#"{"type":"end","status":"completed"}"#;
    for (records, expected) in [([message, end], true), ([end, message], false)] {
        let (_dir, path) = write_events(&records);
        assert_eq!(
            transcript
                .read_observations(&read_positioned_jsonl(&path), 1)
                .terminal_seen,
            expected
        );
    }
}

#[test]
fn flat_typed_fields_require_json_strings() {
    use crate::adapters::observations::read_positioned_jsonl;
    use crate::core::ObservationKind::PlanApproved;
    let transcript = flat_transcript(
        "parser = \"codex-items\"\n\
         [[transcript.extract.observations]]\nkind = \"plan_approved\"\n\
         actor = \"actor\"\noutcome = \"status\"\n",
    );
    let (_dir, path) = write_events(&[
        r#"{"actor":"user","status":{"approved":null}}"#,
        r#"{"actor":"user","status":"approved"}"#,
    ]);
    let read = transcript.read_observations(&read_positioned_jsonl(&path), 1);
    assert_eq!(
        read.gaps.get(&PlanApproved).and_then(|gap| gap.line),
        Some(1)
    );
    assert_eq!(
        read.events
            .iter()
            .map(|item| item.event.line)
            .collect::<Vec<_>>(),
        [Some(2)]
    );
}

#[test]
fn named_observer_enriches_flat_wait_with_transition_result() {
    use crate::adapters::observations::read_positioned_jsonl;
    use crate::core::{
        CoverageGapReason, ObservationActor, ObservationKind::*, ObservationOutcome,
    };

    let (_dir, path) = write_events(&[
        r#"{"type":"system","subtype":"init","session_id":"s"}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"EnterPlanMode","id":"enter"},{"type":"tool_use","name":"ExitPlanMode","id":"exit"}]}}"#,
        r#"{"type":"wait"}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"exit","content":"ok"},{"type":"tool_result","tool_use_id":"enter","is_error":true,"content":"denied"}]}}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"ExitPlanMode","id":"missing"},{"type":"tool_use","name":"EnterPlanMode","id":"repeat"},{"type":"tool_use","name":"Bash","id":"repeat"},{"type":"tool_use","name":"EnterPlanMode","id":"two-results"}]}}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"repeat","content":"ok"},{"type":"tool_result","tool_use_id":"two-results","content":"ok"},{"type":"tool_result","tool_use_id":"two-results","content":"ok"}]}}"#,
        r#"{"type":"message","text":"done"}"#,
        r#"{"type":"result","subtype":"success","result":"done"}"#,
    ]);
    let input = read_positioned_jsonl(&path);
    let flat =
        "\n[[transcript.extract.observations]]\nkind = \"wait\"\nwhere = {type = \"wait\"}\n";
    for primary in [
        "parser = \"claude-stream-json\"\n",
        "[transcript.extract.assistant_messages]\nwhere = {type = \"message\"}\nfield = \"text\"\n",
    ] {
        let transcript = flat_transcript(&format!(
            "observation_reader = \"claude-stream-json\"\n{primary}{flat}"
        ));
        let disabled = flat_transcript(&format!("{primary}{flat}"));
        assert_eq!(
            transcript.parse_full(&path).unwrap(),
            disabled.parse_full(&path).unwrap()
        );
        let support = transcript.observation_support();
        assert!(support.kinds.contains(&TransitionAttempt) && support.kinds.contains(&Wait));
        assert_eq!(support.owners[&TransitionAttempt], "claude-stream-json");
        assert_eq!(support.owners[&TransitionOutcome], "claude-stream-json");
        assert_eq!(support.owners[&Wait], "transcript.extract.observations[0]");
        assert!(support.requires_terminal);
        assert!(
            !disabled
                .observation_support()
                .kinds
                .contains(&TransitionOutcome)
        );
        let observed = transcript.read_observations(&input, 2);
        assert!(observed.terminal_seen);
        assert!(observed.session_ids.contains("s"));
        let events = observed
            .events
            .iter()
            .map(|located| &located.event)
            .collect::<Vec<_>>();
        assert!(
            events
                .windows(2)
                .all(|pair| (pair[0].line, pair[0].block) <= (pair[1].line, pair[1].block))
        );
        assert!(
            events
                .iter()
                .any(|event| event.kind == Wait && event.line == Some(3))
        );
        let attempts: Vec<_> = events
            .iter()
            .filter(|event| event.kind == TransitionAttempt)
            .collect();
        assert_eq!(attempts.len(), 5);
        assert_eq!(attempts[0].actor, ObservationActor::Agent);
        assert_eq!(attempts[0].initiator, Some(ObservationActor::Agent));
        assert_eq!(attempts[0].mode.as_deref(), Some("plan"));
        let outcomes: Vec<_> = observed
            .events
            .iter()
            .filter(|item| item.event.kind == TransitionOutcome)
            .collect();
        assert_eq!(
            outcomes
                .iter()
                .map(|item| (item.event.block, item.event.outcome))
                .collect::<Vec<_>>(),
            [
                (Some(0), Some(ObservationOutcome::Succeeded)),
                (Some(1), Some(ObservationOutcome::Failed))
            ]
        );
        let failed = outcomes[1];
        assert_eq!(failed.event.actor, ObservationActor::Harness);
        assert_eq!(failed.event.initiator, Some(ObservationActor::Agent));
        assert_eq!(failed.event.call_id.as_deref(), Some("enter"));
        assert_eq!(failed.summary_index, transcript.parser.map(|_| 0));
        assert_eq!(
            observed.gaps[&TransitionOutcome].reason,
            CoverageGapReason::Uncorrelated
        );
        assert!(
            events
                .iter()
                .all(|event| !matches!(event.kind, ModeChange | PlanApproved | PlanPresented))
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == AssistantMessage)
                .count(),
            1,
        );
        let mut truncated = read_positioned_jsonl(&path);
        truncated.records.pop();
        assert!(!transcript.read_observations(&truncated, 2).terminal_seen);
        assert!(
            !disabled
                .read_observations(&input, 2)
                .events
                .iter()
                .any(|item| item.event.kind == TransitionAttempt)
        );
    }
}

#[test]
fn codex_named_observer_rejects_overlapping_flat_mapping_and_keeps_primary_parity() {
    use crate::adapters::observations::read_positioned_jsonl;
    use crate::core::ObservationKind::{AssistantMessage, ToolCall, TurnEnd};

    let primary = "parser = \"codex-items\"\n";
    let observer = "observation_reader = \"codex-items\"\n";
    let transcript = flat_transcript(&format!("{primary}{observer}"));
    let unmapped = flat_transcript(primary);
    let (_dir, path) = write_events(&[
        r#"{"type":"thread.started","thread_id":"t"}"#,
        r#"{"type":"turn.started"}"#,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"Done."}}"#,
        r#"{"type":"turn.completed"}"#,
    ]);
    assert_eq!(
        transcript.parse_full(&path).unwrap(),
        unmapped.parse_full(&path).unwrap()
    );
    let support = transcript.observation_support();
    assert_eq!(support.owners[&ToolCall], "codex-items");
    assert!(support.host_abort_stderr.is_none());
    let read = transcript.read_observations(&read_positioned_jsonl(&path), 2);
    assert_eq!(read.events[0].event.kind, AssistantMessage);
    assert_eq!(read.events[0].summary_index, None);
    assert_eq!(read.events[1].event.kind, TurnEnd);
    assert!(
        unmapped
            .read_observations(&read_positioned_jsonl(&path), 2)
            .events
            .is_empty()
    );

    // The same text and line do not make a foreign primary field the native message.
    let alternate = flat_transcript(&format!(
        "{observer}[transcript.extract.assistant_messages]\nfield = \"display\"\n"
    ));
    let (_dir, alternate_path) = write_events(&[
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"Done."},"display":"Done."}"#,
    ]);
    let read = alternate.read_observations(&read_positioned_jsonl(&alternate_path), 1);
    assert_eq!(read.events[0].summary_index, None);

    let mut overlapping = transcript;
    overlapping.extract = flat_transcript(
        "parser = \"codex-items\"\n\
         [[transcript.extract.observations]]\nkind = \"turn_end\"\n\
         where = {type = \"end\"}\noutcome = \"outcome\"\n",
    )
    .extract;
    assert!(
        overlapping
            .observation_owners()
            .unwrap_err()
            .contains("turn_end already owned by codex-items")
    );
}
