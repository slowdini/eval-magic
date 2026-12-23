//! The permission host: an MCP server that decides Claude Code's permission requests.
//!
//! `claude --permission-prompt-tool mcp__<server>__decide` sends each request it would otherwise
//! ask a user about to this server's one tool, including questions (`AskUserQuestion`) and plan
//! approvals (`ExitPlanMode`), which headless sessions cannot otherwise answer. [`policy`] decides
//! them, with the eval's responder where [`consult`] says so, and [`log`] records them; everything
//! specific to MCP is in this file.
//!
//! The protocol is newline-delimited JSON-RPC 2.0 over stdio, one request at a time in the order
//! received. `docs/claude-notes.md` records the behavior this was traced against.

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

mod audit;
mod consult;
mod launch;
mod log;
mod observe;
mod policy;

pub(crate) use audit::audit_round;
#[cfg(test)]
pub(crate) use consult::ResponderNote;
pub(crate) use consult::{Ask, CONSULT_TIMEOUT, Consult, Consulted, ResponderReply};
pub(crate) use launch::HostFiles;
#[cfg(test)]
pub(crate) use log::LoggedDecision;
pub(crate) use log::{DecisionLog, Exchange, read as read_log};
pub(crate) use observe::{InteractionLog, LOGGED_KINDS};
pub(crate) use policy::{DecisionReason, HostPolicy, HostResponder};
use policy::{Outcome, PermissionRequest, Step};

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
    #[error("invalid permission policy {}: {problem}", path.display())]
    UnusablePolicy { path: PathBuf, problem: String },
    #[error("permission log {}: {source}", path.display())]
    Log { path: PathBuf, source: io::Error },
    #[error("permission log {}:{line} is not a valid record: {source}", path.display())]
    CorruptLog {
        path: PathBuf,
        line: usize,
        source: serde_json::Error,
    },
    #[error("permission log {}:{line} decides no request before it", path.display())]
    UnmatchedDecision { path: PathBuf, line: usize },
    #[error("permission log {} ends in an incomplete record", path.display())]
    IncompleteLog { path: PathBuf },
    #[error("permission host connection: {0}")]
    Connection(#[source] io::Error),
}

/// The host's one tool.
const TOOL: &str = "decide";
/// The name the server gives itself and is configured under, so its tool is
/// `mcp__eval-magic__decide`.
pub(crate) const SERVER: &str = "eval-magic";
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
        let policy: Self = serde_json::from_str(&contents).map_err(|source| {
            PermissionHostError::InvalidPolicy {
                path: path.to_path_buf(),
                source,
            }
        })?;
        policy
            .validate()
            .map_err(|problem| PermissionHostError::UnusablePolicy {
                path: path.to_path_buf(),
                problem,
            })?;
        Ok(policy)
    }
}

/// Asks the eval's responder. Called only when the policy names one.
pub(crate) type AskResponder<'a> = dyn FnMut(&Consult) -> Consulted + 'a;

