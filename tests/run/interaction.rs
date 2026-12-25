//! Interactive evals: questions and plan approvals answered in the middle of a session.
//!
//! A stub stands in for Claude Code. It starts the permission host from the MCP configuration the
//! runner generated, sends it the requests a test lists for the round, and then emits the round's
//! canned stream. The host, its policy and its log are the real ones.

use std::fs;
use std::path::{Path, PathBuf};

use predicates::prelude::*;
use predicates::str::contains;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::helpers::*;

mod codex;
mod codex_guard;
mod project_history;
mod records;

/// What Claude Code 2.1.354 sent its host in one session: a handshake, a question, a plan and the
/// plan's revision.
const CAPTURED: &str = include_str!("../fixtures/claude-code/permission-host-2.1.354.jsonl");
const HANDSHAKE_LINES: usize = 4;

const STUB: &str = r#"#!/bin/sh
rounds=$1; label=$2; outputs=$3; prompt_path=$4; shift 5
case "$prompt_path" in
  */prompt.txt)
    if [ -f "$rounds/responder.delay" ]; then sleep "$(cat "$rounds/responder.delay")"; fi
    cat "$rounds/verdict-$(basename "$outputs").json" > verdict.json
    exit 0
    ;;
esac
printf '%s\n' "$@" > "$outputs/args.txt"
config=
while [ $# -gt 0 ]; do
  if [ "$1" = --mcp-config ]; then config=$2; fi
  shift
done
if [ -n "$config" ]; then
  host=$(sed -n 's/^ *"command": "\(.*\)",\{0,1\}$/\1/p' "$config")
  IFS='
'
  set -- $(sed -n '/"args": \[/,/\]/p' "$config" | sed -n 's/^ *"\(.*\)",\{0,1\}$/\1/p')
  "$host" "$@" < "$rounds/$label.requests" > "$outputs/host-replies.jsonl" || exit 48
fi
if [ -f "$rounds/$label.hang" ]; then exec sleep 60; fi
cat "$rounds/$label.events" > "$outputs/claude-events.jsonl"
"#;

/// A prepared iteration whose agent and responder are the stub.
struct Campaign {
    tmp: TempDir,
    skill_dir: PathBuf,
    cwd: PathBuf,
}

/// A suite with one eval that has these fields besides the required ones.
fn suite(fields: Value) -> String {
    let mut eval = json!({
        "id": "greeting",
        "prompt": "Write a greeting script.",
        "expected_output": "a greeting script"
    });
    eval.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    json!({"skill_name": "mr-review", "evals": [eval]}).to_string()
}

fn run_command(skill_dir: &Path, cwd: &Path, harness: &str) -> assert_cmd::Command {
    let mut command = skill_eval();
    command
        .current_dir(cwd)
        .args(["run", "--skill-dir"])
        .arg(skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill"])
        .args(["--harness", harness, "--no-guard"]);
    command
}

impl Campaign {
    fn new(evals: &str) -> Self {
        let tmp = TempDir::new().unwrap();
        let (skill_dir, cwd) = setup(tmp.path(), evals);
        run_command(&skill_dir, &cwd, "claude-code")
            .assert()
            .success();

        let script = tmp.path().join("fake-claude.sh");
        fs::write(&script, STUB).unwrap();
        let rounds = tmp.path().join("rounds");
        fs::create_dir(&rounds).unwrap();
        let stub = |label: &str, rest: &str| {
            json!(format!(
                "sh '{}' '{}' {label} <outputs_dir> <dispatch_prompt_path> <eval-root>{rest}",
                script.display(),
                rounds.display()
            ))
        };
        let dispatch_path = iteration_dir(&cwd).join("dispatch.json");
        let mut dispatch = read_json(&dispatch_path);
        let descriptor = &mut dispatch["harness_descriptor"];
        descriptor["dispatch"]["responder_exec_template"] = stub("responder", "");
        descriptor["dispatch"]["exec_template"] = stub("turn-1", "{mode_args}{interaction_args}");
        descriptor["conversation"]["resume_exec_template"] = stub(
            "turn-<round>",
            "{mode_args}{interaction_args} {session_arg} {prompt_arg}",
        );
        fs::write(&dispatch_path, dispatch.to_string()).unwrap();
        Self {
            tmp,
            skill_dir,
            cwd,
        }
    }

    /// What the agent does in `turn`: the lines sent to its host, and the stream it leaves.
    fn round(&self, turn: u32, requests: &str, events: &[Value]) {
        let path = |suffix: &str| {
            self.tmp
                .path()
                .join("rounds")
                .join(format!("turn-{turn}.{suffix}"))
        };
        fs::write(path("requests"), requests).unwrap();
        let events: String = events.iter().map(|event| format!("{event}\n")).collect();
        fs::write(path("events"), events).unwrap();
    }

    fn verdict(&self, capture: &str, verdict: Value) {
        let path = format!("verdict-{capture}.json");
        fs::write(
            self.tmp.path().join("rounds").join(path),
            verdict.to_string(),
        )
        .unwrap();
    }

    fn command(&self, name: &str) -> assert_cmd::Command {
        let mut command = skill_eval();
        command
            .current_dir(&self.cwd)
            .env("HOME", self.tmp.path())
            .args([name, "--skill-dir"])
            .arg(&self.skill_dir)
            .args(["--skill", "mr-review", "--iteration", "1"])
            .args(["--harness", "claude-code"]);
        command
    }

    fn dispatch(&self) -> assert_cmd::assert::Assert {
        self.command("dispatch")
            .args(["--task-index", "0"])
            .assert()
    }

    fn task(&self) -> Value {
        read_json(&iteration_dir(&self.cwd).join("dispatch.json"))["tasks"][0].clone()
    }

    fn conversation_path(&self) -> PathBuf {
        PathBuf::from(self.task()["conversation_path"].as_str().unwrap())
    }

    fn conversation(&self) -> Value {
        read_json(&self.conversation_path())
    }

    fn cell(&self) -> PathBuf {
        self.conversation_path().parent().unwrap().to_path_buf()
    }

    fn outputs(&self) -> PathBuf {
        PathBuf::from(self.task()["outputs_dir"].as_str().unwrap())
    }

    /// The arguments Claude Code was started with in `turn`.
    fn args(&self, turn: u32) -> Vec<String> {
        read_str(&self.outputs().join(format!("turn-{turn}/args.txt")))
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// What the host replied to each permission request of `turn`.
    fn host_replies(&self, turn: u32) -> Vec<Value> {
        json_lines(&read_str(
            &self
                .outputs()
                .join(format!("turn-{turn}/host-replies.jsonl")),
        ))
        .iter()
        .filter_map(|reply| reply["result"]["content"][0]["text"].as_str())
        .map(|decision| serde_json::from_str(decision).unwrap())
        .collect()
    }

    /// `(round, reason)` of every logged decision.
    fn decisions(&self) -> Vec<(u64, String)> {
        json_lines(&read_str(&self.cell().join("interaction/decisions.jsonl")))
            .iter()
            .filter(|record| record["event"] == "decision")
            .map(|record| {
                (
                    record["round"].as_u64().unwrap(),
                    record["reason"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }
}

fn json_lines(text: &str) -> Vec<Value> {
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn decided(expected: &[(u64, &str)]) -> Vec<(u64, String)> {
    expected
        .iter()
        .map(|(round, reason)| (*round, (*reason).to_string()))
        .collect()
}

/// The captured permission request on `line`, as `(id, tool, input)`.
fn captured(line: usize) -> (String, String, Value) {
    let request: Value = serde_json::from_str(CAPTURED.lines().nth(line).unwrap()).unwrap();
    let arguments = &request["params"]["arguments"];
    (
        arguments["tool_use_id"].as_str().unwrap().to_string(),
        arguments["tool_name"].as_str().unwrap().to_string(),
        arguments["input"].clone(),
    )
}

fn handshake() -> String {
    CAPTURED
        .lines()
        .take(HANDSHAKE_LINES)
        .map(|line| format!("{line}\n"))
        .collect()
}

/// A permission request the way Claude Code sends it.
fn request(id: &str, tool: &str, input: &Value) -> String {
    let call = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {
        "name": "decide",
        "arguments": {"tool_name": tool, "input": input, "tool_use_id": id}
    }});
    format!("{call}\n")
}

fn question(text: &str) -> Value {
    json!({"questions": [{"question": text, "header": "Choice", "multiSelect": false,
        "options": [{"label": "Hello (Recommended)", "description": "Plain."}, {"label": "Hi"}]}]})
}

fn init() -> Value {
    init_with_host("connected")
}

fn init_with_host(status: &str) -> Value {
    json!({"type": "system", "subtype": "init", "session_id": "session-1",
        "mcp_servers": [{"name": "eval-magic", "status": status, "source": "dynamic"}]})
}

/// One tool call and what came back.
fn call(id: &str, tool: &str, input: &Value, result: &str, is_error: bool) -> [Value; 2] {
    [
        json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": id, "name": tool, "input": input}
        ]}}),
        json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "content": result, "is_error": is_error}
        ]}}),
    ]
}

