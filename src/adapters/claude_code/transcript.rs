//! Claude Code transcript record types and tool-call extraction.
//!
//! Defines the JSONL record shapes and the shared extractors — ordered
//! [`ToolInvocation`]s (matching `tool_result` blocks back to their `tool_use` by
//! id) and the last assistant text — reused by the `claude -p` stream-json parser
//! ([`stream_json`](super::stream_json)). The harness-neutral
//! [`TranscriptSummary`](crate::adapters::TranscriptSummary) the pipeline
//! consumes lives in `crate::adapters::transcript`.

use crate::adapters::transcript::{ToolResultOutcome, TranscriptEvent};
use crate::core::ToolInvocation;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Deserialize)]
pub(crate) struct UsageRecord {
    pub(crate) input_tokens: Option<i64>,
    pub(crate) output_tokens: Option<i64>,
    pub(crate) cache_creation_input_tokens: Option<i64>,
    pub(crate) cache_read_input_tokens: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct Message {
    /// String or array of content blocks; inspected as raw JSON.
    content: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct TranscriptRecord {
    #[serde(rename = "type")]
    pub(crate) record_type: Option<String>,
    message: Option<Message>,
}

impl TranscriptRecord {
    /// The message's content array, in its original block order.
    pub(super) fn blocks(&self) -> &[Value] {
        match self
            .message
            .as_ref()
            .and_then(|message| message.content.as_ref())
        {
            Some(Value::Array(blocks)) => blocks,
            _ => &[],
        }
    }
}

pub(super) enum AssistantBlock<'a> {
    Text(&'a str),
    ToolUse,
}

pub(super) fn assistant_block(block: &Value) -> Option<AssistantBlock<'_>> {
    match block.get("type").and_then(Value::as_str) {
        Some("text") => block
            .get("text")
            .and_then(Value::as_str)
            .map(AssistantBlock::Text),
        Some("tool_use") => Some(AssistantBlock::ToolUse),
        _ => None,
    }
}

/// Coerce a JSON value to a plain string the way JS `String(x)` would for the
/// common cases (a `tool_result` array element's `text` field).
fn value_to_plain_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        _ => serde_json::to_string(v).unwrap_or_default(),
    }
}

