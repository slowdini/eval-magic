use serde_json::json;

use super::*;
use crate::adapters::interaction::{Consulted, ResponderNote, ResponderReply, settle};
use crate::core::{InteractionAnswer, ResponderStopCause};

fn policy(interaction: Value) -> HostPolicy {
    serde_json::from_value(json!({
        "interaction": interaction, "act_mode": "bypassPermissions", "round": 1
    }))
    .unwrap()
}

/// The same policy in an eval that has a responder.
fn with_responder(interaction: Value) -> HostPolicy {
    HostPolicy {
        responder: Some(HostResponder {
            config: ResponderConfig {
                command: "respond".into(),
                iteration_dir: "/iteration".into(),
                capture_dir: "/captures".into(),
                task_prompt: "Write a greeting.".into(),
                prior_replies: Vec::new(),
                deadline_ms: None,
            },
            claude_env: BTreeSet::new(),
        }),
        ..policy(interaction)
    }
}

fn question(id: &str, texts: &[&str]) -> PermissionRequest {
    let questions: Vec<Value> = texts.iter().map(|text| json!({"question": text})).collect();
    request(id, "AskUserQuestion", json!({"questions": questions}))
}

fn plan(id: &str) -> PermissionRequest {
    request(id, "ExitPlanMode", json!({"plan": "1. Write hello.py"}))
}

fn request(id: &str, tool: &str, input: Value) -> PermissionRequest {
    PermissionRequest::from_arguments(
        &json!({"tool_name": tool, "input": input, "tool_use_id": id}),
    )
}

#[derive(Debug, Clone, PartialEq)]
struct Told {
    reason: DecisionReason,
    message: Option<String>,
    responder: Option<ResponderNote>,
}

/// Decide every request in turn, carrying the history forward as the host does.
fn session(policy: &HostPolicy, requests: &[PermissionRequest]) -> Vec<Told> {
    consulting(policy, requests, &[])
}

type Said = Result<ResponderReply, ResponderStopCause>;

/// [`session`], with a responder that says `said` in order. Every reply has to be used, so a
/// request that reaches the responder too rarely or too often fails the test.
fn consulting(policy: &HostPolicy, requests: &[PermissionRequest], said: &[Said]) -> Vec<Told> {
    let mut history = History::default();
    let mut said = said.iter().cloned();
    let decisions = requests
        .iter()
        .map(|request| {
            let decision = match decide(policy, &history, request) {
                Step::Decided(decision) => decision,
                Step::Consult(ask) => {
                    let consulted = Consulted {
                        reply: said.next().expect("the responder was asked too often"),
                        rationale: None,
                    };
                    settle(
                        &policy.interaction,
                        &history,
                        &ask,
                        consulted,
                        "capture".into(),
                    )
                }
            };
            let message = request.message(&decision.outcome);
            history.record(
                1,
                request.tool_use_id.as_deref(),
                decision.reason,
                users_words(decision.reason, message.as_deref()),
                decision.responder.is_some(),
            );
            Told {
                reason: decision.reason,
                message,
                responder: decision.responder,
            }
        })
        .collect();
    assert_eq!(said.count(), 0, "the responder was asked too rarely");
    decisions
}

fn say(text: &str) -> Said {
    Ok(ResponderReply::Say(text.into()))
}

/// The reasons and the text the agent received, for tests about who decided.
fn told(decisions: &[Told]) -> Vec<(DecisionReason, &str)> {
    decisions
        .iter()
        .map(|decision| {
            (
                decision.reason,
                decision.message.as_deref().unwrap_or_default(),
            )
        })
        .collect()
}

fn answered(reply: &str) -> Told {
    Told {
        reason: DecisionReason::ScriptedAnswer,
        message: Some(reply.to_owned()),
        responder: None,
    }
}

fn approved() -> Told {
    Told {
        reason: DecisionReason::PlanApproved,
        message: None,
        responder: None,
    }
}

fn denied(reason: DecisionReason, message: &str) -> Told {
    Told {
        reason,
        message: Some(message.to_owned()),
        responder: None,
    }
}

#[test]
fn answers_are_given_out_in_order_until_none_are_left() {
    let policy = policy(json!({
        "answers": [{"reply": "French."}, {"reply": "Formal."}],
        "plan": {"type": "approve"},
        "max_replies": 8
    }));

    assert_eq!(
        session(
            &policy,
            &[
                question("q1", &["Which language?"]),
                question("q2", &["Which tone?"]),
                question("q3", &["Which file?"]),
            ]
        ),
        [
            answered("French."),
            answered("Formal."),
            denied(DecisionReason::NoScriptedAnswer, QUESTION_DECLINED),
        ]
    );
}

