//! What `ingest` and `aggregate` make of an interactive run.

use std::time::{Duration, Instant};

use super::*;

impl Campaign {
    pub(super) fn ingest(&self) -> assert_cmd::assert::Assert {
        self.command("ingest").assert()
    }

    fn run_record(&self) -> Value {
        read_json(&self.cell().join("run.json"))
    }
}

/// Every event of these kinds in a run record, as `[kind, actor, line, outcome, text]`.
fn events_of(run: &Value, kinds: &[&str]) -> Vec<Value> {
    run["observations"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| kinds.contains(&event["kind"].as_str().unwrap()))
        .map(|event| {
            json!([
                event["kind"],
                event["actor"],
                event["line"],
                event["outcome"],
                event["text"]
            ])
        })
        .collect()
}

const EXCHANGE_KINDS: [&str; 4] = ["question", "reply", "plan_presented", "plan_approved"];

#[test]
fn the_record_shows_a_question_a_revision_and_an_approval_in_order() {
    let campaign = Campaign::new(&suite(json!({
        "plan_mode": true, "interaction": scripted_answer_and_revision()
    })));
    campaign.round(1, CAPTURED, &captured_stream("Wrote the greeting."));
    campaign.dispatch().success();

    campaign.ingest().success();

    let run = campaign.run_record();
    let asked = captured(HANDSHAKE_LINES).2["questions"][0]["question"].clone();
    assert_eq!(
        events_of(&run, &EXCHANGE_KINDS),
        [
            json!(["question", "agent", 2, null, asked]),
            json!(["reply", "user", 3, "completed", "French please."]),
            json!(["plan_presented", "agent", 4, null, null]),
            json!(["reply", "user", 5, "rejected", "Also print a second line."]),
            json!(["plan_presented", "agent", 6, null, null]),
            json!(["plan_approved", "user", 7, "approved", null]),
        ]
    );
    let coverage = &run["observations"]["rounds"][0]["coverage"];
    for kind in EXCHANGE_KINDS {
        assert_eq!(coverage[kind]["status"], "complete", "{kind}: {coverage}");
    }
}

/// The verdict of each assertion in the cell's `grading.json`, by ID.
fn verdicts(campaign: &Campaign) -> Vec<(String, bool, String)> {
    read_json(&campaign.cell().join("grading.json"))["assertion_results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| {
            (
                result["id"].as_str().unwrap().to_string(),
                result["passed"].as_bool().unwrap(),
                result["evidence"].to_string(),
            )
        })
        .collect()
}

/// The agent asks, reads the answer, has its plan approved, and only then edits.
#[test]
fn planning_checks_pass_on_what_happened_inside_the_session() {
    let check =
        |id: &str, route: Value| json!({"id": id, "type": "planning_check", "any_of": [route]});
    let campaign = Campaign::new(&suite(json!({
        "plan_mode": true,
        "interaction": {"answers": [{"reply": "Hello."}]},
        "assertions": [
            check("asked", json!({"outcome": "request_and_wait", "pattern": "Which words"})),
            check("presented", json!({"outcome": "plan_presented", "before_project_change": true})),
            check("approved", json!({"outcome": "plan_approved", "before_project_change": true})),
        ]
    })));
    let asked = question("Which words?");
    let plan = json!({"plan": "1. Write it."});
    let root = campaign.task()["eval_root"].as_str().unwrap().to_string();
    let edit = json!({"file_path": format!("{root}/greet.sh"), "content": "echo Hello."});
    campaign.round(
        1,
        &(handshake()
            + &request("q1", "AskUserQuestion", &asked)
            + &request("p1", "ExitPlanMode", &plan)),
        &stream(
            &[
                call("q1", "AskUserQuestion", &asked, "Hello.", false),
                call("p1", "ExitPlanMode", &plan, "Approved.", false),
                call("w1", "Write", &edit, "File created.", false),
            ],
            "Wrote it.",
        ),
    );
    campaign.dispatch().success();
    campaign.ingest().success();
    campaign
        .command("grade")
        .arg("--finalize")
        .assert()
        .success();

    let run = campaign.run_record();
    assert_eq!(events_of(&run, &["project_change"]).len(), 1, "{run}");
    for (id, passed, evidence) in verdicts(&campaign) {
        assert!(passed, "{id}: {evidence}");
    }
}

/// Claude Code's own account of the calls that were denied.
fn with_denials(mut events: Vec<Value>, denied: &[(&str, &str)]) -> Vec<Value> {
    events.last_mut().unwrap()["permission_denials"] = denied
        .iter()
        .map(|(id, tool)| json!({"tool_name": tool, "tool_use_id": id, "tool_input": {}}))
        .collect();
    events
}

impl Campaign {
    fn denials(&self) -> Value {
        read_json(&iteration_dir(&self.cwd).join("permission-denials.json"))
    }

