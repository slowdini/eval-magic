//! `permission-host`: the hidden MCP server that answers Claude Code's permission requests.
//!
//! `permission-host-2.1.354.jsonl` is what Claude Code 2.1.354 sent in one plan-mode session:
//! discovery and the handshake, one question, then a plan and its revision.

use std::fs;
use std::path::PathBuf;

use predicates::prelude::*;
use predicates::str::contains;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::helpers::skill_eval;

const CAPTURED: &str = include_str!("../fixtures/claude-code/permission-host-2.1.354.jsonl");
/// How many captured lines come before the first permission request.
const HANDSHAKE_LINES: usize = 4;
const QUESTION_ID: &str = "toolu_018HuEyWbvez7JZSJJH9Wggj";
const FIRST_PLAN_ID: &str = "toolu_012KYHQYDJfPAag1UB9inPrD";
const SECOND_PLAN_ID: &str = "toolu_01TwH5QdRcg6Hxiu8BzMNaJh";
const QUESTION_DECLINED: &str = "The user declined to answer this question.";
const PLAN_NOT_APPROVED: &str = "The user has not approved this plan.";

struct Host {
    dir: TempDir,
}

impl Host {
    /// A host for round 1 of an eval that declares `interaction`.
    fn new(interaction: Value) -> Self {
        Self::with_policy(json!({
            "interaction": interaction, "act_mode": "bypassPermissions", "round": 1
        }))
    }

    fn with_policy(policy: Value) -> Self {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("policy.json"), policy.to_string()).unwrap();
        Self { dir }
    }

    fn log_path(&self) -> PathBuf {
        self.dir.path().join("decisions.jsonl")
    }

    fn command(&self) -> assert_cmd::Command {
        let mut command = skill_eval();
        command
            .current_dir(self.dir.path())
            .args(["permission-host", "--policy", "policy.json"])
            .args(["--log", "decisions.jsonl"]);
        command
    }

    /// Run one host process over `input` until it ends, and return its replies.
    fn serve(&self, input: &str) -> Vec<Value> {
        let output = self
            .command()
            .write_stdin(input)
            .assert()
            .success()
            .stderr("")
            .get_output()
            .stdout
            .clone();
        json_lines(&String::from_utf8(output).unwrap())
    }

    /// `(tool_use_id, behavior, reason)` for each logged decision.
    fn decisions(&self) -> Vec<(String, String, String)> {
        self.log()
            .iter()
            .filter(|record| record["event"] == "decision")
            .map(|record| {
                let text = |key: &str| record[key].as_str().unwrap_or("").to_string();
                (text("tool_use_id"), text("behavior"), text("reason"))
            })
            .collect()
    }

    fn log(&self) -> Vec<Value> {
        json_lines(&fs::read_to_string(self.log_path()).unwrap())
    }
}