/// An answer meant for one question must not reach another, and an unexpected question must
/// not use it up.
#[test]
fn a_mismatched_question_is_declined_and_leaves_the_answer_for_a_later_one() {
    let policy = policy(json!({
        "answers": [{"reply": "French.", "question_matches": "(?i)language"}],
        "plan": {"type": "approve"},
        "max_replies": 8
    }));

    assert_eq!(
        session(
            &policy,
            &[
                question("q1", &["Which file?"]),
                question("q2", &["Which Language?"]),
            ]
        ),
        [
            denied(DecisionReason::QuestionMismatch, QUESTION_DECLINED),
            answered("French."),
        ]
    );
}

#[test]
fn one_answer_covers_a_request_with_several_questions_and_matches_any_of_them() {
    let policy = policy(json!({
        "answers": [{"reply": "French, and formal.", "question_matches": "tone"}],
        "plan": {"type": "approve"},
        "max_replies": 8
    }));

    assert_eq!(
        session(
            &policy,
            &[question("q1", &["Which language?", "Which tone?"])]
        ),
        [answered("French, and formal.")]
    );
}

#[test]
fn an_approve_policy_approves_every_plan() {
    let policy = policy(json!({
        "answers": [], "plan": {"type": "approve"}, "max_replies": 0
    }));

    assert_eq!(
        session(&policy, &[plan("p1"), plan("p2")]),
        [approved(), approved()]
    );
}

#[test]
fn a_revise_once_policy_sends_the_first_plan_back_and_approves_the_next() {
    let policy = policy(json!({
        "answers": [],
        "plan": {"type": "revise_once", "feedback": "Add a second line."},
        "max_replies": 8
    }));

    assert_eq!(
        session(&policy, &[plan("p1"), plan("p2"), plan("p3")]),
        [
            denied(
                DecisionReason::PlanRevisionRequested,
                "The user has not approved this plan and asked for a revision: Add a second line.",
            ),
            approved(),
            approved(),
        ]
    );
}

#[test]
fn a_refuse_policy_never_approves_a_plan() {
    let policy = policy(json!({
        "answers": [], "plan": {"type": "refuse"}, "max_replies": 8
    }));
    let refused = denied(DecisionReason::PlanRefused, PLAN_NOT_APPROVED);

    assert_eq!(
        session(&policy, &[plan("p1"), plan("p2")]),
        [refused.clone(), refused]
    );
}

#[test]
fn a_spent_reply_limit_declines_questions_but_still_approves_a_plan() {
    let policy = policy(json!({
        "answers": [{"reply": "French."}, {"reply": "Formal."}],
        "plan": {"type": "approve"},
        "max_replies": 1
    }));

    assert_eq!(
        session(
            &policy,
            &[
                question("q1", &["Which language?"]),
                question("q2", &["Which tone?"]),
                plan("p1"),
            ]
        ),
        [
            answered("French."),
            denied(DecisionReason::ReplyLimitReached, QUESTION_DECLINED),
            approved(),
        ]
    );
}

/// The policy wanted this plan revised. Approving it because the revision could not be sent
/// would grant something the suite did not.
#[test]
fn a_revision_blocked_by_the_reply_limit_never_becomes_an_approval() {
    let policy = policy(json!({
        "answers": [{"reply": "French."}],
        "plan": {"type": "revise_once", "feedback": "Add a second line."},
        "max_replies": 1
    }));
    let blocked = denied(DecisionReason::ReplyLimitReached, PLAN_NOT_APPROVED);

    assert_eq!(
        session(
            &policy,
            &[question("q1", &["Which language?"]), plan("p1"), plan("p2")]
        ),
        [answered("French."), blocked.clone(), blocked]
    );
}

#[test]
fn a_revision_counts_toward_the_reply_limit() {
    let policy = policy(json!({
        "answers": [{"reply": "French."}],
        "plan": {"type": "revise_once", "feedback": "Add a second line."},
        "max_replies": 1
    }));

    assert_eq!(
        session(&policy, &[plan("p1"), question("q1", &["Which language?"])])[1],
        denied(DecisionReason::ReplyLimitReached, QUESTION_DECLINED)
    );
}

#[test]
fn every_other_tool_is_denied() {
    let policy = policy(json!({
        "answers": [{"reply": "French."}], "plan": {"type": "approve"}, "max_replies": 8
    }));

    assert_eq!(
        session(
            &policy,
            &[
                request("w1", "Write", json!({"file_path": "a", "content": "b"})),
                request("b1", "Bash", json!({"command": "ls"})),
            ]
        ),
        [
            denied(DecisionReason::UnsupportedTool, PERMISSION_DENIED),
            denied(DecisionReason::UnsupportedTool, PERMISSION_DENIED),
        ]
    );
}