fn result(text: &str) -> Value {
    json!({"type": "result", "subtype": "success", "is_error": false, "result": text,
        "duration_ms": 5, "usage": {"input_tokens": 2, "output_tokens": 3}})
}

fn stream(calls: &[[Value; 2]], text: &str) -> Vec<Value> {
    let mut events = vec![init()];
    events.extend(calls.iter().flatten().cloned());
    events.push(result(text));
    events
}

/// The stream of the captured session, ending in `text`.
fn captured_stream(text: &str) -> Vec<Value> {
    let calls: Vec<_> = [
        ("The user responded: French please.", false),
        ("The user has not approved this plan", true),
        ("User has approved your plan.", false),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (outcome, is_error))| {
        let (id, tool, input) = captured(HANDSHAKE_LINES + index);
        call(&id, &tool, &input, outcome, is_error)
    })
    .collect();
    stream(&calls, text)
}

fn scripted_answer_and_revision() -> Value {
    json!({
        "answers": [{"reply": "French please.", "question_matches": "(?i)language|french"}],
        "plan": {"type": "revise_once", "feedback": "Also print a second line."}
    })
}

#[test]
fn a_question_a_revision_and_an_approval_complete_in_one_session() {
    let campaign = Campaign::new(&suite(json!({
        "plan_mode": true, "interaction": scripted_answer_and_revision()
    })));
    campaign.round(1, CAPTURED, &captured_stream("Wrote the greeting."));

    campaign.dispatch().success();

    assert_eq!(
        campaign.decisions(),
        decided(&[
            (1, "scripted_answer"),
            (1, "plan_revision_requested"),
            (1, "plan_approved"),
        ])
    );
    let replies = campaign.host_replies(1);
    assert_eq!(replies[0]["updatedInput"]["response"], "French please.");
    assert!(
        replies[1]["message"]
            .as_str()
            .unwrap()
            .contains("Also print a second line."),
        "{replies:?}"
    );
    assert_eq!(
        replies[2]["updatedPermissions"][0]["mode"],
        "bypassPermissions"
    );

    let conversation = campaign.conversation();
    assert_eq!(conversation["status"], "completed", "{conversation}");
    assert_eq!(conversation["delivered_followups"], 0);
    let plan_path = campaign.outputs().join("plan.md");
    assert_eq!(
        conversation["plan"],
        json!({
            "presented_in_round": 1,
            "approved_in_round": 1,
            "signal": "exit_plan_mode",
            "artifact_path": wire_path(&plan_path)
        })
    );
    assert_eq!(
        read_str(&plan_path),
        captured(HANDSHAKE_LINES + 2).2["plan"].as_str().unwrap(),
        "the approved revision is the plan, not the one sent back"
    );
    assert!(!campaign.outputs().join("turn-2").exists());
}