fn json_lines(text: &str) -> Vec<Value> {
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn revise_once(max_replies: u32) -> Value {
    json!({
        "answers": [{"reply": "French please.", "question_matches": "(?i)language|french"}],
        "plan": {"type": "revise_once", "feedback": "Also print a second line."},
        "max_replies": max_replies
    })
}

fn captured_lines(range: std::ops::Range<usize>) -> String {
    CAPTURED
        .lines()
        .skip(range.start)
        .take(range.len())
        .map(|line| format!("{line}\n"))
        .collect()
}

/// The input of the captured request at `line`.
fn captured_input(line: usize) -> Value {
    json_lines(CAPTURED)[line]["params"]["arguments"]["input"].clone()
}

/// The decision inside a `tools/call` reply. Claude Code reads it from the one text block.
fn verdict(reply: &Value) -> Value {
    let content = reply["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 1, "{reply}");
    assert_eq!(content[0]["type"], "text");
    assert!(
        reply["result"].get("structuredContent").is_none(),
        "Claude Code rejects a decision that comes with structured content"
    );
    serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap()
}

fn deny(message: &str) -> Value {
    json!({"behavior": "deny", "message": message})
}

/// An approval also puts the session in the mode its later rounds run in. Without that, a session
/// that started in plan mode has every write after the approval denied.
fn approve() -> Value {
    json!({"behavior": "allow", "updatedPermissions": [
        {"type": "setMode", "mode": "bypassPermissions", "destination": "session"}
    ]})
}

fn decision(id: &str, behavior: &str, reason: &str) -> (String, String, String) {
    (id.into(), behavior.into(), reason.into())
}

#[test]
fn a_captured_session_is_answered_revised_and_approved() {
    let host = Host::new(revise_once(8));

    let replies = host.serve(CAPTURED);

    assert_eq!(
        replies[0],
        json!({"jsonrpc": "2.0", "id": "server-discover-probe-1",
            "error": {"code": -32601, "message": "Method not found: server/discover"}}),
        "Claude Code falls back to the handshake after this"
    );
    assert_eq!(
        replies[1],
        json!({"jsonrpc": "2.0", "id": 0, "result": {
            "protocolVersion": "2025-11-25",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "eval-magic", "version": env!("CARGO_PKG_VERSION")}
        }})
    );
    let tools = replies[2]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "decide");
    assert_eq!(tools[0]["inputSchema"]["type"], "object");

    let mut answered = captured_input(HANDSHAKE_LINES);
    answered["answers"] = json!({});
    answered["response"] = json!("French please.");
    let decided: Vec<_> = replies[3..]
        .iter()
        .map(|reply| (reply["id"].clone(), verdict(reply)))
        .collect();
    assert_eq!(
        decided,
        [
            (
                json!(2),
                json!({"behavior": "allow", "updatedInput": answered})
            ),
            (
                json!(3),
                deny(
                    "The user has not approved this plan and asked for a revision: Also print a second line."
                )
            ),
            (json!(4), approve()),
        ]
    );

    let log = host.log();
    let ids: Vec<_> = log
        .iter()
        .map(|record| (record["event"].as_str(), record["tool_use_id"].as_str()))
        .map(|(event, id)| (event.unwrap(), id.unwrap()))
        .collect();
    assert_eq!(
        ids,
        [
            ("request", QUESTION_ID),
            ("decision", QUESTION_ID),
            ("request", FIRST_PLAN_ID),
            ("decision", FIRST_PLAN_ID),
            ("request", SECOND_PLAN_ID),
            ("decision", SECOND_PLAN_ID),
        ]
    );
    assert_eq!(log[4]["input"], captured_input(HANDSHAKE_LINES + 2));
    assert_eq!(
        host.decisions(),
        [
            decision(QUESTION_ID, "allow", "scripted_answer"),
            decision(FIRST_PLAN_ID, "deny", "plan_revision_requested"),
            decision(SECOND_PLAN_ID, "allow", "plan_approved"),
        ]
    );
}

/// Claude Code starts the host again when it exits mid-session and then sends the next request.
#[test]
fn a_restarted_host_does_not_ask_for_a_second_revision() {
    let host = Host::new(revise_once(8));
    let end = CAPTURED.lines().count();
    host.serve(&captured_lines(0..end - 1));

    let handshake = captured_lines(0..HANDSHAKE_LINES - 1);
    let replies = host.serve(&format!("{handshake}{}", captured_lines(end - 1..end)));

    assert_eq!(verdict(replies.last().unwrap()), approve());
    assert_eq!(
        host.decisions().last().unwrap(),
        &decision(SECOND_PLAN_ID, "allow", "plan_approved")
    );
}

#[test]
fn a_refuse_policy_denies_every_plan_in_the_captured_session() {
    let host = Host::new(json!({
        "answers": [], "plan": {"type": "refuse"}, "max_replies": 8
    }));

    let replies = host.serve(CAPTURED);

    assert_eq!(
        replies[3..].iter().map(verdict).collect::<Vec<_>>(),
        [
            deny(QUESTION_DECLINED),
            deny(PLAN_NOT_APPROVED),
            deny(PLAN_NOT_APPROVED)
        ]
    );
    assert_eq!(
        host.decisions(),
        [
            decision(QUESTION_ID, "deny", "no_scripted_answer"),
            decision(FIRST_PLAN_ID, "deny", "plan_refused"),
            decision(SECOND_PLAN_ID, "deny", "plan_refused"),
        ]
    );
}

#[test]
fn an_exhausted_reply_limit_still_approves_a_plan_under_approve() {
    let mut policy = revise_once(0);
    policy["plan"] = json!({"type": "approve"});
    let host = Host::new(policy);

    host.serve(CAPTURED);

    assert_eq!(
        host.decisions(),
        [
            decision(QUESTION_ID, "deny", "reply_limit_reached"),
            decision(FIRST_PLAN_ID, "allow", "plan_approved"),
            decision(SECOND_PLAN_ID, "allow", "plan_approved"),
        ]
    );
}

