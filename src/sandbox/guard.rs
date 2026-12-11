//! Shared guard-hook plumbing.
//!
//! Descriptor-defined verdict shaping is rendered by the generic engine in
//! `crate::adapters::guard`: the CLI handler reads the hook payload from stdin
//! and the marker path from argv, and the engine calls `parse_tool_call` plus
//! the shared arbiter to evaluate it. Both layers fail open — a malformed
//! payload or unreadable marker yields "allow", so the guard can never brick a
//! session.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::decide::GuardMarker;

/// Read and parse the guard marker. Missing or unparseable → `None` (the guard
/// then allows everything — fail open).
pub fn read_marker(path: &Path) -> Option<GuardMarker> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// The guard-relevant subset of a harness PreToolUse payload.
pub(crate) struct ParsedToolCall {
    pub tool_name: String,
    pub tool_input: Value,
    pub cwd: Option<PathBuf>,
}

/// Upper bound, in bytes, on the command text a guard denial record keeps.
pub(crate) const MAX_RECORDED_COMMAND_BYTES: usize = 300;

/// Marker that ends a recorded command cut to fit
/// [`MAX_RECORDED_COMMAND_BYTES`]. It counts toward the bound.
const TRUNCATION_MARKER: &str = "…";

/// `command` capped at [`MAX_RECORDED_COMMAND_BYTES`] bytes: unchanged when it
/// fits, otherwise cut on a UTF-8 character boundary and ended with
/// [`TRUNCATION_MARKER`].
pub(crate) fn bounded_command(command: &str) -> String {
    if command.len() <= MAX_RECORDED_COMMAND_BYTES {
        return command.to_string();
    }
    let mut end = MAX_RECORDED_COMMAND_BYTES - TRUNCATION_MARKER.len();
    while !command.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{TRUNCATION_MARKER}", &command[..end])
}

/// One compact line in a task's raw guard denial JSONL log: metadata plus, for
/// shell-tool denials, the bounded command text. File contents and other tool
/// input values are never recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GuardDenialRecord {
    pub timestamp: String,
    pub harness: String,
    pub tool: String,
    pub reason: String,
    pub resolved_targets: Vec<String>,
    pub input_keys: Vec<String>,
    /// The denied command, for shell-tool denials only; see [`bounded_command`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// Extract the tool name, input, and invocation cwd from a PreToolUse hook
/// payload (the JSON the harness sends on stdin). `None` for an empty or
/// malformed payload — treated as allow by every caller.
pub(crate) fn parse_tool_call(payload: &str) -> Option<ParsedToolCall> {
    let trimmed = payload.trim();
    let parsed: Value =
        serde_json::from_str(if trimmed.is_empty() { "{}" } else { trimmed }).ok()?;

    let tool_name = parsed
        .get("tool_name")
        .and_then(Value::as_str)
        .or_else(|| {
            parsed
                .get("tool")
                .and_then(Value::as_object)
                .and_then(|tool| tool.get("name"))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            parsed
                .get("toolCall")
                .and_then(Value::as_object)
                .and_then(|tc| tc.get("name"))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .to_string();

    let tool_input = merge_top_level_files(
        parsed
            .get("tool_input")
            .or_else(|| parsed.get("input"))
            .or_else(|| {
                parsed
                    .get("toolCall")
                    .and_then(Value::as_object)
                    .and_then(|tc| tc.get("args"))
            })
            .cloned()
            .unwrap_or(Value::Null),
        &parsed,
    );

    let cwd = parsed.get("cwd").and_then(Value::as_str).map(PathBuf::from);

    Some(ParsedToolCall {
        tool_name,
        tool_input,
        cwd,
    })
}

fn merge_top_level_files(input: Value, parsed: &Value) -> Value {
    let Some(files) = parsed.get("files") else {
        return input;
    };

    match input {
        Value::Object(mut obj) => {
            obj.entry("files").or_insert_with(|| files.clone());
            Value::Object(obj)
        }
        Value::Null => {
            let mut obj = Map::new();
            obj.insert("files".to_string(), files.clone());
            Value::Object(obj)
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_tool_call_reads_antigravity_tool_call_shape() {
        let parsed = parse_tool_call(
            &json!({
                "cwd": "/work",
                "hookEventName": "PreToolUse",
                "toolCall": {
                    "id": "t1",
                    "name": "run_command",
                    "args": { "CommandLine": "ls" }
                }
            })
            .to_string(),
        )
        .expect("antigravity payload parses");
        assert_eq!(parsed.tool_name, "run_command");
        assert_eq!(parsed.tool_input, json!({ "CommandLine": "ls" }));
        assert_eq!(parsed.cwd, Some(PathBuf::from("/work")));
    }
}