/// `--mcp-config` takes every value up to the next flag, so it would swallow the prompt if it came
/// last.
#[test]
fn the_host_is_configured_by_flags_that_leave_the_prompt_alone() {
    let campaign = Campaign::new(&suite(json!({"plan_mode": true, "interaction": {}})));
    campaign.round(1, "", &stream(&[], "1. Write it."));
    campaign.round(2, "", &stream(&[], "Wrote it."));

    campaign.dispatch().success();

    for (turn, mode) in [(1, "plan"), (2, "bypassPermissions")] {
        let args = campaign.args(turn);
        let config = campaign
            .cell()
            .join(format!("interaction/turn-{turn}/mcp.json"));
        assert_eq!(
            args[..7],
            [
                "--permission-mode",
                mode,
                "--mcp-config",
                &config.to_string_lossy(),
                "--permission-prompt-tool",
                "mcp__eval-magic__decide",
                "--allow-dangerously-skip-permissions",
            ],
            "turn {turn}"
        );
        let server = &read_json(&config)["mcpServers"]["eval-magic"];
        assert_eq!(server["args"][0], "permission-host");
        assert_eq!(server["timeout"], 30_000, "a hung host has to end the call");
    }
}

/// The descriptor carries the interaction slot for every Claude Code launch, so an eval that did not
/// opt in has to come out of it with the arguments it always had.
#[test]
fn an_eval_that_does_not_opt_in_is_launched_without_a_host() {
    let campaign = Campaign::new(&suite(json!({
        "turns": [{"prompt": "Now add a farewell.", "deliver_when": "always"}]
    })));
    campaign.round(1, "", &stream(&[], "Done."));
    campaign.round(2, "", &stream(&[], "Added it."));

    campaign.dispatch().success();

    let act = ["--permission-mode", "bypassPermissions"];
    assert_eq!(campaign.args(1), act);
    assert_eq!(campaign.args(2)[..2], act);
    assert!(!campaign.args(2).join(" ").contains("interaction"));
    assert!(!campaign.cell().join("interaction").exists());
}

