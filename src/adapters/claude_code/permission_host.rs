//! The permission host: an MCP server that decides Claude Code's permission requests.
//!
//! `claude --permission-prompt-tool mcp__<server>__decide` sends each request it would otherwise
//! ask a user about to this server's one tool, including questions (`AskUserQuestion`) and plan
//! approvals (`ExitPlanMode`), which headless sessions cannot otherwise answer. [`policy`] decides
//! them and [`log`] records them; everything specific to MCP is in this file.
//!
//! The protocol is newline-delimited JSON-RPC 2.0 over stdio, one request at a time in the order
//! received. `docs/claude-notes.md` records the behavior this was traced against.

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

mod log;
mod policy;

pub(crate) use log::DecisionLog;
pub(crate) use policy::HostPolicy;
use policy::{Outcome, PermissionRequest};

/// Why the host stopped. Each one ends it without a reply to the request at hand, so nothing is
/// granted that the log does not show.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PermissionHostError {
    #[error("could not read permission policy {}: {source}", path.display())]
    PolicyUnreadable { path: PathBuf, source: io::Error },
    #[error("invalid permission policy {}: {source}", path.display())]
    InvalidPolicy {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("permission log {}: {source}", path.display())]
    Log { path: PathBuf, source: io::Error },
    #[error("permission log {}:{line} is not a valid record: {source}", path.display())]
    CorruptLog {
        path: PathBuf,
        line: usize,
        source: serde_json::Error,
    },
    #[error("permission log {} ends in an incomplete record", path.display())]
    IncompleteLog { path: PathBuf },
    #[error("permission host connection: {0}")]
    Connection(#[source] io::Error),
}

/// The host's one tool.
const TOOL: &str = "decide";
/// The handshake versions the host can speak, newest last. They agree on everything it uses.
const PROTOCOL_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;

impl HostPolicy {
    pub(crate) fn load(path: &Path) -> Result<Self, PermissionHostError> {
        let contents =
            fs::read_to_string(path).map_err(|source| PermissionHostError::PolicyUnreadable {
                path: path.to_path_buf(),
                source,
            })?;
        serde_json::from_str(&contents).map_err(|source| PermissionHostError::InvalidPolicy {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// Answer requests from `input` on `output` until `input` ends.
pub(crate) fn serve(
    input: impl BufRead,
    mut output: impl Write,
    policy: &HostPolicy,
    log: &mut DecisionLog,
) -> Result<(), PermissionHostError> {
    for line in input.split(b'\n') {
        let line = line.map_err(PermissionHostError::Connection)?;
        // There is no request to answer in a line that is not JSON, so it is skipped, as the
        // official MCP SDKs do.
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let Some(reply) = respond(&message, policy, log)? {
            writeln!(output, "{reply}")
                .and_then(|()| output.flush())
                .map_err(PermissionHostError::Connection)?;
        }
    }
    Ok(())
}

/// The reply to one message. `None` for a notification, which takes none.
fn respond(
    message: &Value,
    policy: &HostPolicy,
    log: &mut DecisionLog,
) -> Result<Option<Value>, PermissionHostError> {
    let id = message.get("id");
    let usable_id = id.filter(|id| id.is_string() || id.is_number());
    let method = message.get("method").and_then(Value::as_str);
    let (id, method) = match (id, usable_id, method) {
        (_, Some(id), Some(method)) => (id, method),
        (None, _, Some(_)) => return Ok(None),
        _ => {
            let id = usable_id.unwrap_or(&Value::Null);
            return Ok(Some(error(id, INVALID_REQUEST, "Invalid request")));
        }
    };
    let params = message.get("params").unwrap_or(&Value::Null);
    Ok(Some(match method {
        "initialize" => result(id, handshake(params)),
        "ping" => result(id, json!({})),
        "tools/list" => result(id, json!({"tools": [tool()]})),
        "tools/call" => match params.get("name").and_then(Value::as_str) {
            Some(TOOL) => {
                let arguments = params.get("arguments").unwrap_or(&Value::Null);
                let verdict = decide_and_log(arguments, policy, log)?;
                // Claude Code reads the decision from one text block and rejects it when
                // `structuredContent` is present.
                let content = json!({"type": "text", "text": verdict.to_string()});
                result(id, json!({"content": [content]}))
            }
            Some(other) => error(id, INVALID_PARAMS, &format!("Unknown tool: {other}")),
            None => error(id, INVALID_PARAMS, "Missing tool name"),
        },
        other => error(id, METHOD_NOT_FOUND, &format!("Method not found: {other}")),
    }))
}

/// Decide one request and log it, in the form Claude Code expects back.
fn decide_and_log(
    arguments: &Value,
    policy: &HostPolicy,
    log: &mut DecisionLog,
) -> Result<Value, PermissionHostError> {
    let request = PermissionRequest::from_arguments(arguments);
    log.record_request(&request)?;
    let decision = policy::decide(policy, log.history(), &request);
    log.record_decision(&request, &decision)?;
    Ok(match decision.outcome {
        Outcome::Answer(reply) => {
            let mut input = request.input;
            input["answers"] = json!({});
            input["response"] = json!(reply);
            json!({"behavior": "allow", "updatedInput": input})
        }
        // The input is not sent back: Claude Code rejects a decision near 40 KB, which a long
        // plan can reach.
        Outcome::Approve => json!({"behavior": "allow"}),
        Outcome::Deny(message) => json!({"behavior": "deny", "message": message}),
    })
}

fn handshake(params: &Value) -> Value {
    let latest = PROTOCOL_VERSIONS[PROTOCOL_VERSIONS.len() - 1];
    let version = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .filter(|requested| PROTOCOL_VERSIONS.contains(requested))
        .unwrap_or(latest);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": "eval-magic", "version": env!("CARGO_PKG_VERSION")}
    })
}

fn tool() -> Value {
    json!({
        "name": TOOL,
        "description": "Decide a permission request.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "tool_name": {"type": "string"},
                "input": {"type": "object"},
                "tool_use_id": {"type": "string"}
            },
            "required": ["tool_name", "input"]
        }
    })
}