#[test]
fn an_exhausted_reply_limit_never_approves_an_unrevised_plan_under_revise_once() {
    let host = Host::new(revise_once(1));

    host.serve(CAPTURED);

    assert_eq!(
        host.decisions(),
        [
            decision(QUESTION_ID, "allow", "scripted_answer"),
            decision(FIRST_PLAN_ID, "deny", "reply_limit_reached"),
            decision(SECOND_PLAN_ID, "deny", "reply_limit_reached"),
        ]
    );
}

#[test]
fn malformed_input_is_skipped_or_denied_and_the_host_keeps_serving() {
    let host = Host::new(revise_once(8));
    let without_id = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
        "name": "decide",
        "arguments": {"tool_name": "ExitPlanMode", "input": {"plan": "1. Write hello.py"}}
    }});

    let replies = host.serve(&format!(
        "not json\n{without_id}\n{}",
        captured_lines(HANDSHAKE_LINES..HANDSHAKE_LINES + 1)
    ));

    assert_eq!(replies.len(), 2, "the line that is not JSON gets no reply");
    assert_eq!(
        (&replies[0]["id"], verdict(&replies[0])),
        (&json!(7), deny(PLAN_NOT_APPROVED))
    );
    assert_eq!(verdict(&replies[1])["behavior"], "allow");
    assert_eq!(
        host.decisions(),
        [
            decision("", "deny", "malformed_request"),
            decision(QUESTION_ID, "allow", "scripted_answer"),
        ]
    );
}

#[test]
fn another_tools_request_is_denied_without_logging_what_it_would_write() {
    let host = Host::new(revise_once(8));
    let write = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
        "name": "decide",
        "arguments": {
            "tool_name": "Write",
            "input": {"file_path": "/work/secret.txt", "content": "secret text"},
            "tool_use_id": "toolu_write"
        }
    }});

    let replies = host.serve(&format!("{write}\n"));

    assert_eq!(
        verdict(&replies[0]),
        deny("The user denied permission for this tool call.")
    );
    assert_eq!(
        host.decisions(),
        [decision("toolu_write", "deny", "unsupported_tool")]
    );
    assert_eq!(host.log()[0]["input_keys"], json!(["content", "file_path"]));
    assert!(
        !fs::read_to_string(host.log_path())
            .unwrap()
            .contains("secret")
    );
}

/// Each problem has to stop the host before it answers, with nothing on stdout: a plain-text error
/// there would reach Claude Code as protocol.
#[test]
fn a_host_that_cannot_use_its_files_exits_with_an_error_and_no_reply() {
    let fails = |host: &Host, expected: &str| {
        host.command()
            .write_stdin(CAPTURED)
            .assert()
            .failure()
            .stdout("")
            .stderr(contains(expected));
    };

    for invalid in [
        Host::with_policy(json!({"interaction": {}})),
        Host::new(json!({"plan": {"type": "ask_responder"}})),
    ] {
        fails(&invalid, "invalid permission policy policy.json");
        assert!(!invalid.log_path().exists());
    }

    let missing = Host::new(revise_once(8));
    fs::remove_file(missing.dir.path().join("policy.json")).unwrap();
    fails(&missing, "could not read permission policy policy.json");

    let corrupt = Host::new(revise_once(8));
    fs::write(corrupt.log_path(), "not json\n").unwrap();
    fails(&corrupt, "permission log decisions.jsonl:1");

    let host = Host::new(revise_once(8));
    skill_eval()
        .current_dir(host.dir.path())
        .args(["permission-host", "--policy", "policy.json"])
        .args(["--log", "missing/decisions.jsonl"])
        .write_stdin(CAPTURED)
        .assert()
        .failure()
        .stdout("")
        .stderr(contains("permission log missing/decisions.jsonl"));
}

#[test]
fn permission_host_is_hidden_but_callable() {
    skill_eval()
        .arg("--help")
        .assert()
        .success()
        .stdout(contains("permission-host").not());

    skill_eval()
        .args(["permission-host", "--help"])
        .assert()
        .success()
        .stdout(contains("--policy").and(contains("--log")));
}

/// Claude Code starts the host in the directory under test, where a broken descriptor belongs to
/// whoever wrote it and must not stop the session.
#[test]
fn a_broken_user_descriptor_does_not_reach_the_host() {
    let host = Host::new(revise_once(8));
    let harnesses = host.dir.path().join(".eval-magic").join("harnesses");
    fs::create_dir_all(&harnesses).unwrap();
    fs::write(harnesses.join("broken.toml"), "label = ").unwrap();

    host.serve(CAPTURED);

    assert_eq!(host.decisions().len(), 3);
}