/// Answer requests from `input` on `output` until `input` ends.
pub(crate) fn serve(
    input: impl BufRead,
    mut output: impl Write,
    policy: &HostPolicy,
    log: &mut DecisionLog,
    ask_responder: &mut AskResponder<'_>,
) -> Result<(), PermissionHostError> {
    for line in input.split(b'\n') {
        let line = line.map_err(PermissionHostError::Connection)?;
        // There is no request to answer in a line that is not JSON, so it is skipped, as the
        // official MCP SDKs do.
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let Some(reply) = respond(&message, policy, log, ask_responder)? {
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
    ask_responder: &mut AskResponder<'_>,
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
                let verdict = decide_and_log(arguments, policy, log, ask_responder)?;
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
    ask_responder: &mut AskResponder<'_>,
) -> Result<Value, PermissionHostError> {
    let request = PermissionRequest::from_arguments(arguments);
    let round = policy.round;
    log.record_request(round, &request)?;
    let history = log.history();
    let decision = match policy::decide(policy, history, &request) {
        Step::Decided(decision) => decision,
        Step::Consult(ask) => {
            let consult = Consult {
                ask,
                capture: format!("turn-{round}-request-{}", history.consultations + 1),
                said_this_round: history
                    .replies
                    .iter()
                    .filter(|(said_in, _)| *said_in == round)
                    .map(|(_, reply)| reply.clone())
                    .collect(),
            };
            let consulted = ask_responder(&consult);
            policy::settle(policy, history, &consult.ask, consulted, consult.capture)
        }
    };
    log.record_decision(round, &request, &decision)?;
    Ok(match decision.outcome {
        Outcome::Answer(reply) => {
            let mut input = request.input;
            input["answers"] = json!({});
            input["response"] = json!(reply);
            json!({"behavior": "allow", "updatedInput": input})
        }
        // A session that started in plan mode would otherwise ask about every write that follows,
        // and those are denied. The input is not sent back: Claude Code rejects a decision near
        // 40 KB, which a long plan can reach.
        Outcome::Approve => json!({
            "behavior": "allow",
            "updatedPermissions": [
                {"type": "setMode", "mode": policy.act_mode, "destination": "session"}
            ]
        }),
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
        "serverInfo": {"name": SERVER, "version": env!("CARGO_PKG_VERSION")}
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
            "interaction": {}, "act_mode": "bypassPermissions", "round": 1
        }))
        .unwrap()
    }

    fn no_responder(_: &Consult) -> Consulted {
        panic!("this policy names no responder")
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
            &mut no_responder,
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

        let error = serve(
            request.as_bytes(),
            &mut output,
            &approve(),
            &mut log,
            &mut no_responder,
        )
        .unwrap_err();

        assert!(
            matches!(&error, PermissionHostError::Log { path: at, .. } if *at == path),
            "{error}"
        );
        assert_eq!(output, b"");
    }

    /// The host names the capture so that no consultation overwrites another, and passes on what
    /// the user said in this round. Earlier rounds are the runner's to report.
    #[test]
    fn each_consultation_gets_its_own_capture_and_what_was_said_this_round() {
        let dir = TempDir::new().unwrap();
        let mut log = DecisionLog::open(&dir.path().join("decisions.jsonl")).unwrap();
        let mut consults = Vec::new();
        for (round, ids) in [(1, ["q1", "q2"]), (2, ["q3", "q4"])] {
            let policy: HostPolicy = serde_json::from_value(json!({
                "interaction": {}, "act_mode": "acceptEdits", "round": round,
                "responder": {
                    "command": "respond", "iteration_dir": "/i", "capture_dir": "/c",
                    "task_prompt": "Greet.", "prior_replies": [], "claude_env": []
                }
            }))
            .unwrap();
            let requests = ids.map(|id| {
                json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {
                    "name": "decide",
                    "arguments": {"tool_name": "AskUserQuestion", "tool_use_id": id,
                        "input": {"questions": [{"question": format!("{id}?")}]}}
                }})
                .to_string()
            });
            serve(
                requests.join("\n").as_bytes(),
                Vec::new(),
                &policy,
                &mut log,
                &mut |consult: &Consult| {
                    consults.push(consult.clone());
                    Consulted {
                        reply: Ok(ResponderReply::Say(format!("reply {}", consults.len()))),
                        rationale: None,
                    }
                },
            )
            .unwrap();
        }

        let seen: Vec<_> = consults
            .iter()
            .map(|consult| (consult.capture.as_str(), consult.said_this_round.join(",")))
            .collect();
        assert_eq!(
            seen,
            [
                ("turn-1-request-1", String::new()),
                ("turn-1-request-2", "reply 1".into()),
                ("turn-2-request-3", String::new()),
                ("turn-2-request-4", "reply 3".into()),
            ]
        );
    }
}