/// The log is keyed by the ID, so granting it twice would leave two decisions for one call.
#[test]
fn a_repeated_id_is_denied_and_uses_nothing_up() {
    let policy = policy(json!({
        "answers": [{"reply": "French."}, {"reply": "Formal."}],
        "plan": {"type": "approve"},
        "max_replies": 8
    }));

    assert_eq!(
        session(
            &policy,
            &[
                question("q1", &["Which language?"]),
                question("q1", &["Which language?"]),
                question("q1", &[]),
                request("q1", "Write", json!({})),
                question("q2", &["Which tone?"]),
            ]
        ),
        [
            answered("French."),
            denied(DecisionReason::DuplicateRequest, QUESTION_DECLINED),
            denied(DecisionReason::DuplicateRequest, QUESTION_DECLINED),
            denied(DecisionReason::DuplicateRequest, PERMISSION_DENIED),
            answered("Formal."),
        ]
    );
}

#[test]
fn requests_without_usable_content_are_malformed_and_use_nothing_up() {
    let policy = policy(json!({
        "answers": [{"reply": "French."}], "plan": {"type": "approve"}, "max_replies": 8
    }));
    let malformed = |message| denied(DecisionReason::MalformedRequest, message);
    let cases = [
        (question("q1", &[]), QUESTION_DECLINED),
        (question("q2", &["Which language?", " "]), QUESTION_DECLINED),
        (
            request("q3", "AskUserQuestion", json!({"questions": "?"})),
            QUESTION_DECLINED,
        ),
        (request("p1", "ExitPlanMode", json!({})), PLAN_NOT_APPROVED),
        (
            request("p2", "ExitPlanMode", json!({"plan": "\n"})),
            PLAN_NOT_APPROVED,
        ),
        (
            PermissionRequest::from_arguments(
                &json!({"tool_name": "ExitPlanMode", "input": {"plan": "1. Write"}}),
            ),
            PLAN_NOT_APPROVED,
        ),
        (request(" ", "Write", json!({})), PERMISSION_DENIED),
        (
            PermissionRequest::from_arguments(&json!({"tool_use_id": "x"})),
            PERMISSION_DENIED,
        ),
        (
            PermissionRequest::from_arguments(&Value::Null),
            PERMISSION_DENIED,
        ),
    ];
    let (mut requests, mut expected): (Vec<_>, Vec<_>) = cases
        .into_iter()
        .map(|(request, message)| (request, malformed(message)))
        .unzip();
    requests.push(question("q4", &["Which language?"]));
    expected.push(answered("French."));

    assert_eq!(session(&policy, &requests), expected);
}

#[test]
fn the_responder_answers_only_what_the_script_does_not_cover() {
    let policy = with_responder(json!({
        "answers": [{"reply": "French.", "question_matches": "(?i)language"}]
    }));

    let decisions = consulting(
        &policy,
        &[
            question("q1", &["Which file?"]),
            question("q2", &["Which language?"]),
            question("q3", &["Which tone?"]),
        ],
        &[say("hello.py"), say("Formal.")],
    );

    assert_eq!(
        told(&decisions),
        [
            (DecisionReason::ResponderAnswer, "hello.py"),
            (DecisionReason::ScriptedAnswer, "French."),
            (DecisionReason::ResponderAnswer, "Formal."),
        ]
    );
    assert_eq!(decisions[1].responder, None);
}

/// A responder answers questions in any eval that has one, but reviews plans only when the
/// eval says so.
#[test]
fn a_plan_reaches_the_responder_only_under_ask_responder() {
    assert_eq!(
        consulting(&with_responder(json!({})), &[plan("p1")], &[]),
        [approved()]
    );

    let policy = with_responder(json!({"plan": {"type": "ask_responder"}}));
    assert_eq!(
        told(&consulting(
            &policy,
            &[plan("p1"), plan("p2")],
            &[say("Add a second line."), Ok(ResponderReply::Approve)],
        )),
        [
            (
                DecisionReason::PlanRevisionRequested,
                "The user has not approved this plan and asked for a revision: Add a second line."
            ),
            (DecisionReason::PlanApproved, ""),
        ]
    );
}

