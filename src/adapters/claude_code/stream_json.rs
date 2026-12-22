//! Claude Code `-p --output-format stream-json` transcript parsing.
//!
//! Parses the newline-delimited JSON event stream that `claude -p
//! --output-format stream-json --verbose` writes (captured per task as
//! `outputs/claude-events.jsonl`). The `assistant`/`user` events wrap a full
//! Anthropic Messages object under `message`, so tool-call extraction is shared
//! with the [`transcript`](super::transcript) record
//! types. A terminal `result` event carries the authoritative final
//! text, wall-clock duration, token usage, per-invocation cost, and the tool
//! calls the CLI refused to run. `system`, `rate_limit_event`, and any other non-message events are
//! ignored (they don't deserialize into an assistant/user record, so the shared
//! extractor skips them).

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::core::{ToolInvocation, UsageTotals};
use crate::sandbox::{GUARD_REASON_PREFIX, command_arg};

use crate::adapters::transcript::{
    LoadedPlugin, McpEvidence, McpServer, PermissionDenial, SessionSurface, TranscriptEvent,
    TranscriptSummary, read_jsonl, recorded_command,
};

use super::transcript::{
    TranscriptRecord, UsageRecord, extract_events, extract_invocations, last_assistant_text,
    tool_result_texts,
};

/// The terminal `{"type":"result", …}` event of a `-p` stream-json run.
#[derive(Debug, serde::Deserialize)]
pub(super) struct ResultEvent {
    #[serde(default)]
    pub(super) result: Option<String>,
    #[serde(default)]
    duration_ms: Option<i64>,
    #[serde(default)]
    pub(super) is_error: Option<bool>,
    #[serde(default)]
    usage: Option<UsageRecord>,
    /// Spend by model for this invocation only. `total_cost_usd` and `modelUsage` are cumulative on a
    /// resumed session and are deliberately not read.
    #[serde(default)]
    model_usage_since_last_result: Option<Value>,
    /// Tool calls the CLI refused to run. Absent on builds that predate the
    /// field, empty when everything the agent asked for was permitted.
    #[serde(default)]
    permission_denials: Vec<DenialEntry>,
}

/// One refused tool call inside [`ResultEvent::permission_denials`].
#[derive(Debug, serde::Deserialize)]
struct DenialEntry {
    #[serde(default)]
    tool_name: String,
    #[serde(default)]
    tool_use_id: Option<Value>,
    #[serde(default)]
    tool_input: Option<Value>,
}

/// Read the stream into records, keeping the terminal `result` event separately.
/// Lines that don't shape into a record are skipped rather than failing the
/// parse.
fn read_stream(
    path: &Path,
) -> io::Result<(Vec<Value>, Vec<TranscriptRecord>, Option<ResultEvent>)> {
    let values = read_jsonl::<Value>(path)?;
    let mut records: Vec<TranscriptRecord> = Vec::new();
    let mut result_event: Option<ResultEvent> = None;
    for value in &values {
        let Ok(record) = TranscriptRecord::deserialize(value) else {
            continue;
        };
        if record.record_type.as_deref() == Some("result") {
            result_event = ResultEvent::deserialize(value).ok();
        }
        records.push(record);
    }
    Ok((values, records, result_event))
}

/// The invocation's cost in US dollars: the `costUSD` of every model entry in
/// `model_usage_since_last_result`, summed. `None` when the value is absent, is not
/// an object, or no entry carries a `costUSD` number.
fn cost_since_last_result(value: Option<&Value>) -> Option<f64> {
    value?
        .as_object()?
        .values()
        .filter_map(|model| model.get("costUSD").and_then(Value::as_f64))
        .fold(None, |sum, cost| Some(sum.unwrap_or(0.0) + cost))
}

/// The token and cost breakdown the `result` event reports for this invocation.
fn usage_of(event: &ResultEvent) -> Option<UsageTotals> {
    let usage = event.usage.as_ref();
    UsageTotals {
        input_tokens: usage.and_then(|u| u.input_tokens),
        cache_write_tokens: usage.and_then(|u| u.cache_creation_input_tokens),
        cache_read_tokens: usage.and_then(|u| u.cache_read_input_tokens),
        output_tokens: usage.and_then(|u| u.output_tokens),
        cost_usd: cost_since_last_result(event.model_usage_since_last_result.as_ref()),
    }
    .non_empty()
}

/// Parse the event stream into ordered tool invocations. Reuses the shared
/// extractor: non-message events deserialize into records the extractor skips.
pub fn parse_claude_stream_json(path: &Path) -> io::Result<Vec<ToolInvocation>> {
    Ok(extract_invocations(&read_jsonl::<TranscriptRecord>(path)?).invocations)
}