/// An agent that ends its planning turn with a message instead of presenting the plan is treated as
/// it is without `interaction`: the message is the plan and the runner approves it.
#[test]
fn a_planning_round_that_presents_nothing_is_approved_by_the_runner() {
    let campaign = Campaign::new(&suite(json!({
        "plan_mode": true, "interaction": {"plan": {"type": "refuse"}}
    })));
    campaign.round(1, "", &stream(&[], "1. Write it."));
    campaign.round(2, "", &stream(&[], "Wrote it."));

    campaign.dispatch().success();

    let conversation = campaign.conversation();
    assert_eq!(conversation["status"], "completed", "{conversation}");
    assert_eq!(conversation["plan"]["signal"], "final_message");
    assert_eq!(conversation["plan"]["approved_in_round"], 2);
}

#[test]
fn a_refused_plan_stops_a_plan_mode_run() {
    let campaign = Campaign::new(&suite(json!({
        "plan_mode": true, "interaction": {"plan": {"type": "refuse"}}
    })));
    let plan = json!({"plan": "1. Write it."});
    campaign.round(
        1,
        &(handshake() + &request("p1", "ExitPlanMode", &plan)),
        &stream(
            &[call(
                "p1",
                "ExitPlanMode",
                &plan,
                "The user has not approved this plan.",
                true,
            )],
            "I will wait.",
        ),
    );

    campaign
        .dispatch()
        .success()
        .stdout(contains("plan was not approved"));

    let conversation = campaign.conversation();
    assert_eq!(conversation["status"], "stopped", "{conversation}");
    assert_eq!(conversation["stop_reason"], "plan_not_approved");
    assert_eq!(conversation["stopped_before_followup"], 1);
    assert!(conversation["plan"].is_null());
    assert!(!campaign.outputs().join("plan.md").exists());

    campaign.ingest().success();
    let warnings = campaign.aggregate().join("\n");
    assert!(
        !warnings.contains("never reached implementation"),
        "stopping here is what the eval is for: {warnings}"
    );
}