/// The run is recorded as stopped at this point, so nothing after it may look like the user
/// was still answering, and no more money is spent on a responder that cannot.
#[test]
fn a_responder_that_cannot_answer_declines_this_and_every_later_request() {
    let policy = with_responder(json!({"plan": {"type": "ask_responder"}}));
    let mut scripted = policy.clone();
    scripted.interaction.answers = vec![InteractionAnswer {
        reply: "French.".into(),
        question_matches: Some("language".into()),
    }];

    for (policy, first) in [
        (&policy, Err(ResponderStopCause::DispatchTimedOut)),
        (&scripted, Ok(ResponderReply::Approve)),
    ] {
        let decisions = consulting(
            policy,
            &[
                question("q1", &["Which file?"]),
                question("q2", &["Which language?"]),
                plan("p1"),
            ],
            std::slice::from_ref(&first),
        );
        let reason = DecisionReason::ResponderCannotAnswer;
        assert_eq!(
            told(&decisions),
            [
                (reason, QUESTION_DECLINED),
                (reason, QUESTION_DECLINED),
                (reason, PLAN_NOT_APPROVED),
            ]
        );
        let cause = first.err().unwrap_or(ResponderStopCause::MalformedVerdict);
        assert_eq!(decisions[0].responder.as_ref().unwrap().cause, Some(cause));
        assert_eq!(decisions[1].responder, None);
    }
}

/// Approving is not a reply, so a plan can still be approved with none left. Sending it back
/// is, and asking again about the next plan could not change that.
#[test]
fn the_responder_is_not_asked_for_replies_the_limit_forbids() {
    let policy = with_responder(json!({
        "plan": {"type": "ask_responder"}, "max_replies": 1
    }));
    let spent = question("q1", &["Which file?"]);

    assert_eq!(
        told(&consulting(
            &policy,
            &[spent.clone(), question("q2", &["Which tone?"]), plan("p1")],
            &[say("hello.py"), Ok(ResponderReply::Approve)],
        ))[1..],
        [
            (DecisionReason::ReplyLimitReached, QUESTION_DECLINED),
            (DecisionReason::PlanApproved, ""),
        ]
    );
    assert_eq!(
        told(&consulting(
            &policy,
            &[spent, plan("p1"), plan("p2")],
            &[say("hello.py"), say("Add a second line.")],
        ))[1..],
        [
            (DecisionReason::ReplyLimitReached, PLAN_NOT_APPROVED),
            (DecisionReason::ReplyLimitReached, PLAN_NOT_APPROVED),
        ]
    );
}

#[test]
fn a_policy_with_a_missing_unknown_or_unusable_field_is_rejected() {
    let usable = json!({"interaction": {}, "act_mode": "bypassPermissions", "round": 1});
    let changed = |pointer: &str, value: Value| {
        let mut policy = usable.clone();
        policy[pointer] = value;
        policy
    };
    let without = |key: &str| {
        let mut policy = usable.clone();
        policy.as_object_mut().unwrap().remove(key);
        policy
    };
    for (value, expected) in [
        (without("interaction"), "missing field `interaction`"),
        (without("act_mode"), "missing field `act_mode`"),
        (without("round"), "missing field `round`"),
        (changed("extra", json!(1)), "unknown field `extra`"),
        (
            changed(
                "interaction",
                json!({"answers": [{"reply": "a", "matches": "b"}]}),
            ),
            "unknown field `matches`",
        ),
        (
            changed(
                "interaction",
                json!({"plan": {"type": "approve", "feedback": "x"}}),
            ),
            "unknown field `feedback`",
        ),
        (
            changed("interaction", json!({"plan": {"type": "revise_once"}})),
            "missing field `feedback`",
        ),
        (
            changed("interaction", json!({"answers": [{"reply": " "}]})),
            "blank",
        ),
        (
            changed("interaction", json!({"plan": {"type": "ask_responder"}})),
            "ask_responder",
        ),
    ] {
        let error = serde_json::from_value::<HostPolicy>(value)
            .map_err(|error| error.to_string())
            .and_then(|policy| policy.validate())
            .unwrap_err();
        assert!(
            error.contains(expected),
            "expected {expected:?} in {error:?}"
        );
    }
}

#[test]
fn the_host_reads_and_writes_the_flat_responder_policy_and_rejects_extra_fields() {
    let mut original = json!({
        "command": "respond",
        "iteration_dir": "/iteration",
        "capture_dir": "/captures",
        "task_prompt": "Write a greeting.",
        "prior_replies": ["In French."],
        "deadline_ms": 12345,
        "claude_env": ["CLAUDE_ENV"]
    });
    let parsed: HostResponder = serde_json::from_value(original.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), original);
    original["extra"] = json!(false);
    assert!(serde_json::from_value::<HostResponder>(original).is_err());
}

#[test]
fn a_question_is_shown_with_its_options() {
    let input = json!({"questions": [
        {"question": "Which language?", "header": "Language", "multiSelect": false,
            "options": [
                {"label": "English (Recommended)", "description": "Print Hello."},
                {"label": "French"}
            ]},
        {"question": "Which files?", "multiSelect": true, "options": [{"label": "a.py"}]}
    ]});

    assert_eq!(
        question_prompt(&input),
        "1. Which language?\n   - English (Recommended): Print Hello.\n   - French\n\
         2. Which files? (more than one option may be picked)\n   - a.py"
    );
}
