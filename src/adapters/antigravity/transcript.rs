//! Antigravity (`agy -p --output-format stream-json`) transcript and
//! permission-denial parsing.
//!
//! `agy -p --output-format stream-json` emits NDJSON records with `"event"` in
//! `{"init", "step_update", "result"}`. Text deltas (`agent_response`) and
//! tool lifecycle transitions (`ACTIVE` -> `DONE`/`ERROR`) arrive keyed by
//! `step_index`, while `result` carries the terminal `response`,
//! `conversation_id`, `duration_seconds`, blended-cache `usage` (also reported
//! as an input, cache-read and output breakdown), and optional
//! `denied_actions`.

use std::collections::HashMap;
use std::io;
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::adapters::TranscriptSummary;
use crate::adapters::transcript::{
    PermissionDenial, TranscriptEvent, read_jsonl, recorded_command,
};
use crate::core::{ToolInvocation, UsageTotals};
use crate::sandbox::{GUARD_REASON_PREFIX, command_arg};

const HOOK_DENIAL_PREFIX: &str = "Tool call denied by pre-tool hook: ";

/// Ordered stream item keyed by Antigravity's `step_index` while reading.
enum StepEntry {
    Assistant(String),
    Tool {
        name: String,
        args: Option<Value>,
        result: Option<Value>,
    },
}

fn tool_result_from_info(info: &Map<String, Value>) -> Option<Value> {
    if let Some(output) = info.get("output").filter(|v| !v.is_null()) {
        return Some(output.clone());
    }
    info.get("error")
        .filter(|v| !v.is_null())
        .map(|err| json!({ "error": err }))
}

fn record_assistant_step(
    record: &Value,
    step_index: u64,
    steps: &mut Vec<StepEntry>,
    index_by_step: &mut HashMap<u64, usize>,
) {
    let delta = record
        .get("text_delta")
        .and_then(Value::as_str)
        .unwrap_or("");
    if let Some(&pos) = index_by_step.get(&step_index) {
        if let StepEntry::Assistant(buf) = &mut steps[pos] {
            buf.push_str(delta);
        }
        return;
    }
    let pos = steps.len();
    steps.push(StepEntry::Assistant(delta.to_string()));
    index_by_step.insert(step_index, pos);
}

fn record_tool_step(
    record: &Value,
    step_index: u64,
    steps: &mut Vec<StepEntry>,
    index_by_step: &mut HashMap<u64, usize>,
) {
    let Some(info) = record.get("tool_info").and_then(Value::as_object) else {
        return;
    };
    let args = info.get("parameters").filter(|v| v.is_object()).cloned();
    let result = tool_result_from_info(info);

    if let Some(&pos) = index_by_step.get(&step_index) {
        if let StepEntry::Tool {
            args: prev_args,
            result: prev_result,
            ..
        } = &mut steps[pos]
        {
            if args.is_some() {
                *prev_args = args;
            }
            if result.is_some() {
                *prev_result = result;
            }
        }
        return;
    }

    let Some(name) = info.get("name").and_then(Value::as_str) else {
        return;
    };
    let pos = steps.len();
    steps.push(StepEntry::Tool {
        name: name.to_string(),
        args,
        result,
    });
    index_by_step.insert(step_index, pos);
}