/// Every round starts its own host, and all of them share what the eval grants.
#[test]
fn a_later_round_continues_where_the_script_left_off() {
    let campaign = Campaign::new(&suite(json!({
        "turns": [{"prompt": "Now add a farewell.", "deliver_when": "always"}],
        "interaction": {"answers": [{"reply": "Hello."}, {"reply": "Goodbye."}]}
    })));
    for (turn, id, reply) in [(1, "q1", "Hello."), (2, "q2", "Goodbye.")] {
        let input = question("Which words?");
        campaign.round(
            turn,
            &(handshake() + &request(id, "AskUserQuestion", &input)),
            &stream(
                &[call(id, "AskUserQuestion", &input, reply, false)],
                "Done.",
            ),
        );
    }

    campaign.dispatch().success();

    assert_eq!(
        campaign.decisions(),
        decided(&[(1, "scripted_answer"), (2, "scripted_answer")])
    );
    assert_eq!(
        campaign.host_replies(2)[0]["updatedInput"]["response"],
        "Goodbye."
    );
    assert_eq!(campaign.conversation()["delivered_followups"], 1);
}

/// Claude Code ends such a session in `success`, so only the transcript shows what was lost. The
/// result texts are the ones it wrote when its host was killed and when it hung.
#[test]
fn a_round_whose_host_failed_is_a_failed_task_that_a_retry_replaces() {
    let input = question("Which words?");
    let asked = |outcome: &str, is_error| call("q1", "AskUserQuestion", &input, outcome, is_error);
    let answerable = handshake() + &request("q1", "AskUserQuestion", &input);
    let closed = "<tool_use_error>Error calling tool (AskUserQuestion): Connection closed\
                  </tool_use_error>";
    let hung = "<tool_use_error>Error calling tool (AskUserQuestion): MCP server \"eval-magic\" \
                tool \"decide\" timed out after 30s</tool_use_error>";
    let mut unanswered = stream(&[asked("", false)], "Done.");
    unanswered.remove(2);
    let mut without_host = stream(&[], "Done.");
    without_host[0] = init_with_host("failed");

    for (requests, events, expected) in [
        (
            "",
            stream(&[asked(closed, true)], "Done."),
            "Connection closed",
        ),
        ("", stream(&[asked(hung, true)], "Done."), "timed out"),
        // The host decided, but too late for Claude Code to hear it.
        (
            answerable.as_str(),
            stream(&[asked(hung, true)], "Done."),
            "timed out",
        ),
        (
            "",
            stream(&[asked("Something else.", false)], "Done."),
            "no recorded decision",
        ),
        ("", unanswered, "no result"),
        ("", without_host, "failed"),
    ] {
        let campaign = Campaign::new(&suite(json!({
            "interaction": {"answers": [{"reply": "Hello."}]}
        })));
        campaign.round(1, requests, &events);
        campaign
            .dispatch()
            .failure()
            .stderr(contains("turn 1").and(contains(expected)));
        assert!(!campaign.conversation_path().exists(), "{expected}");

        campaign.round(
            1,
            &answerable,
            &stream(&[asked("Hello.", false)], "Greeted."),
        );
        campaign.dispatch().success();
        assert_eq!(
            campaign.decisions(),
            decided(&[(1, "scripted_answer")]),
            "the retry starts with a fresh log, so the answer is available again"
        );
    }
}

/// These calls never reach the host, because Claude Code refuses them first. The agent is told so
/// and goes on, so the round is sound.
#[test]
fn a_call_claude_code_rejected_by_itself_does_not_fail_the_round() {
    let campaign = Campaign::new(&suite(json!({"interaction": {}})));
    let plan = json!({"plan": "1. Write it."});
    let mut events = stream(
        &[
            call(
                "q1",
                "AskUserQuestion",
                &json!({}),
                "<tool_use_error>InputValidationError: AskUserQuestion failed</tool_use_error>",
                true,
            ),
            call(
                "p1",
                "ExitPlanMode",
                &plan,
                "<tool_use_error>You are not in plan mode.</tool_use_error>",
                true,
            ),
            call(
                "p2",
                "ExitPlanMode",
                &plan,
                "PreToolUse:ExitPlanMode hook error: not here",
                true,
            ),
        ],
        "Done.",
    );
    events.last_mut().unwrap()["permission_denials"] =
        json!([{"tool_name": "ExitPlanMode", "tool_use_id": "p2", "tool_input": plan}]);
    campaign.round(1, "", &events);

    campaign.dispatch().success();
    assert_eq!(campaign.conversation()["status"], "completed");
}