/// Stringify a `tool_result` block's content: strings pass through; arrays join
/// their elements with newlines (string as-is, object's `text` field coerced,
/// else JSON); other values are JSON-encoded.
fn stringify_result(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|c| match c {
                Value::String(s) => s.clone(),
                Value::Object(_) => match c.get("text") {
                    Some(t) => value_to_plain_string(t),
                    None => serde_json::to_string(c).unwrap_or_default(),
                },
                _ => serde_json::to_string(c).unwrap_or_default(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
        None => String::new(),
    }
}

pub(crate) fn classify_tool_result(block: &Value) -> ToolResultOutcome {
    use ToolResultOutcome::*;
    if stringify_result(block.get("content")).contains("<tool_use_error>") {
        return Failed;
    }
    let content_valid = match block.get("content") {
        None | Some(Value::String(_)) => true,
        Some(Value::Array(blocks)) => {
            blocks
                .iter()
                .all(|block| match block.get("type").and_then(Value::as_str) {
                    Some("text") => block.get("text").is_some_and(Value::is_string),
                    Some(_) => true,
                    None => false,
                })
        }
        Some(_) => false,
    };
    match block.get("is_error") {
        Some(Value::Bool(true)) => Failed,
        None | Some(Value::Bool(false)) if content_valid => Succeeded,
        _ => Unknown,
    }
}

#[derive(Default)]
pub(crate) struct ToolEvidence {
    pub(crate) invocations: Vec<ToolInvocation>,
    pub(crate) outcomes: BTreeMap<u32, ToolResultOutcome>,
    pub(crate) result_boundaries: BTreeMap<u32, u32>,
}

pub(crate) fn extract_invocations(records: &[TranscriptRecord]) -> ToolEvidence {
    let mut evidence = ToolEvidence::default();
    let mut index_by_id = HashMap::new();
    let mut seen_results = HashSet::new();
    let mut ambiguous = HashSet::new();

    for record in records {
        let rtype = record.record_type.as_deref();
        let blocks = record.blocks();

        if rtype == Some("assistant") {
            for block in blocks {
                if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                    continue;
                }
                let ordinal = evidence.invocations.len();
                if let Some(id) = block.get("id").and_then(Value::as_str)
                    && let Some(previous) = index_by_id.insert(id, ordinal)
                {
                    ambiguous.insert(id);
                    evidence.outcomes.remove(&(previous as u32));
                    evidence.result_boundaries.remove(&(previous as u32));
                }
                evidence.invocations.push(ToolInvocation {
                    name: block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    args: block.get("input").cloned(),
                    result: None,
                    ordinal: ordinal as u32,
                });
            }
        } else if rtype == Some("user") {
            for block in blocks {
                if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                    continue;
                }
                let Some(id) = block.get("tool_use_id").and_then(Value::as_str) else {
                    continue;
                };
                let first_result = seen_results.insert(id);
                let Some(&idx) = index_by_id.get(id) else {
                    continue;
                };
                evidence.invocations[idx].result =
                    Some(Value::String(stringify_result(block.get("content"))));
                if first_result && !id.is_empty() && !ambiguous.contains(id) {
                    evidence
                        .outcomes
                        .insert(idx as u32, classify_tool_result(block));
                    evidence
                        .result_boundaries
                        .insert(idx as u32, evidence.invocations.len() as u32);
                } else {
                    evidence.outcomes.remove(&(idx as u32));
                    evidence.result_boundaries.remove(&(idx as u32));
                }
            }
        }
    }

    evidence
}

/// Stringified `tool_result` content by `tool_use_id`, for callers that need a
/// tool call's outcome text without walking the content blocks themselves (the
/// refusal text behind a permission denial).
pub(crate) fn tool_result_texts(records: &[TranscriptRecord]) -> HashMap<String, String> {
    let mut texts = HashMap::new();
    for record in records {
        if record.record_type.as_deref() != Some("user") {
            continue;
        }
        for block in record.blocks() {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            if let Some(id) = block.get("tool_use_id").and_then(Value::as_str) {
                texts
                    .entry(id.to_owned())
                    .and_modify(|text| *text = None)
                    .or_insert_with(|| Some(stringify_result(block.get("content"))));
            }
        }
    }
    texts
        .into_iter()
        .filter_map(|(id, text)| Some((id, text?)))
        .collect()
}

pub(crate) fn extract_events(
    records: &[TranscriptRecord],
    invocations: &[ToolInvocation],
) -> Vec<TranscriptEvent> {
    let mut tool_index = 0usize;
    let mut events = Vec::new();
    for record in records {
        if record.record_type.as_deref() != Some("assistant") {
            continue;
        }
        for block in record.blocks() {
            let ordinal = events.len() as u32;
            match assistant_block(block) {
                Some(AssistantBlock::Text(text)) => {
                    events.push(TranscriptEvent::AssistantMessage {
                        ordinal,
                        text: text.to_string(),
                    });
                }
                Some(AssistantBlock::ToolUse) => {
                    if let Some(invocation) = invocations.get(tool_index) {
                        events.push(TranscriptEvent::ToolInvocation {
                            ordinal,
                            name: invocation.name.clone(),
                            args: invocation.args.clone(),
                            result: invocation.result.clone(),
                        });
                    }
                    tool_index += 1;
                }
                _ => {}
            }
        }
    }
    events
}