fn result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn approve() -> HostPolicy {
        serde_json::from_value(json!({
            "answers": [], "plan": {"type": "approve"}, "max_replies": 0
        }))
        .unwrap()
    }

    /// Serve `lines` with a policy that approves plans, and return the replies.
    fn exchange(lines: &[&[u8]]) -> Vec<Value> {
        let dir = TempDir::new().unwrap();
        let mut log = DecisionLog::open(&dir.path().join("decisions.jsonl")).unwrap();
        let mut output = Vec::new();
        serve(
            lines.join(&b'\n').as_slice(),
            &mut output,
            &approve(),
            &mut log,
        )
        .unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn failure(id: Value, code: i32, message: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
    }

    #[test]
    fn initialize_keeps_a_supported_version_and_otherwise_offers_the_latest() {
        for (requested, expected) in [
            (json!("2024-11-05"), "2024-11-05"),
            (json!("2025-03-26"), "2025-03-26"),
            (json!("2025-06-18"), "2025-06-18"),
            (json!("2025-11-25"), "2025-11-25"),
            (json!("2026-07-28"), "2025-11-25"),
            (json!(null), "2025-11-25"),
        ] {
            let request = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                "params": {"protocolVersion": requested}})
            .to_string();
            assert_eq!(
                exchange(&[request.as_bytes()])[0]["result"]["protocolVersion"],
                expected
            );
        }
    }

    #[test]
    fn ping_gets_an_empty_result_and_notifications_get_no_reply() {
        assert_eq!(
            exchange(&[
                br#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{}}"#,
                br#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"decide"}}"#,
                br#"{"jsonrpc":"2.0","id":"p","method":"ping"}"#,
            ]),
            [json!({"jsonrpc": "2.0", "id": "p", "result": {}})]
        );
    }

    #[test]
    fn an_unknown_method_or_tool_is_an_error_and_the_host_keeps_serving() {
        assert_eq!(
            exchange(&[
                br#"{"jsonrpc":"2.0","id":1,"method":"resources/list"}"#,
                br#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"other"}}"#,
                br#"{"jsonrpc":"2.0","id":3,"method":"tools/call"}"#,
                br#"{"jsonrpc":"2.0","id":4,"method":"ping"}"#,
            ]),
            [
                failure(json!(1), -32601, "Method not found: resources/list"),
                failure(json!(2), -32602, "Unknown tool: other"),
                failure(json!(3), -32602, "Missing tool name"),
                json!({"jsonrpc": "2.0", "id": 4, "result": {}}),
            ]
        );
    }

    /// The official MCP SDKs also skip lines that are not JSON, since there is no request to
    /// answer. JSON that is not a request is answered, with a null ID when it has no usable one.
    #[test]
    fn lines_that_are_not_requests_do_not_stop_the_host() {
        let invalid = "Invalid request";
        assert_eq!(
            exchange(&[
                b"not json",
                b"\xff\xfe",
                b"",
                b"[]",
                br#"{"jsonrpc":"2.0","id":1}"#,
                br#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
                br#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
            ]),
            [
                failure(json!(null), -32600, invalid),
                failure(json!(1), -32600, invalid),
                failure(json!(null), -32600, invalid),
                json!({"jsonrpc": "2.0", "id": 2, "result": {}}),
            ]
        );
    }

    /// An approval that reached the agent but not the log could not be audited, so the host stops
    /// before replying.
    #[test]
    fn a_log_that_cannot_be_written_stops_the_host_before_it_replies() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("decisions.jsonl");
        let mut log = DecisionLog::open(&path).unwrap();
        log.file = fs::File::open(&path).unwrap();
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "decide",
            "arguments": {"tool_name": "ExitPlanMode", "input": {"plan": "1. Write"},
                "tool_use_id": "p1"}
        }})
        .to_string();
        let mut output = Vec::new();

        let error = serve(request.as_bytes(), &mut output, &approve(), &mut log).unwrap_err();

        assert!(
            matches!(&error, PermissionHostError::Log { path: at, .. } if *at == path),
            "{error}"
        );
        assert_eq!(output, b"");
    }
}