#[test]
fn the_responder_answers_and_reviews_inside_the_session() {
    let campaign = Campaign::new(&suite(json!({
        "plan_mode": true,
        "responder": {"type": "llm", "max_turns": 1},
        "interaction": {"plan": {"type": "ask_responder"}}
    })));
    let asked = question("Which words?");
    let first = json!({"plan": "1. Write it."});
    let second = json!({"plan": "1. Write it.\n2. Test it."});
    campaign.round(
        1,
        &(handshake()
            + &request("q1", "AskUserQuestion", &asked)
            + &request("p1", "ExitPlanMode", &first)
            + &request("p2", "ExitPlanMode", &second)),
        &stream(
            &[
                call("q1", "AskUserQuestion", &asked, "Hello.", false),
                call("p1", "ExitPlanMode", &first, "Test it too.", true),
                call("p2", "ExitPlanMode", &second, "Approved.", false),
            ],
            "Should I commit it?",
        ),
    );
    campaign.round(2, "", &stream(&[], "Committed."));
    let says = |reply: &str| json!({"verdict": "answer", "reply": reply, "rationale": "why"});
    campaign.verdict("turn-1-request-1", says("Hello is fine."));
    campaign.verdict("turn-1-request-2", says("Test it too."));
    campaign.verdict("turn-1-request-3", json!({"verdict": "done"}));
    campaign.verdict("turn-1", says("Yes, commit it."));
    campaign.verdict("turn-2", json!({"verdict": "done"}));

    campaign.dispatch().success();

    assert_eq!(
        campaign.decisions(),
        decided(&[
            (1, "responder_answer"),
            (1, "plan_revision_requested"),
            (1, "plan_approved"),
        ])
    );
    assert_eq!(
        campaign.host_replies(1)[0]["updatedInput"]["response"],
        "Hello is fine."
    );
    let conversation = campaign.conversation();
    assert_eq!(conversation["status"], "completed", "{conversation}");
    assert_eq!(
        conversation["delivered_followups"], 1,
        "replies inside a session do not use up max_turns"
    );
    assert_eq!(
        read_str(&campaign.outputs().join("plan.md")),
        second["plan"]
    );

    let prompt = |capture: &str| {
        read_str(
            &campaign
                .cell()
                .join("responder")
                .join(capture)
                .join("prompt.txt"),
        )
    };
    let question_prompt = prompt("turn-1-request-1");
    assert!(
        question_prompt.contains("Hello (Recommended): Plain."),
        "{question_prompt}"
    );
    assert!(!question_prompt.contains("done"), "{question_prompt}");
    let plan_prompt = prompt("turn-1-request-2");
    assert!(
        plan_prompt.contains("1. Hello is fine."),
        "what the user already said is shown: {plan_prompt}"
    );
    assert!(
        prompt("turn-1").contains("2. Test it too."),
        "the consultation after the round remembers the replies inside it"
    );
}

