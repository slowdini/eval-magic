//! Harness-neutral transcript types.
//!
//! Every harness's primary transcript reader reduces its native events file to a
//! [`TranscriptSummary`]; the pipeline consumes only this shape, never a
//! harness's raw record types.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use crate::core::{ToolInvocation, UsageTotals};
use crate::sandbox::{bounded_command, is_shell_tool};

/// One ordered, user-visible or tool event parsed from a harness transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TranscriptEvent {
    AssistantMessage {
        ordinal: u32,
        text: String,
    },
    ToolInvocation {
        ordinal: u32,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        args: Option<serde_json::Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<serde_json::Value>,
    },
}

/// One tool call the harness refused to execute.
///
/// Deliberately compact and privacy-safe, like
/// [`GuardDenialRecord`](crate::sandbox::GuardDenialRecord): input *keys*, never
/// input values, so a refused `Write` cannot spill a file body into a report.
/// The one input value kept is `command`, and only for a shell tool. The
/// refusal `reason` is harness-authored text and often names the refused
/// command on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDenial {
    pub tool: String,
    /// Native call identifier, scoped to the originating transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// The harness's refusal text, when it surfaces one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Sorted keys of the refused tool input.
    pub input_keys: Vec<String>,
    /// The refused command, bounded; shell-tool denials only. Readers build it
    /// with `recorded_command` so every harness applies the same rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// The command text a denial record keeps: only for a shell tool, never
/// empty, cut by [`bounded_command`] to the same 300 bytes `guard-denials.json`
/// uses.
pub(crate) fn recorded_command(tool: &str, command: Option<&str>) -> Option<String> {
    if !is_shell_tool(tool) {
        return None;
    }
    command
        .filter(|command| !command.is_empty())
        .map(bounded_command)
}

/// Read a JSONL file, deserializing each non-blank line as `T` and silently
/// skipping malformed lines (a partial transcript still yields its parseable
/// records).
pub(crate) fn read_jsonl<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Vec<T>> {
    let raw = fs::read_to_string(path)?;
    Ok(raw
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<T>(line).ok())
        .collect())
}

/// One plugin a dispatch loaded, as its own transcript reported it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedPlugin {
    /// The namespace the harness prefixes this plugin's skills with
    /// (`review-tools` in `review-tools:review-diff`).
    pub name: String,
    /// The identity an operator disables — the `enabledPlugins` key, e.g.
    /// `review-tools@team-marketplace`. Absent when the harness reports only a name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Where a transcript showed an MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpEvidence {
    /// The session's `init` event listed the server.
    Init,
    /// A later `commands_changed` event listed one of the server's prompts.
    CommandsChanged,
}

/// One MCP server a dispatch showed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServer {
    /// From `init`: the name as reported. From `commands_changed`: the
    /// normalized server id in `mcp__<id>__<prompt>`.
    pub name: String,
    /// The connection status `init` reported (`connected`, `pending`,
    /// `needs-auth`, ...). Absent for `commands_changed` evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Where `init` said the server came from (`claudeai`, `plugin`). Absent for
    /// `commands_changed` evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub evidence: McpEvidence,
}

impl McpServer {
    /// False only for a reported status of `failed`, `needs-auth` or `disabled`.
    /// Evidence without a status counts as callable: the server showed up, and
    /// nothing says it could not be used.
    pub fn could_be_called(&self) -> bool {
        !matches!(
            self.status.as_deref(),
            Some("failed" | "needs-auth" | "disabled")
        )
    }
}

/// What one dispatch reported it could discover, read from that dispatch's own
/// transcript.
///
/// Parsers return `Option<Self>`, and the distinction is load-bearing: `None`
/// means the transcript reports **no evidence** either way, while a `Some` whose
/// vectors are empty is a harness positively reporting an empty surface — proof
/// that nothing live loaded. Collapsing the two would turn "we cannot tell" into
/// "nothing was there", which is exactly the wrong direction to guess in.
///
/// `mcp_servers` is the exception: it is a lower bound. Claude Code writes its
/// `init` event before account connectors attach, so an empty `mcp_servers`
/// never proves that no server loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSurface {
    /// Runtime skill identifiers the session could see: staged slugs, natural
    /// names, and namespaced plugin skills (`<plugin>:<skill>`).
    pub advertised_skills: Vec<String>,
    pub loaded_plugins: Vec<LoadedPlugin>,
    /// MCP servers the transcript showed. Omitted from the serialized surface
    /// when none were observed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<McpServer>,
}

/// What the transcript establishes about a tool call's result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolResultOutcome {
    Succeeded,
    Failed,
    Unknown,
}