/// The concatenated text blocks of the last assistant message carrying any text.
/// Shared with the `-p` stream-json parser, which uses it as the final-response
/// fallback when the terminal `result` event is absent or errored.
pub(crate) fn last_assistant_text(records: &[TranscriptRecord]) -> Option<String> {
    let mut final_text: Option<String> = None;
    for record in records {
        if record.record_type.as_deref() != Some("assistant") {
            continue;
        }
        let texts: Vec<&str> = record
            .blocks()
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect();
        if !texts.is_empty() {
            final_text = Some(texts.join("\n"));
        }
    }
    final_text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::transcript::read_jsonl;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    fn write_jsonl(path: &Path, lines: &[Value]) {
        let body = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(path, format!("{body}\n")).unwrap();
    }

    /// Read the records and run the shared tool-call extractor — the path the
    /// stream-json parser also takes.
    fn invocations(path: &Path) -> Vec<ToolInvocation> {
        extract_invocations(&read_jsonl::<TranscriptRecord>(path).unwrap()).invocations
    }

    #[test]
    fn extracts_tool_use_blocks_with_ordinal_and_args() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("simple.jsonl");
        write_jsonl(
            &path,
            &[
                json!({"type": "user", "message": {"role": "user", "content": "Run the tests"}}),
                json!({"type": "assistant", "message": {"role": "assistant", "content": [
                    {"type": "text", "text": "Running tests now."},
                    {"type": "tool_use", "id": "toolu_001", "name": "Bash", "input": {"command": "bun test"}}
                ]}}),
                json!({"type": "user", "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_001", "content": "2 pass\n0 fail"}
                ]}}),
                json!({"type": "assistant", "message": {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "toolu_002", "name": "Read", "input": {"file_path": "/tmp/x.txt"}}
                ]}}),
            ],
        );

        let result = invocations(&path);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].name, "Bash");
        assert_eq!(result[0].ordinal, 0);
        assert_eq!(result[0].args, Some(json!({"command": "bun test"})));
        assert_eq!(
            result[0].result,
            Some(Value::String("2 pass\n0 fail".into()))
        );
        assert_eq!(result[1].name, "Read");
        assert_eq!(result[1].ordinal, 1);
        assert_eq!(result[1].args, Some(json!({"file_path": "/tmp/x.txt"})));
        assert_eq!(result[1].result, None);
    }

    #[test]
    fn claude_tool_outcome_requires_a_matched_structured_result() {
        use ToolResultOutcome::*;
        for (case, block, duplicate_call, duplicate_result, expected) in [
            (
                "explicit success",
                Some(json!({"is_error": false, "content": "ok"})),
                false,
                false,
                Succeeded,
            ),
            (
                "omitted flag",
                Some(json!({"content": ""})),
                false,
                false,
                Succeeded,
            ),
            (
                "structured error",
                Some(json!({"is_error": true, "content": "Denied"})),
                false,
                false,
                Failed,
            ),
            (
                "marked error",
                Some(
                    json!({"is_error": false, "content": "<tool_use_error>Denied</tool_use_error>"}),
                ),
                false,
                false,
                Failed,
            ),
            (
                "malformed flag",
                Some(json!({"is_error": "false", "content": "ok"})),
                false,
                false,
                Unknown,
            ),
            (
                "malformed content",
                Some(json!({"content": {"text": "ok"}})),
                false,
                false,
                Unknown,
            ),
            (
                "unmatched ID",
                Some(json!({"tool_use_id": "other", "content": "ok"})),
                false,
                false,
                Unknown,
            ),
            ("no result", None, false, false, Unknown),
            (
                "duplicate call",
                Some(json!({"content": "ok"})),
                true,
                false,
                Unknown,
            ),
            (
                "duplicate result",
                Some(json!({"content": "ok"})),
                false,
                true,
                Unknown,
            ),
        ] {
            let call = json!({"type": "tool_use", "id": "w", "name": "Write",
                "input": {"file_path": "plan.md", "content": "plan"}});
            let assistant = json!({"type": "assistant", "message": {"content": [
                {"type": "text", "text": "Here is my plan"}, call
            ]}});
            let mut records = vec![assistant.clone()];
            let mut expected_text = None;
            if let Some(mut block) = block {
                block["type"] = json!("tool_result");
                if block.get("tool_use_id").is_none() {
                    block["tool_use_id"] = json!("w");
                    expected_text = Some(json!(stringify_result(block.get("content"))));
                }
                let user = json!({"type": "user", "message": {"content": [block]}});
                records.push(user.clone());
                if duplicate_result {
                    records.push(user);
                }
            }
            if duplicate_call {
                // A later duplicate also invalidates evidence already matched.
                records.push(assistant);
            }
            let dir = TempDir::new().unwrap();
            let path = dir.path().join("stream.jsonl");
            write_jsonl(&path, &records);
            let summary = super::super::stream_json::parse_claude_stream_json_full(&path).unwrap();
            assert_eq!(summary.tool_outcome(0), expected, "{case}");
            assert_eq!(summary.tool_outcome(1), Unknown, "{case}");
            assert_eq!(summary.tool_invocations[0].ordinal, 0, "{case}");
            assert_eq!(summary.tool_invocations[0].result, expected_text, "{case}");
            assert!(
                matches!(&summary.events[1], TranscriptEvent::ToolInvocation { ordinal: 1, result, .. }
                if result == &expected_text),
                "{case}"
            );
        }
    }

    #[test]
    fn returns_empty_when_no_tool_use_blocks() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("no-tools.jsonl");
        write_jsonl(
            &path,
            &[
                json!({"type": "user", "message": {"role": "user", "content": "hi"}}),
                json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "hello"}]}}),
            ],
        );
        assert_eq!(invocations(&path), vec![]);
    }

    #[test]
    fn skips_malformed_jsonl_lines() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("malformed.jsonl");
        let good_a = json!({"type": "assistant", "message": {"role": "assistant", "content": [
            {"type": "tool_use", "id": "toolu_a", "name": "Bash", "input": {"command": "ls"}}
        ]}});
        let good_b = json!({"type": "assistant", "message": {"role": "assistant", "content": [
            {"type": "tool_use", "id": "toolu_b", "name": "Read", "input": {"file_path": "/tmp"}}
        ]}});
        let body = format!("{good_a}\nnot valid json\n{good_b}\n");
        fs::write(&path, body).unwrap();

        let result = invocations(&path);
        assert_eq!(result.len(), 2);
        assert_eq!(
            result.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            vec!["Bash", "Read"]
        );
    }

    #[test]
    fn handles_tool_result_with_array_content() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("array-result.jsonl");
        write_jsonl(
            &path,
            &[
                json!({"type": "assistant", "message": {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "toolu_x", "name": "Bash", "input": {"command": "echo hi"}}
                ]}}),
                json!({"type": "user", "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_x", "content": [{"type": "text", "text": "hi"}]}
                ]}}),
            ],
        );
        let result = invocations(&path);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].result, Some(Value::String("hi".into())));
    }

    #[test]
    fn last_assistant_text_concatenates_text_of_last_assistant_message() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("final-text.jsonl");
        write_jsonl(
            &path,
            &[
                json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant", "content": [{"type": "text", "text": "intermediate"}]}}),
                json!({"type": "assistant", "message": {"id": "msg_2", "role": "assistant", "content": [
                    {"type": "text", "text": "All tests pass."},
                    {"type": "tool_use", "id": "toolu_z", "name": "Bash", "input": {"command": "true"}},
                    {"type": "text", "text": "Wrapping up."}
                ]}}),
                json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_z", "content": "ok"}]}}),
            ],
        );
        assert_eq!(
            last_assistant_text(&read_jsonl::<TranscriptRecord>(&path).unwrap()),
            Some("All tests pass.\nWrapping up.".into())
        );
    }

    #[test]
    fn last_assistant_text_is_null_when_no_assistant_text() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("no-text.jsonl");
        write_jsonl(
            &path,
            &[json!({"type": "user", "message": {"role": "user", "content": "hi"}})],
        );
        assert_eq!(
            last_assistant_text(&read_jsonl::<TranscriptRecord>(&path).unwrap()),
            None
        );
    }
}