/// Parse the event stream into a full [`TranscriptSummary`]. Final text,
/// duration, token totals, and the usage breakdown come from the terminal `result`
/// event; on a missing or errored `result` the final text falls back to the last
/// assistant message's text, and duration/tokens/usage fall back to `None`.
pub fn parse_claude_stream_json_full(path: &Path) -> io::Result<TranscriptSummary> {
    let (values, records, result_event) = read_stream(path)?;

    let total_tokens = result_event
        .as_ref()
        .and_then(|e| e.usage.as_ref())
        .map(|u| {
            u.input_tokens.unwrap_or(0)
                + u.output_tokens.unwrap_or(0)
                + u.cache_creation_input_tokens.unwrap_or(0)
                + u.cache_read_input_tokens.unwrap_or(0)
        });
    let duration_ms = result_event.as_ref().and_then(|e| e.duration_ms);
    let final_text = match &result_event {
        Some(ev) if ev.is_error != Some(true) => {
            ev.result.clone().or_else(|| last_assistant_text(&records))
        }
        _ => last_assistant_text(&records),
    };
    let session_id = values.iter().find_map(|value| {
        (value.get("type").and_then(Value::as_str) == Some("system"))
            .then(|| value.get("session_id").and_then(Value::as_str))
            .flatten()
            .map(str::to_string)
    });
    let evidence = extract_invocations(&records);
    let mut events = extract_events(&records, &evidence.invocations);
    if let Some(text) = &final_text {
        let last_matches = events.iter().rev().find_map(|event| match event {
            TranscriptEvent::AssistantMessage { text, .. } => Some(text),
            TranscriptEvent::ToolInvocation { .. } => None,
        }) == Some(text);
        if !last_matches {
            events.push(TranscriptEvent::AssistantMessage {
                ordinal: events.len() as u32,
                text: text.clone(),
            });
        }
    }

    Ok(TranscriptSummary {
        tool_invocations: evidence.invocations,
        tool_outcomes: evidence.outcomes,
        tool_result_boundaries: evidence.result_boundaries,
        events,
        session_id,
        total_tokens,
        usage: result_event.as_ref().and_then(usage_of),
        duration_ms,
        final_text,
    })
}