fn parse_usage_tokens(result_record: &Value) -> Option<i64> {
    let usage = result_record.get("usage")?.as_object()?;
    let input = usage.get("input_tokens").and_then(Value::as_i64);
    let output = usage.get("output_tokens").and_then(Value::as_i64);
    if input.is_none() && output.is_none() {
        return None;
    }
    let cache_read = usage
        .get("cache_read_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    Some((input.unwrap_or(0) + output.unwrap_or(0) - cache_read).max(0))
}

/// The usage breakdown of a `result` record, behind the same gate as
/// [`parse_usage_tokens`]. `input_tokens` is reported with the cache reads inside
/// it, so the uncached input is the difference (clamped at zero); an absent cache
/// figure leaves the input as reported. Antigravity reports no cache write and no
/// cost.
fn parse_usage_totals(result_record: &Value) -> Option<UsageTotals> {
    let usage = result_record.get("usage")?.as_object()?;
    let figure = |key: &str| usage.get(key).and_then(Value::as_i64);
    let input = figure("input_tokens");
    let output = figure("output_tokens");
    if input.is_none() && output.is_none() {
        return None;
    }
    let cache_read = figure("cache_read_tokens");
    UsageTotals {
        input_tokens: input.map(|input| input.saturating_sub(cache_read.unwrap_or(0)).max(0)),
        cache_read_tokens: cache_read,
        output_tokens: output,
        ..Default::default()
    }
    .non_empty()
}

fn classify_denial_reason(err_type: Option<&str>, message: &str) -> Option<String> {
    if let Some(stripped) = message.strip_prefix(HOOK_DENIAL_PREFIX) {
        if stripped.starts_with(GUARD_REASON_PREFIX) {
            return Some(stripped.to_string());
        }
        return Some(message.to_string());
    }

    if matches!(
        err_type,
        Some(
            "hook_denied"
                | "plan_mode"
                | "plan_mode_denial"
                | "HeadlessDenial"
                | "headless_denial"
                | "permission_denied"
                | "PermissionDenied"
        )
    ) && !message.is_empty()
    {
        return Some(message.to_string());
    }

    let lower = message.to_ascii_lowercase();
    let is_plan_mode_refusal = lower.contains("plan mode")
        && (lower.contains("refused")
            || lower.contains("not permitted")
            || lower.contains("not available")
            || lower.contains("disallowed")
            || lower.contains("blocked")
            || lower.contains("denied"));
    let is_permission_refusal = lower.contains("requires user approval")
        || lower.contains("denied by permission")
        || lower.contains("headlessdenial");
    (is_plan_mode_refusal || is_permission_refusal).then(|| message.to_string())
}

fn sorted_object_keys(value: Option<&Value>) -> Vec<String> {
    let mut keys: Vec<String> = value
        .and_then(Value::as_object)
        .map(|obj| obj.keys().cloned().collect())
        .unwrap_or_default();
    keys.sort();
    keys
}

/// Parse an `antigravity-events.jsonl` stream into ordered tool invocations.
pub fn parse_antigravity_events(jsonl_path: &Path) -> io::Result<Vec<ToolInvocation>> {
    parse_antigravity_events_full(jsonl_path).map(|summary| summary.tool_invocations)
}

/// Parse an `antigravity-events.jsonl` stream into a full [`TranscriptSummary`].
pub fn parse_antigravity_events_full(jsonl_path: &Path) -> io::Result<TranscriptSummary> {
    let records = read_jsonl::<Value>(jsonl_path)?;
    let mut steps: Vec<StepEntry> = Vec::new();
    let mut index_by_step: HashMap<u64, usize> = HashMap::new();
    let mut session_id: Option<String> = None;
    let mut result_response: Option<String> = None;
    let mut total_tokens: Option<i64> = None;
    let mut usage: Option<UsageTotals> = None;
    let mut duration_ms: Option<i64> = None;

    for record in &records {
        match record.get("event").and_then(Value::as_str) {
            Some("init") => {
                if let Some(id) = record.get("conversation_id").and_then(Value::as_str) {
                    session_id = Some(id.to_string());
                }
            }
            Some("step_update") => {
                let Some(step_index) = record.get("step_index").and_then(Value::as_u64) else {
                    continue;
                };
                match record.get("step_type").and_then(Value::as_str) {
                    Some("agent_response") => {
                        record_assistant_step(record, step_index, &mut steps, &mut index_by_step);
                    }
                    Some("tool") => {
                        record_tool_step(record, step_index, &mut steps, &mut index_by_step);
                    }
                    _ => {}
                }
            }
            Some("result") => {
                if let Some(id) = record.get("conversation_id").and_then(Value::as_str) {
                    session_id = Some(id.to_string());
                }
                if let Some(resp) = record
                    .get("response")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    result_response = Some(resp.to_string());
                }
                if let Some(tokens) = parse_usage_tokens(record) {
                    total_tokens = Some(tokens);
                    usage = parse_usage_totals(record);
                }
                if let Some(secs) = record.get("duration_seconds").and_then(Value::as_f64) {
                    duration_ms = Some((secs * 1000.0).round() as i64);
                }
            }
            _ => {}
        }
    }

    let mut tool_invocations = Vec::new();
    let mut events = Vec::new();
    let mut last_assistant_text = None;

    for step in steps {
        match step {
            StepEntry::Assistant(text) if !text.is_empty() => {
                last_assistant_text = Some(text.clone());
                let ordinal = events.len() as u32;
                events.push(TranscriptEvent::AssistantMessage { ordinal, text });
            }
            StepEntry::Assistant(_) => {}
            StepEntry::Tool { name, args, result } => {
                let inv_ordinal = tool_invocations.len() as u32;
                tool_invocations.push(ToolInvocation {
                    name: name.clone(),
                    args: args.clone(),
                    result: result.clone(),
                    ordinal: inv_ordinal,
                });
                let event_ordinal = events.len() as u32;
                events.push(TranscriptEvent::ToolInvocation {
                    ordinal: event_ordinal,
                    name,
                    args,
                    result,
                });
            }
        }
    }

    Ok(TranscriptSummary {
        tool_outcomes: Default::default(),
        tool_result_boundaries: Default::default(),
        tool_invocations,
        events,
        session_id,
        total_tokens,
        usage,
        duration_ms,
        final_text: result_response.or(last_assistant_text),
    })
}