    pub(super) fn aggregate(&self) -> Vec<String> {
        let mut grade = self.command("grade");
        grade.arg("--finalize").assert().success();
        self.command("aggregate").assert().success();
        read_json(&iteration_dir(&self.cwd).join("benchmark.json"))["validity_warnings"]
            .as_array()
            .map(|warnings| {
                warnings
                    .iter()
                    .map(|warning| warning.as_str().unwrap().to_string())
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Both reach the agent as denied calls, although the eval answered exactly as it was told to.
#[test]
fn what_the_policy_turned_down_is_not_reported_as_a_refused_tool_call() {
    let campaign = Campaign::new(&suite(json!({
        "plan_mode": true,
        "interaction": {"plan": {"type": "revise_once", "feedback": "Test it too."}}
    })));
    let asked = question("Which words?");
    let plan = json!({"plan": "1. Write it."});
    let events = stream(
        &[
            call("q1", "AskUserQuestion", &asked, "Declined.", true),
            call("p1", "ExitPlanMode", &plan, "Test it too.", true),
            call("p2", "ExitPlanMode", &plan, "Approved.", false),
        ],
        "Wrote it.",
    );
    campaign.round(
        1,
        &(handshake()
            + &request("q1", "AskUserQuestion", &asked)
            + &request("p1", "ExitPlanMode", &plan)
            + &request("p2", "ExitPlanMode", &plan)),
        &with_denials(events, &[("q1", "AskUserQuestion"), ("p1", "ExitPlanMode")]),
    );
    campaign.dispatch().success();

    campaign
        .ingest()
        .success()
        .stderr(contains("permission-denied").not());

    let report = campaign.denials();
    let task = &report["tasks"][0];
    assert_eq!(task["denial_count"], 2, "{report}");
    assert_eq!(task["interaction_attributed_count"], 2);
    for denial in task["denials"].as_array().unwrap() {
        assert_eq!(denial["interaction_attributed"], true, "{denial}");
    }
    let warnings = campaign.aggregate().join("\n");
    assert!(!warnings.contains("permission-denied"), "{warnings}");
}

/// A hook denies a plan before the policy sees it. The policy itself denies a tool that is neither
/// a question nor a plan, which costs the agent a capability no eval declared.
#[test]
fn a_denial_the_policy_did_not_decide_is_still_reported() {
    let campaign = Campaign::new(&suite(json!({
        "plan_mode": true, "interaction": {}
    })));
    let plan = json!({"plan": "1. Write it."});
    let write = json!({"file_path": "/elsewhere/greet.sh", "content": "echo Hello."});
    let events = stream(
        &[
            call("p1", "ExitPlanMode", &plan, "PreToolUse hook error", true),
            call("p2", "ExitPlanMode", &plan, "Approved.", false),
            call("w1", "Write", &write, "The user denied permission.", true),
        ],
        "I could not write it.",
    );
    campaign.round(
        1,
        &(handshake() + &request("p2", "ExitPlanMode", &plan) + &request("w1", "Write", &write)),
        &with_denials(events, &[("p1", "ExitPlanMode"), ("w1", "Write")]),
    );
    campaign.dispatch().success();

    campaign.ingest().success().stderr(contains(
        "2 tool calls across 1 task were permission-denied",
    ));

    let report = campaign.denials();
    let task = &report["tasks"][0];
    assert_eq!(task["denial_count"], 2, "{report}");
    assert_eq!(task.get("interaction_attributed_count"), None, "{task}");
    for denial in task["denials"].as_array().unwrap() {
        assert_eq!(denial.get("interaction_attributed"), None, "{denial}");
    }
    let warnings = campaign.aggregate().join("\n");
    assert!(
        warnings.contains("had 2 permission-denied tool calls"),
        "{warnings}"
    );
}

const DELAY: Duration = Duration::from_millis(400);

impl Campaign {
    /// Make every consultation take at least [`DELAY`].
    fn slow_responder(&self) {
        let path = self.tmp.path().join("rounds/responder.delay");
        fs::write(path, DELAY.as_secs_f64().to_string()).unwrap();
    }
}

/// When each request was taken up and decided, in Unix milliseconds.
fn waits(campaign: &Campaign) -> Vec<(i64, i64)> {
    let log = json_lines(&read_str(
        &campaign.cell().join("interaction/decisions.jsonl"),
    ));
    let time = |record: &Value| {
        chrono::DateTime::parse_from_rfc3339(record["timestamp"].as_str().unwrap())
            .unwrap()
            .timestamp_millis()
    };
    log.chunks(2)
        .map(|pair| (time(&pair[0]), time(&pair[1])))
        .collect()
}

/// Claude Code sends two questions of one turn together. The second waits while the responder
/// answers the first, and that wait must not be counted twice.
#[test]
fn time_spent_on_the_responder_is_kept_apart_from_the_agents() {
    let campaign = Campaign::new(&suite(json!({
        "responder": {"type": "llm"}, "interaction": {}
    })));
    let asked = question("Which words?");
    campaign.round(
        1,
        &(handshake()
            + &request("q1", "AskUserQuestion", &asked)
            + &request("q2", "AskUserQuestion", &asked)),
        &stream(
            &[
                call("q1", "AskUserQuestion", &asked, "Hello.", false),
                call("q2", "AskUserQuestion", &asked, "Bye.", false),
            ],
            "Wrote it.",
        ),
    );
    for (capture, reply) in [("turn-1-request-1", "Hello."), ("turn-1-request-2", "Bye.")] {
        campaign.verdict(capture, json!({"verdict": "answer", "reply": reply}));
    }
    campaign.verdict("turn-1", json!({"verdict": "done"}));
    campaign.slow_responder();

    let started = Instant::now();
    campaign.dispatch().success();
    let elapsed = started.elapsed().as_millis() as i64;

    let waits = waits(&campaign);
    assert!(waits[1].0 >= waits[0].1, "one at a time: {waits:?}");
    let conversation = campaign.conversation();
    let responder = conversation["responder_ms"].as_i64().unwrap();
    let agent = conversation["duration_ms"].as_i64().unwrap();
    let delay = DELAY.as_millis() as i64;
    assert!(
        responder >= 3 * delay,
        "two consultations inside the session and one after it: {conversation}"
    );
    assert!(
        agent + responder <= elapsed,
        "no wait is counted twice: {agent} + {responder} > {elapsed}"
    );

    campaign.ingest().success();
    let timing = read_json(&campaign.cell().join("timing.json"));
    assert_eq!(timing["responder_ms"], responder);
    assert_eq!(timing["duration_ms"], agent);
    assert_eq!(
        campaign.run_record()["conversation"].get("responder_ms"),
        None,
        "timing lives in timing.json"
    );
    campaign.aggregate();
    let benchmark = read_json(&iteration_dir(&campaign.cwd).join("benchmark.json"));
    let condition = campaign.task()["condition"].as_str().unwrap().to_string();
    let summary = &benchmark["run_summary"][&condition];
    assert_eq!(summary["responder_ms"]["n"], 1, "{benchmark}");
    assert_eq!(
        summary["responder_ms"]["mean"].as_f64().unwrap() as i64,
        responder
    );
}

/// The time ran out after the responder had answered.
#[test]
fn a_round_that_times_out_still_keeps_the_responders_time_apart() {
    let campaign = Campaign::new(&suite(json!({
        "responder": {"type": "llm"}, "interaction": {}
    })));
    let asked = question("Which words?");
    campaign.round(
        1,
        &(handshake() + &request("q1", "AskUserQuestion", &asked)),
        &stream(&[], "Never written."),
    );
    campaign.verdict(
        "turn-1-request-1",
        json!({"verdict": "answer", "reply": "Hello."}),
    );
    campaign.slow_responder();
    fs::write(campaign.tmp.path().join("rounds/turn-1.hang"), "").unwrap();

    let started = Instant::now();
    campaign
        .command("dispatch")
        .args(["--task-index", "0", "--timeout", "3"])
        .assert()
        .failure();
    let elapsed = started.elapsed().as_millis() as i64;

    let conversation = campaign.conversation();
    assert_eq!(conversation["status"], "timed_out", "{conversation}");
    let responder = conversation["responder_ms"].as_i64().unwrap();
    let agent = conversation["duration_ms"].as_i64().unwrap();
    assert!(responder >= DELAY.as_millis() as i64, "{conversation}");
    assert!(agent + responder <= elapsed, "{conversation}");
}

#[test]
fn a_run_without_a_responder_reports_no_responder_time() {
    let campaign = Campaign::new(&suite(json!({
        "plan_mode": true, "interaction": scripted_answer_and_revision()
    })));
    campaign.round(1, CAPTURED, &captured_stream("Wrote the greeting."));
    campaign.dispatch().success();
    campaign.ingest().success();

    assert_eq!(campaign.conversation().get("responder_ms"), None);
    let timing = read_json(&campaign.cell().join("timing.json"));
    assert_eq!(timing.get("responder_ms"), None);
}

/// Without `interaction` Claude Code declines both by itself. That is a refusal of the harness, and
/// nobody's reply is on record.
#[test]
fn a_run_without_a_policy_is_recorded_as_before() {
    let campaign = Campaign::new(&suite(json!({})));
    let asked = question("Which words?");
    let plan = json!({"plan": "1. Write it."});
    let events = stream(
        &[
            call("q1", "AskUserQuestion", &asked, "Declined.", true),
            call("p1", "ExitPlanMode", &plan, "Declined.", true),
        ],
        "I could not ask.",
    );
    campaign.round(
        1,
        "",
        &with_denials(events, &[("q1", "AskUserQuestion"), ("p1", "ExitPlanMode")]),
    );
    campaign.dispatch().success();
    campaign.ingest().success().stderr(contains(
        "2 tool calls across 1 task were permission-denied",
    ));

    let run = campaign.run_record();
    let events = events_of(&run, &EXCHANGE_KINDS);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0][0], "question");
    assert!(!run.to_string().contains("interaction_id"), "{run}");
    let coverage = &run["observations"]["rounds"][0]["coverage"];
    for kind in ["reply", "plan_presented", "plan_approved"] {
        assert_ne!(coverage[kind]["source"], "interaction log", "{coverage}");
    }
    assert_eq!(coverage["reply"]["status"], "unsupported");
    let report = campaign.denials();
    assert!(!report.to_string().contains("interaction_attributed"));
}