/// The session's advertised skill/plugin surface, from the `system`/`init`
/// event's `skills` and `plugins` arrays.
///
/// `Ok(None)` means the capture reports nothing knowable — no `init` event, or an
/// `init` event from a CLI predating these fields. That is deliberately distinct
/// from `Some` with empty vectors, which is the harness stating that nothing was
/// loaded. Only the latter can refute a shadow finding.
///
/// Matches on `subtype == "init"` rather than `type == "system"` alone: a guarded
/// dispatch opens with `hook_started`/`hook_response` system events, so the
/// looser predicate reads the wrong record. The last matching record that
/// positively reports at least one roster array wins, which means a later
/// roster-less init event cannot erase earlier evidence.
pub fn parse_claude_session_surface(path: &Path) -> io::Result<Option<SessionSurface>> {
    let values = read_jsonl::<Value>(path)?;
    let Some(init) = values.iter().rev().find(|value| {
        value.get("type").and_then(Value::as_str) == Some("system")
            && value.get("subtype").and_then(Value::as_str) == Some("init")
            && (value.get("skills").and_then(Value::as_array).is_some()
                || value.get("plugins").and_then(Value::as_array).is_some())
    }) else {
        return Ok(None);
    };
    let skills = init.get("skills").and_then(Value::as_array);
    let plugins = init.get("plugins").and_then(Value::as_array);
    Ok(Some(SessionSurface {
        advertised_skills: skills
            .map(|skills| {
                skills
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        loaded_plugins: plugins
            .map(|plugins| plugins.iter().filter_map(loaded_plugin).collect())
            .unwrap_or_default(),
        mcp_servers: Vec::new(),
    }))
}

/// One `init.plugins` entry. Objects carry `name`/`source`/`version`; a bare
/// string is accepted as the name so a shape change degrades rather than drops
/// the entry.
fn loaded_plugin(value: &Value) -> Option<LoadedPlugin> {
    if let Some(name) = value.as_str() {
        return Some(LoadedPlugin {
            name: name.to_string(),
            source: None,
            version: None,
        });
    }
    Some(LoadedPlugin {
        name: value.get("name").and_then(Value::as_str)?.to_string(),
        source: value
            .get("source")
            .and_then(Value::as_str)
            .map(str::to_string),
        version: value
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

/// The MCP servers a capture showed, from two `system` events.
///
/// - The last `init` event with an `mcp_servers` array: each entry with a string
///   `name` becomes an [`McpEvidence::Init`] server carrying the reported
///   `status` and `source`.
/// - Every `commands_changed` event: a `mcp__<id>__<prompt>` command names the
///   server `<id>`. Each event is a full command list rather than a delta, so
///   the ids are unioned across events. Their [`McpEvidence::CommandsChanged`]
///   entries carry no status or source.
///
/// A server both events showed is listed once, as `init`; the two spell the name
/// differently (`claude.ai Notion` against `claude_ai_Notion`), so they are matched
/// by [`loose_key`]. `init` servers come first in stream order, then the
/// commands-derived ids in ascending order.
///
/// The result is a lower bound. The `init` event is written before account
/// connectors attach, and `commands_changed` shows only servers that expose
/// prompts, so an empty result never means that no server loaded.
pub fn parse_claude_mcp_servers(path: &Path) -> io::Result<Vec<McpServer>> {
    let values = read_jsonl::<Value>(path)?;

    let mut servers: Vec<McpServer> = values
        .iter()
        .rev()
        .filter(|value| is_system_event(value, "init"))
        .find_map(|init| init.get("mcp_servers").and_then(Value::as_array))
        .map(|entries| entries.iter().filter_map(init_mcp_server).collect())
        .unwrap_or_default();

    let init_keys: Vec<String> = servers
        .iter()
        .map(|server| loose_key(&server.name))
        .collect();
    let prompt_servers: BTreeSet<&str> = values
        .iter()
        .filter(|value| is_system_event(value, "commands_changed"))
        .filter_map(|value| value.get("commands").and_then(Value::as_array))
        .flatten()
        .filter_map(|command| command.get("name").and_then(Value::as_str))
        .filter_map(mcp_prompt_server)
        .collect();
    servers.extend(
        prompt_servers
            .into_iter()
            .filter(|id| !init_keys.contains(&loose_key(id)))
            .map(|id| McpServer {
                name: id.to_string(),
                status: None,
                source: None,
                evidence: McpEvidence::CommandsChanged,
            }),
    );
    Ok(servers)
}

fn is_system_event(value: &Value, subtype: &str) -> bool {
    value.get("type").and_then(Value::as_str) == Some("system")
        && value.get("subtype").and_then(Value::as_str) == Some(subtype)
}

/// One `init.mcp_servers` entry. `name` is required; `status` and `source` pass
/// through verbatim when they are strings.
fn init_mcp_server(value: &Value) -> Option<McpServer> {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
    Some(McpServer {
        name: text("name")?,
        status: text("status"),
        source: text("source"),
        evidence: McpEvidence::Init,
    })
}

/// The server id of an MCP prompt command named `mcp__<id>__<prompt>`. Anything
/// else is `None`, including the built-in `/mcp` command and a name with no
/// second `__` or an empty id.
fn mcp_prompt_server(command_name: &str) -> Option<&str> {
    let (id, _prompt) = command_name.strip_prefix("mcp__")?.split_once("__")?;
    (!id.is_empty()).then_some(id)
}

/// The name reduced to its lowercase ASCII alphanumerics. Claude normalizes a
/// server name into the `<id>` of its prompt commands by rules that differ per
/// source (`claude.ai langfuse (2)` becomes `claude_ai_langfuse_2`), so a plain
/// character replacement does not reproduce them; comparing these keys does.
fn loose_key(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Claude Code wraps a PreToolUse hook's output as
/// `PreToolUse:<Tool> hook error: <output>`. When that output is the eval
/// guard's own message, return the message so the pipeline can attribute it by
/// [`GUARD_REASON_PREFIX`]; any other reason is returned verbatim.
fn unwrap_guard_hook_error(reason: &str) -> String {
    reason
        .strip_prefix("PreToolUse:")
        .and_then(|rest| rest.split_once(" hook error: "))
        .map(|(_, output)| output)
        .filter(|output| output.starts_with(GUARD_REASON_PREFIX))
        .unwrap_or(reason)
        .to_string()
}

/// Parse the tool calls the CLI refused to run. The terminal `result` event
/// reports them structurally in `permission_denials` — no refusal-text matching
/// needed — and each entry's refusal reason is recovered from the `tool_result`
/// block its `tool_use_id` points at. Eval write-guard blocks land here too: the
/// guard denies through a PreToolUse hook, which Claude Code reports like any
/// other refusal, so the reason is kept verbatim for the pipeline to attribute.
///
/// An absent `permission_denials` field (builds predating it), a run where
/// nothing was refused, and a run that never reached a `result` event all yield
/// an empty vec.
pub fn parse_claude_permission_denials(path: &Path) -> io::Result<Vec<PermissionDenial>> {
    let (_, records, result_event) = read_stream(path)?;
    let Some(result_event) = result_event else {
        return Ok(Vec::new());
    };
    if result_event.permission_denials.is_empty() {
        return Ok(Vec::new());
    }

    let reasons = tool_result_texts(&records);
    Ok(result_event
        .permission_denials
        .iter()
        .map(|entry| {
            let mut input_keys = entry
                .tool_input
                .as_ref()
                .and_then(Value::as_object)
                .map(|input| input.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default();
            input_keys.sort();
            let call_id = entry
                .tool_use_id
                .as_ref()
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty());
            PermissionDenial {
                call_id: call_id.map(str::to_owned),
                tool: entry.tool_name.clone(),
                reason: call_id
                    .and_then(|id| reasons.get(id))
                    .map(|reason| unwrap_guard_hook_error(reason)),
                input_keys,
                command: recorded_command(
                    &entry.tool_name,
                    entry.tool_input.as_ref().and_then(command_arg),
                ),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "stream_json_usage_tests.rs"]
mod usage_tests;