/// Parse tool calls refused by a pre-tool hook, plan mode, or headless
/// permissions from an `antigravity-events.jsonl` stream.
pub fn parse_antigravity_permission_denials(
    jsonl_path: &Path,
) -> io::Result<Vec<PermissionDenial>> {
    let records = match read_jsonl::<Value>(jsonl_path) {
        Ok(records) => records,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };

    let mut denials: Vec<PermissionDenial> = Vec::new();
    let mut push_unique = |denial: PermissionDenial| {
        if !denials.contains(&denial) {
            denials.push(denial);
        }
    };

    for record in &records {
        match record.get("event").and_then(Value::as_str) {
            Some("step_update")
                if record.get("step_type").and_then(Value::as_str) == Some("tool") =>
            {
                let Some(info) = record.get("tool_info").and_then(Value::as_object) else {
                    continue;
                };
                let Some(error_val) = info.get("error").filter(|v| !v.is_null()) else {
                    continue;
                };
                let (err_type, message) = match error_val {
                    Value::Object(obj) => (
                        obj.get("type").and_then(Value::as_str),
                        obj.get("message").and_then(Value::as_str).unwrap_or(""),
                    ),
                    Value::String(msg) => (None, msg.as_str()),
                    _ => continue,
                };
                let Some(reason) = classify_denial_reason(err_type, message) else {
                    continue;
                };
                let Some(tool) = info.get("name").and_then(Value::as_str) else {
                    continue;
                };
                push_unique(PermissionDenial {
                    call_id: None,
                    tool: tool.to_string(),
                    reason: Some(reason),
                    input_keys: sorted_object_keys(info.get("parameters")),
                    command: recorded_command(tool, info.get("parameters").and_then(command_arg)),
                });
            }
            Some("result") => {
                let Some(actions) = record.get("denied_actions").and_then(Value::as_array) else {
                    continue;
                };
                for action in actions {
                    let Some(obj) = action.as_object() else {
                        continue;
                    };
                    let Some(tool) = obj
                        .get("tool_name")
                        .or_else(|| obj.get("tool"))
                        .and_then(Value::as_str)
                    else {
                        continue;
                    };
                    let raw_reason = obj
                        .get("reason")
                        .or_else(|| obj.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let reason = if raw_reason.is_empty() {
                        None
                    } else {
                        Some(
                            classify_denial_reason(None, raw_reason)
                                .unwrap_or_else(|| raw_reason.to_string()),
                        )
                    };
                    let params = obj
                        .get("parameters")
                        .or_else(|| obj.get("input"))
                        .or_else(|| obj.get("args"));
                    push_unique(PermissionDenial {
                        call_id: None,
                        tool: tool.to_string(),
                        reason,
                        input_keys: sorted_object_keys(params),
                        command: recorded_command(tool, params.and_then(command_arg)),
                    });
                }
            }
            _ => {}
        }
    }

    Ok(denials)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::transcript::TranscriptEvent;
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn write_events(lines: &[Value]) -> (TempDir, PathBuf) {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("antigravity-events.jsonl");
        let body = lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, format!("{body}\n")).unwrap();
        (dir, path)
    }

    #[test]
    fn aggregates_assistant_deltas_pairs_tool_steps_and_parses_result_summary() {
        let (_dir, path) = write_events(&[
            json!({
                "event": "init",
                "conversation_id": "conv-123",
                "model": "gemini-3-flash"
            }),
            json!({
                "event": "step_update",
                "step_index": 0,
                "step_type": "agent_response",
                "status": "ACTIVE",
                "text_delta": "Hello "
            }),
            json!({
                "event": "step_update",
                "step_index": 0,
                "step_type": "agent_response",
                "status": "DONE",
                "text_delta": "world"
            }),
            json!({
                "event": "step_update",
                "step_index": 1,
                "step_type": "tool",
                "status": "ACTIVE",
                "tool_info": {
                    "name": "read_file",
                    "parameters": { "Path": "/work/SKILL.md" }
                }
            }),
            json!({
                "event": "step_update",
                "step_index": 1,
                "step_type": "tool",
                "status": "DONE",
                "tool_info": {
                    "name": "read_file",
                    "parameters": { "Path": "/work/SKILL.md" },
                    "output": "---\nname: demo\n---"
                }
            }),
            json!({
                "event": "step_update",
                "step_index": 2,
                "step_type": "tool",
                "status": "ERROR",
                "tool_info": {
                    "name": "run_command",
                    "parameters": { "CommandLine": "false" },
                    "error": { "type": "execution_error", "message": "exit status 1" }
                }
            }),
            json!({
                "event": "result",
                "conversation_id": "conv-123",
                "response": "Final summary.",
                "duration_seconds": 1.256,
                "usage": {
                    "input_tokens": 1200,
                    "output_tokens": 300,
                    "cache_read_tokens": 500
                }
            }),
        ]);

        let summary = parse_antigravity_events_full(&path).unwrap();
        assert_eq!(summary.session_id.as_deref(), Some("conv-123"));
        assert_eq!(summary.final_text.as_deref(), Some("Final summary."));
        assert_eq!(summary.duration_ms, Some(1256));
        assert_eq!(summary.total_tokens, Some(1000));

        assert_eq!(summary.tool_invocations.len(), 2);
        assert_eq!(summary.tool_invocations[0].name, "read_file");
        assert_eq!(
            summary.tool_invocations[0].args,
            Some(json!({ "Path": "/work/SKILL.md" }))
        );
        assert_eq!(
            summary.tool_invocations[0].result,
            Some(json!("---\nname: demo\n---"))
        );
        assert_eq!(summary.tool_invocations[1].name, "run_command");
        assert_eq!(
            summary.tool_invocations[1].result,
            Some(json!({ "error": { "type": "execution_error", "message": "exit status 1" } }))
        );

        assert_eq!(
            summary.events,
            vec![
                TranscriptEvent::AssistantMessage {
                    ordinal: 0,
                    text: "Hello world".to_string(),
                },
                TranscriptEvent::ToolInvocation {
                    ordinal: 1,
                    name: "read_file".to_string(),
                    args: Some(json!({ "Path": "/work/SKILL.md" })),
                    result: Some(json!("---\nname: demo\n---")),
                },
                TranscriptEvent::ToolInvocation {
                    ordinal: 2,
                    name: "run_command".to_string(),
                    args: Some(json!({ "CommandLine": "false" })),
                    result: Some(json!({
                        "error": { "type": "execution_error", "message": "exit status 1" }
                    })),
                },
            ]
        );
    }

    #[test]
    fn falls_back_to_last_assistant_message_when_result_response_is_absent_or_empty() {
        let (_dir, path) = write_events(&[
            json!({
                "event": "init",
                "conversation_id": "conv-fallback"
            }),
            json!({
                "event": "step_update",
                "step_index": 0,
                "step_type": "agent_response",
                "status": "DONE",
                "text_delta": "First message"
            }),
            json!({
                "event": "step_update",
                "step_index": 1,
                "step_type": "agent_response",
                "status": "DONE",
                "text_delta": "Second message"
            }),
            json!({
                "event": "result",
                "response": "",
                "usage": {
                    "input_tokens": 100,
                    "output_tokens": 20,
                    "cache_read_tokens": 500
                }
            }),
        ]);

        let summary = parse_antigravity_events_full(&path).unwrap();
        assert_eq!(summary.session_id.as_deref(), Some("conv-fallback"));
        assert_eq!(summary.final_text.as_deref(), Some("Second message"));
        assert_eq!(summary.total_tokens, Some(0));
    }

    #[test]
    fn missing_events_file_yields_no_permission_denials() {
        let dir = TempDir::new().unwrap();
        let denials =
            parse_antigravity_permission_denials(&dir.path().join("missing.jsonl")).unwrap();
        assert!(denials.is_empty());
    }

    #[test]
    fn extracts_guard_operator_plan_and_headless_denials_skipping_runtime_errors_and_dups() {
        let (_dir, path) = write_events(&[
            json!({
                "event": "step_update",
                "step_index": 0,
                "step_type": "tool",
                "status": "ERROR",
                "tool_info": {
                    "name": "write_file",
                    "parameters": { "Path": "/outside/a.txt", "Content": "hi" },
                    "error": {
                        "type": "hook_denied",
                        "message": "Tool call denied by pre-tool hook: eval guard: blocked write_file outside sandbox"
                    }
                }
            }),
            json!({
                "event": "step_update",
                "step_index": 1,
                "step_type": "tool",
                "status": "ERROR",
                "tool_info": {
                    "name": "run_command",
                    "parameters": { "CommandLine": "rm -rf /", "Cwd": "/work" },
                    "error": {
                        "type": "hook_denied",
                        "message": "Tool call denied by pre-tool hook: operator blocked rm"
                    }
                }
            }),
            json!({
                "event": "step_update",
                "step_index": 2,
                "step_type": "tool",
                "status": "ERROR",
                "tool_info": {
                    "name": "edit_file",
                    "parameters": { "Target": "a", "Path": "/work/f.rs" },
                    "error": {
                        "type": "plan_mode",
                        "message": "Editing tools are refused while plan mode is on."
                    }
                }
            }),
            json!({
                "event": "step_update",
                "step_index": 3,
                "step_type": "tool",
                "status": "ERROR",
                "tool_info": {
                    "name": "run_command",
                    "parameters": { "CommandLine": "curl https://example.com" },
                    "error": {
                        "type": "HeadlessDenial",
                        "message": "Action requires user approval in headless mode"
                    }
                }
            }),
            json!({
                "event": "step_update",
                "step_index": 4,
                "step_type": "tool",
                "status": "ERROR",
                "tool_info": {
                    "name": "read_file",
                    "parameters": { "Path": "/work/missing.txt" },
                    "error": {
                        "type": "tool_error",
                        "message": "file does not exist: ENOENT"
                    }
                }
            }),
            json!({
                "event": "result",
                "denied_actions": [
                    {
                        "tool_name": "edit_file",
                        "reason": "Editing tools are refused while plan mode is on.",
                        "parameters": { "Path": "/work/f.rs", "Target": "a" }
                    },
                    {
                        "tool": "write_to_file",
                        "message": "Tool is not permitted in plan mode",
                        "parameters": { "TargetFile": "/work/g.rs", "Overwrite": true }
                    }
                ]
            }),
        ]);

        let denials = parse_antigravity_permission_denials(&path).unwrap();
        assert_eq!(
            denials,
            vec![
                PermissionDenial {
                    call_id: None,
                    tool: "write_file".to_string(),
                    reason: Some("eval guard: blocked write_file outside sandbox".to_string()),
                    input_keys: vec!["Content".to_string(), "Path".to_string()],
                    command: None,
                },
                PermissionDenial {
                    call_id: None,
                    tool: "run_command".to_string(),
                    reason: Some(
                        "Tool call denied by pre-tool hook: operator blocked rm".to_string()
                    ),
                    input_keys: vec!["CommandLine".to_string(), "Cwd".to_string()],
                    command: Some("rm -rf /".to_string()),
                },
                PermissionDenial {
                    call_id: None,
                    tool: "edit_file".to_string(),
                    reason: Some("Editing tools are refused while plan mode is on.".to_string()),
                    input_keys: vec!["Path".to_string(), "Target".to_string()],
                    command: None,
                },
                PermissionDenial {
                    call_id: None,
                    tool: "run_command".to_string(),
                    reason: Some("Action requires user approval in headless mode".to_string()),
                    input_keys: vec!["CommandLine".to_string()],
                    command: Some("curl https://example.com".to_string()),
                },
                PermissionDenial {
                    call_id: None,
                    tool: "write_to_file".to_string(),
                    reason: Some("Tool is not permitted in plan mode".to_string()),
                    input_keys: vec!["Overwrite".to_string(), "TargetFile".to_string()],
                    command: None,
                },
            ]
        );
    }

    #[test]
    fn a_shell_denial_seen_in_a_step_and_in_the_result_collapses_to_one_record_with_its_command() {
        let message = "Action requires user approval in headless mode";
        let parameters = json!({ "CommandLine": "curl https://example.com" });
        let (_dir, path) = write_events(&[
            json!({
                "event": "step_update",
                "step_index": 0,
                "step_type": "tool",
                "status": "ERROR",
                "tool_info": {
                    "name": "run_command",
                    "parameters": parameters,
                    "error": { "type": "HeadlessDenial", "message": message }
                }
            }),
            json!({
                "event": "result",
                "denied_actions": [{
                    "tool_name": "run_command",
                    "reason": message,
                    "parameters": parameters
                }]
            }),
        ]);

        let denials = parse_antigravity_permission_denials(&path).unwrap();
        assert_eq!(denials.len(), 1, "{denials:?}");
        assert_eq!(
            denials[0].command.as_deref(),
            Some("curl https://example.com")
        );
    }

    #[test]
    fn usage_subtracts_cache_reads_from_input() {
        let (_dir, path) = write_events(&[json!({
            "event": "result",
            "response": "Done.",
            "usage": {"input_tokens": 100, "output_tokens": 20, "cache_read_tokens": 75}
        })]);

        let summary = parse_antigravity_events_full(&path).unwrap();
        assert_eq!(
            summary.usage,
            Some(UsageTotals {
                input_tokens: Some(25),
                cache_read_tokens: Some(75),
                output_tokens: Some(20),
                ..Default::default()
            })
        );
        assert_eq!(summary.total_tokens, Some(45));
    }

    #[test]
    fn usage_is_none_when_input_and_output_are_both_absent() {
        let (_dir, path) = write_events(&[json!({
            "event": "result",
            "response": "Done.",
            "usage": {"cache_read_tokens": 75}
        })]);

        let summary = parse_antigravity_events_full(&path).unwrap();
        assert_eq!(summary.usage, None);
        assert_eq!(summary.total_tokens, None);
    }
}