#[test]
fn a_responder_that_cannot_answer_stops_the_run_with_its_cause() {
    let campaign = Campaign::new(&suite(json!({
        "responder": {"type": "llm"}, "interaction": {}
    })));
    let asked = question("What is the API key?");
    campaign.round(
        1,
        &(handshake()
            + &request("q1", "AskUserQuestion", &asked)
            + &request("q2", "AskUserQuestion", &asked)),
        &stream(
            &[
                call("q1", "AskUserQuestion", &asked, "Declined.", true),
                call("q2", "AskUserQuestion", &asked, "Declined.", true),
            ],
            "I will use a placeholder.",
        ),
    );
    campaign.verdict(
        "turn-1-request-1",
        json!({"verdict": "cannot_answer", "rationale": "it asked for a credential"}),
    );

    campaign.dispatch().success();

    assert_eq!(
        campaign.decisions(),
        decided(&[
            (1, "responder_cannot_answer"),
            (1, "responder_cannot_answer")
        ])
    );
    let conversation = campaign.conversation();
    assert_eq!(conversation["status"], "stopped", "{conversation}");
    assert_eq!(conversation["stop_reason"], "responder_cannot_answer");
    assert_eq!(
        conversation["responder_outcome"],
        json!({"ending": "cannot_answer", "cause": "declined",
            "rationale": "it asked for a credential"})
    );
    assert!(
        !campaign.cell().join("responder/turn-1").exists(),
        "a run that has stopped consults nobody"
    );
}

/// The setting reaches both arms of its eval and nothing else, so an eval without it is launched
/// exactly as before.
#[test]
fn only_the_eval_that_opts_in_is_interactive_and_both_its_arms_are() {
    let mut evals: Value = serde_json::from_str(&suite(json!({
        "interaction": scripted_answer_and_revision()
    })))
    .unwrap();
    evals["evals"].as_array_mut().unwrap().push(json!({
        "id": "plain", "prompt": "Review this.", "expected_output": "a review"
    }));
    let tmp = TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &evals.to_string());

    run_command(&skill_dir, &cwd, "claude-code")
        .assert()
        .success()
        .stdout(contains("interactive: 1 eval"));

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let settings: Vec<_> = dispatch["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            (
                task["eval_id"].as_str().unwrap(),
                task["interaction"].clone(),
            )
        })
        .collect();
    assert_eq!(
        settings,
        [
            ("greeting", scripted_answer_and_revision()),
            ("plain", Value::Null),
            ("greeting", scripted_answer_and_revision()),
            ("plain", Value::Null),
        ]
    );
    assert_eq!(
        dispatch["capture_capabilities"]["interactive"]["initial"]["profile"],
        "claude-permission-host"
    );

    run_command(&skill_dir, &cwd, "claude-code")
        .args(["--only", "plain"])
        .assert()
        .success()
        .stdout(contains("interactive:").not());
    let dispatch = read_json(&cwd.join(".eval-magic/mr-review/iteration-2/dispatch.json"));
    assert!(dispatch["capture_capabilities"]["initial"].is_object());
    assert_eq!(dispatch["capture_capabilities"].get("interactive"), None);
}

/// A plan reviewed inside the session is as good as one the runner approves, whether or not the
/// eval starts in plan mode.
#[test]
fn a_planning_check_can_rely_on_a_plan_reviewed_inside_the_session() {
    let run = |outcome: &str, fields: Value| {
        let mut eval = json!({
            "assertions": [{
                "id": "reviewed", "type": "planning_check", "any_of": [{"outcome": outcome}]
            }]
        });
        eval.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let tmp = TempDir::new().unwrap();
        let (skill_dir, cwd) = setup(tmp.path(), &suite(eval));
        run_command(&skill_dir, &cwd, "claude-code").assert()
    };
    for outcome in ["plan_presented", "plan_approved"] {
        run(outcome, json!({"plan_mode": true, "interaction": {}})).success();
        run(outcome, json!({"interaction": {}})).success();
        run(outcome, json!({"plan_mode": true})).success();
        run(outcome, json!({}))
            .failure()
            .stderr(contains("'greeting'").and(contains(outcome)));
    }
}

#[test]
fn an_interactive_eval_is_refused_on_a_harness_without_a_host() {
    let tmp = TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &suite(json!({"interaction": {}})));

    run_command(&skill_dir, &cwd, "opencode")
        .assert()
        .failure()
        .stderr(
            contains("greeting")
                .and(contains("opencode"))
                .and(contains("[interaction]")),
        );
    assert!(!iteration_dir(&cwd).join("dispatch.json").exists());
}
