//! Whether a finished round's questions and plans were really answered.
//!
//! Claude Code turns a host that died or hung into an error the agent reads, carries on, and ends
//! the session in `success`. The agent then worked without the answer the eval promised it, so the
//! round has to be judged from its transcript and the log together.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use super::SERVER;
use super::log::{Exchange, read};
use super::policy::{PLAN_TOOL, QUESTION_TOOL};
use crate::adapters::claude_code::stream_json::{
    parse_claude_mcp_servers, parse_claude_permission_denials,
};
use crate::adapters::claude_code::transcript::{TranscriptRecord, tool_result_texts};
use crate::adapters::transcript::read_jsonl;

/// How Claude Code begins the result of a call its permission host failed to decide.
const HOST_FAILED: &str = "<tool_use_error>Error calling tool (";
/// How it begins the results of calls it refuses before asking the host. Any other text on a call
/// without a decision fails the round, so a wording that is missing here is reported, not hidden.
const REJECTED_FIRST: [&str; 3] = [
    "<tool_use_error>InputValidationError",
    "<tool_use_error>The user was not shown your plan",
    "<tool_use_error>You are not in plan mode",
];

/// Check round `round` from its transcript and the task's `log`, and return what its host decided.
/// An error says what was lost, for a person to read.
pub(crate) fn audit_round(
    transcript: &Path,
    log: &Path,
    round: u32,
) -> Result<Vec<Exchange>, String> {
    let unreadable = |error: std::io::Error| format!("could not read the transcript: {error}");
    let status = parse_claude_mcp_servers(transcript)
        .map_err(unreadable)?
        .into_iter()
        .find(|server| server.name == SERVER)
        .map(|server| server.status.unwrap_or_else(|| "unknown".into()));
    match status.as_deref() {
        Some("connected") => {}
        Some(status) => return Err(format!("the permission host's status was `{status}`")),
        None => return Err("Claude Code did not load the permission host".into()),
    }

    // The host creates the log when it starts, so a missing one means it never ran.
    let exchanges: Vec<Exchange> = read(log)
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter(|exchange| exchange.round == round)
        .collect();
    let named = |tool: Option<&str>, id: Option<&str>| {
        format!(
            "{} ({})",
            tool.unwrap_or("a permission request"),
            id.unwrap_or("no id")
        )
    };
    if let Some(open) = exchanges
        .iter()
        .find(|exchange| exchange.decision.is_none())
    {
        return Err(format!(
            "the permission host received {} and never decided it",
            named(open.tool.as_deref(), open.tool_use_id.as_deref())
        ));
    }

    let decided: BTreeSet<&str> = exchanges
        .iter()
        .filter_map(|exchange| exchange.tool_use_id.as_deref())
        .collect();
    let denied_elsewhere: BTreeSet<String> = parse_claude_permission_denials(transcript)
        .map_err(unreadable)?
        .into_iter()
        .filter_map(|denial| denial.call_id)
        .collect();
    let records = read_jsonl::<TranscriptRecord>(transcript).map_err(unreadable)?;
    let results = tool_result_texts(&records);
    for (tool, id) in interactive_calls(&records) {
        let call = named(Some(tool), id);
        let Some((id, result)) = id.and_then(|id| Some((id, results.get(id)?))) else {
            return Err(format!("{call} has no result"));
        };
        if result.starts_with(HOST_FAILED) {
            return Err(format!("{call} was not answered: {result}"));
        }
        let rejected = REJECTED_FIRST.iter().any(|text| result.starts_with(text));
        if !decided.contains(id) && !denied_elsewhere.contains(id) && !rejected {
            return Err(format!("{call} has no recorded decision: {result}"));
        }
    }
    Ok(exchanges)
}