/// A transcript boiled down to the artifacts the pipeline needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptSummary {
    pub tool_invocations: Vec<ToolInvocation>,
    /// Result evidence keyed by tool invocation ordinal.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tool_outcomes: BTreeMap<u32, ToolResultOutcome>,
    /// Number of invocations observed when a matching result arrived. The
    /// original round reader supplies this for detecting overlapping calls.
    #[serde(skip)]
    pub tool_result_boundaries: BTreeMap<u32, u32>,
    /// Ordered assistant-message and tool events, for multi-turn gating and
    /// cross-event grading.
    #[serde(default)]
    pub events: Vec<TranscriptEvent>,
    /// Native conversation/session identifier used to resume the next turn.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Harness-normalized total token usage, as reported by the persisted
    /// transcript.
    pub total_tokens: Option<i64>,
    /// Token and cost breakdown behind `total_tokens`, where the harness reports one. `None` means
    /// the transcript carries no breakdown; it is never an all-zero value.
    #[serde(default)]
    pub usage: Option<UsageTotals>,
    /// Wall-clock duration when the transcript exposes a reliable duration or
    /// enough timestamps to derive one.
    pub duration_ms: Option<i64>,
    /// Concatenated text blocks of the last assistant message.
    pub final_text: Option<String>,
}

impl TranscriptSummary {
    pub fn tool_outcome(&self, ordinal: u32) -> ToolResultOutcome {
        self.tool_outcomes
            .get(&ordinal)
            .copied()
            .unwrap_or(ToolResultOutcome::Unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::{McpEvidence, McpServer, SessionSurface, read_jsonl, recorded_command};
    use serde_json::{Value, json};
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn read_jsonl_skips_malformed_lines() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("events.jsonl");
        fs::write(&path, "{\"a\":1}\nnot json\n{\"a\":2}\n").unwrap();
        let values: Vec<Value> = read_jsonl(&path).unwrap();
        assert_eq!(values.len(), 2);
        assert_eq!(values[0]["a"], 1);
        assert_eq!(values[1]["a"], 2);
    }

    #[test]
    fn read_jsonl_skips_blank_and_whitespace_only_lines() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("events.jsonl");
        fs::write(&path, "{\"a\":1}\n\n   \n\t\n{\"a\":2}\n").unwrap();
        let values: Vec<Value> = read_jsonl(&path).unwrap();
        assert_eq!(values.len(), 2);
    }

    #[test]
    fn read_jsonl_errors_on_a_missing_file() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("absent.jsonl");
        assert!(read_jsonl::<Value>(&missing).is_err());
    }

    #[test]
    fn recorded_command_keeps_a_shell_tools_command_and_drops_everything_else() {
        for tool in [
            "Bash",
            "bash",
            "run_command",
            "run_commands",
            "command_execution",
        ] {
            assert_eq!(
                recorded_command(tool, Some("ls")),
                Some("ls".to_string()),
                "{tool} is a shell tool"
            );
        }
        for tool in ["Write", "apply_patch", "Read", ""] {
            assert_eq!(
                recorded_command(tool, Some("ls")),
                None,
                "{tool:?} is not a shell tool"
            );
        }
        assert_eq!(recorded_command("Bash", None), None);
        assert_eq!(recorded_command("Bash", Some("")), None);
    }

    #[test]
    fn recorded_command_bounds_a_long_command_to_300_bytes_on_a_char_boundary() {
        let command = "é".repeat(200);
        let recorded = recorded_command("Bash", Some(&command)).expect("a command is recorded");
        assert!(recorded.len() <= 300, "{} bytes", recorded.len());
        assert!(recorded.ends_with('…'));
        let kept = recorded.trim_end_matches('…');
        assert!(
            command.starts_with(kept),
            "the record is a prefix of the command"
        );
    }

    fn server(status: Option<&str>) -> McpServer {
        McpServer {
            name: "a".to_string(),
            status: status.map(str::to_string),
            source: None,
            evidence: McpEvidence::Init,
        }
    }

    #[test]
    fn mcp_server_could_be_called_unless_failed_needs_auth_or_disabled() {
        for status in [Some("connected"), Some("pending"), None] {
            assert!(server(status).could_be_called(), "{status:?}");
        }
        for status in ["failed", "needs-auth", "disabled"] {
            assert!(!server(Some(status)).could_be_called(), "{status}");
        }
    }

    #[test]
    fn mcp_server_serializes_without_absent_fields_and_a_surface_without_servers_omits_the_key() {
        let bare = McpServer {
            name: "a".to_string(),
            status: None,
            source: None,
            evidence: McpEvidence::CommandsChanged,
        };
        assert_eq!(
            serde_json::to_string(&bare).unwrap(),
            r#"{"name":"a","evidence":"commands_changed"}"#
        );

        let surface = SessionSurface {
            advertised_skills: Vec::new(),
            loaded_plugins: Vec::new(),
            mcp_servers: Vec::new(),
        };
        let value = serde_json::to_value(&surface).unwrap();
        assert!(value.get("mcp_servers").is_none(), "{value}");

        let parsed: SessionSurface =
            serde_json::from_value(json!({"advertised_skills": [], "loaded_plugins": []})).unwrap();
        assert!(parsed.mcp_servers.is_empty());
    }
}