/// Every question and plan the agent made a tool call for, as `(tool, id)`.
fn interactive_calls(
    records: &[TranscriptRecord],
) -> impl Iterator<Item = (&str, Option<&str>)> + '_ {
    records
        .iter()
        .filter(|record| record.record_type.as_deref() == Some("assistant"))
        .flat_map(TranscriptRecord::blocks)
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_use"))
        .filter_map(|block| {
            let tool = block.get("name")?.as_str()?;
            [QUESTION_TOOL, PLAN_TOOL]
                .contains(&tool)
                .then(|| (tool, block.get("id").and_then(Value::as_str)))
        })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;
    use tempfile::TempDir;

    use super::super::log::DecisionLog;
    use super::super::policy::{HostPolicy, PermissionRequest, decide};
    use super::*;
    use crate::adapters::interaction::Step;

    fn transcript(events: &[Value]) -> (TempDir, std::path::PathBuf) {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("claude-events.jsonl");
        let body: String = events.iter().map(|event| format!("{event}\n")).collect();
        fs::write(&path, body).unwrap();
        (dir, path)
    }

    fn init(status: Value) -> Value {
        json!({"type": "system", "subtype": "init",
            "mcp_servers": [{"name": "other", "status": "failed"},
                {"name": SERVER, "status": status}]})
    }

    fn call(id: &str, result: &str) -> [Value; 2] {
        [
            json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": id, "name": QUESTION_TOOL, "input": {}}]}}),
            json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "content": result}]}}),
        ]
    }

    /// A log in which the host received `ids` in `round`, and decided them if `decided`.
    fn log(path: &Path, round: u32, ids: &[&str], decided: bool) {
        let policy: HostPolicy = serde_json::from_value(json!({
            "interaction": {}, "act_mode": "bypassPermissions", "round": round
        }))
        .unwrap();
        let mut log = DecisionLog::open(path).unwrap();
        for id in ids {
            let request = PermissionRequest::from_arguments(&json!({
                "tool_use_id": id, "tool_name": QUESTION_TOOL,
                "input": {"questions": [{"question": "Which?"}]}
            }));
            log.record_request(round, &request).unwrap();
            if decided && let Step::Decided(decision) = decide(&policy, log.history(), &request) {
                log.record_decision(round, &request, &decision).unwrap();
            }
        }
    }

    #[test]
    fn a_sound_round_returns_its_own_decisions() {
        let mut events = vec![init(json!("connected"))];
        events.extend(call("q2", "The user declined to answer this question."));
        let (dir, path) = transcript(&events);
        let log_path = dir.path().join("decisions.jsonl");
        log(&log_path, 1, &["q1"], true);
        log(&log_path, 2, &["q2"], true);

        let exchanges = audit_round(&path, &log_path, 2).unwrap();
        assert_eq!(
            exchanges
                .iter()
                .map(|exchange| exchange.tool_use_id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["q2"]
        );
    }

    /// A decision from another round does not cover a call of this one.
    #[test]
    fn a_call_is_checked_against_the_decisions_of_its_own_round() {
        let mut events = vec![init(json!("connected"))];
        events.extend(call("q1", "Something."));
        let (dir, path) = transcript(&events);
        let log_path = dir.path().join("decisions.jsonl");
        log(&log_path, 1, &["q1"], true);

        assert!(audit_round(&path, &log_path, 1).is_ok());
        let error = audit_round(&path, &log_path, 2).unwrap_err();
        assert!(
            error.contains("AskUserQuestion (q1) has no recorded decision: Something."),
            "{error}"
        );
    }

    #[test]
    fn a_request_the_host_never_decided_is_named() {
        let (dir, path) = transcript(&[init(json!("connected"))]);
        let log_path = dir.path().join("decisions.jsonl");
        log(&log_path, 1, &["q1"], false);

        let error = audit_round(&path, &log_path, 1).unwrap_err();
        assert!(
            error.contains("received AskUserQuestion (q1) and never decided it"),
            "{error}"
        );
    }

    #[test]
    fn a_host_that_was_not_running_is_an_error_even_when_nothing_was_asked() {
        for (event, expected) in [
            (init(json!("failed")), "`failed`"),
            (init(json!("pending")), "`pending`"),
            (init(Value::Null), "`unknown`"),
            (
                json!({"type": "system", "subtype": "init", "mcp_servers": []}),
                "did not load",
            ),
        ] {
            let (dir, path) = transcript(&[event]);
            let log_path = dir.path().join("decisions.jsonl");
            log(&log_path, 1, &[], true);
            let error = audit_round(&path, &log_path, 1).unwrap_err();
            assert!(error.contains(expected), "expected {expected:?} in {error}");
        }

        let (dir, path) = transcript(&[init(json!("connected"))]);
        let error = audit_round(&path, &dir.path().join("decisions.jsonl"), 1).unwrap_err();
        assert!(error.contains("decisions.jsonl"), "{error}");
    }
}
