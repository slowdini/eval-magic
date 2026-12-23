//! What the host answers, decided before the session starts.
//!
//! [`decide`] is pure: the same policy, history and request always give the same decision. The
//! history comes from the log, so a restarted host decides as the first one would have.

use std::collections::BTreeSet;

use regex::Regex;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// The tool Claude Code uses to ask the user multiple-choice questions.
const QUESTION_TOOL: &str = "AskUserQuestion";
/// The tool Claude Code uses to present a plan and ask to leave plan mode.
const PLAN_TOOL: &str = "ExitPlanMode";

/// What the agent reads when a question gets no answer.
const QUESTION_DECLINED: &str = "The user declined to answer this question.";
/// What the agent reads when a plan is neither approved nor sent back with feedback.
const PLAN_NOT_APPROVED: &str = "The user has not approved this plan.";
/// What the agent reads before the feedback on a plan. A denial arrives as a tool error, and an
/// agent that cannot tell the feedback is the user's presents the same plan again.
const REVISION_REQUESTED: &str = "The user has not approved this plan and asked for a revision:";
/// What the agent reads when any other tool asks for permission.
const PERMISSION_DENIED: &str = "The user denied permission for this tool call.";

/// The decisions a suite makes in advance, read from the file `--policy` names.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HostPolicy {
    /// Answers in the order they are given out, one per question request.
    answers: Vec<ScriptedAnswer>,
    plan: PlanPolicy,
    /// How many answers and revision requests the agent may receive in total. Approving or
    /// refusing a plan is not a reply, just as a responder's `max_turns` leaves out the approval.
    max_replies: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptedAnswer {
    #[serde(deserialize_with = "non_blank")]
    reply: String,
    /// Give this answer only to a request whose question text matches.
    #[serde(default, deserialize_with = "pattern")]
    question_matches: Option<Regex>,
}

/// How presented plans are treated. The variants without data are written with braces because
/// serde ignores unknown fields on an internally tagged unit variant.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum PlanPolicy {
    Approve {},
    /// Send the first plan back with this feedback, then approve the next one.
    ReviseOnce {
        #[serde(deserialize_with = "non_blank")]
        feedback: String,
    },
    Refuse {},
}

fn non_blank<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text = String::deserialize(deserializer)?;
    if text.trim().is_empty() {
        return Err(D::Error::custom("the text sent to the agent is blank"));
    }
    Ok(text)
}

fn pattern<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Regex>, D::Error> {
    let pattern = String::deserialize(deserializer)?;
    Regex::new(&pattern)
        .map(Some)
        .map_err(|error| D::Error::custom(format!("invalid question_matches regex: {error}")))
}

/// One permission request, as Claude Code passes it to the tool. Fields that are missing or have
/// the wrong type stay absent, so a malformed request is still logged and denied.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PermissionRequest {
    pub(super) tool_use_id: Option<String>,
    pub(super) tool: Option<String>,
    pub(super) input: Value,
}

impl PermissionRequest {
    pub(super) fn from_arguments(arguments: &Value) -> Self {
        let text = |key: &str| {
            arguments
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
                .map(str::to_string)
        };
        Self {
            tool_use_id: text("tool_use_id"),
            tool: text("tool_name"),
            input: arguments.get("input").cloned().unwrap_or(Value::Null),
        }
    }

    /// Whether this is a question or a plan, the two requests a policy can grant.
    pub(super) fn is_interactive(&self) -> bool {
        matches!(self.tool.as_deref(), Some(QUESTION_TOOL | PLAN_TOOL))
    }
}

/// Why a request was decided the way it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DecisionReason {
    ScriptedAnswer,
    QuestionMismatch,
    NoScriptedAnswer,
    PlanApproved,
    PlanRevisionRequested,
    PlanRefused,
    ReplyLimitReached,
    UnsupportedTool,
    DuplicateRequest,
    MalformedRequest,
}

/// What goes back to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Allow the question, with this reply as the user's response.
    Answer(String),
    /// Allow the call as the agent made it.
    Approve,
    /// Deny the call, with this message.
    Deny(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decision {
    pub(super) reason: DecisionReason,
    pub(super) outcome: Outcome,
}

/// What earlier decisions used up.
#[derive(Debug, Default)]
pub(crate) struct History {
    answers: u32,
    revisions: u32,
    decided: BTreeSet<String>,
}

impl History {
    pub(super) fn record(&mut self, tool_use_id: Option<&str>, reason: DecisionReason) {
        match reason {
            DecisionReason::ScriptedAnswer => self.answers += 1,
            DecisionReason::PlanRevisionRequested => self.revisions += 1,
            _ => {}
        }
        if let Some(id) = tool_use_id {
            self.decided.insert(id.to_string());
        }
    }

    fn replies(&self) -> u32 {
        self.answers + self.revisions
    }
}

/// Decide one request. Anything the policy does not grant is denied.
pub(super) fn decide(
    policy: &HostPolicy,
    history: &History,
    request: &PermissionRequest,
) -> Decision {
    use DecisionReason::*;

    let tool = request.tool.as_deref();
    let deny = |reason| Decision {
        reason,
        outcome: Outcome::Deny(refusal(tool).to_string()),
    };
    let (Some(id), Some(tool)) = (request.tool_use_id.as_deref(), tool) else {
        return deny(MalformedRequest);
    };
    if history.decided.contains(id) {
        return deny(DuplicateRequest);
    }
    let limit_reached = history.replies() >= policy.max_replies;
    match tool {
        QUESTION_TOOL => {
            let Some(questions) = question_text(&request.input) else {
                return deny(MalformedRequest);
            };
            let Some(answer) = policy.answers.get(history.answers as usize) else {
                return deny(NoScriptedAnswer);
            };
            if !answer.fits(&questions) {
                return deny(QuestionMismatch);
            }
            if limit_reached {
                return deny(ReplyLimitReached);
            }
            Decision {
                reason: ScriptedAnswer,
                outcome: Outcome::Answer(answer.reply.clone()),
            }
        }
        PLAN_TOOL => {
            if !presents_plan(&request.input) {
                return deny(MalformedRequest);
            }
            match &policy.plan {
                PlanPolicy::Refuse {} => deny(PlanRefused),
                PlanPolicy::ReviseOnce { .. } if history.revisions == 0 && limit_reached => {
                    deny(ReplyLimitReached)
                }
                PlanPolicy::ReviseOnce { feedback } if history.revisions == 0 => Decision {
                    reason: PlanRevisionRequested,
                    outcome: Outcome::Deny(format!("{REVISION_REQUESTED} {feedback}")),
                },
                PlanPolicy::Approve {} | PlanPolicy::ReviseOnce { .. } => Decision {
                    reason: PlanApproved,
                    outcome: Outcome::Approve,
                },
            }
        }
        _ => deny(UnsupportedTool),
    }
}

impl ScriptedAnswer {
    fn fits(&self, questions: &str) -> bool {
        self.question_matches
            .as_ref()
            .is_none_or(|pattern| pattern.is_match(questions))
    }
}

fn refusal(tool: Option<&str>) -> &'static str {
    match tool {
        Some(QUESTION_TOOL) => QUESTION_DECLINED,
        Some(PLAN_TOOL) => PLAN_NOT_APPROVED,
        _ => PERMISSION_DENIED,
    }
}

/// Every question in the request, one per line. `None` when there are none or one has no text.
fn question_text(input: &Value) -> Option<String> {
    let questions = input.get("questions")?.as_array()?;
    let texts = questions
        .iter()
        .map(|question| {
            question
                .get("question")?
                .as_str()
                .filter(|text| !text.trim().is_empty())
        })
        .collect::<Option<Vec<_>>>()?;
    (!texts.is_empty()).then(|| texts.join("\n"))
}

fn presents_plan(input: &Value) -> bool {
    input
        .get("plan")
        .and_then(Value::as_str)
        .is_some_and(|plan| !plan.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn policy(value: Value) -> HostPolicy {
        serde_json::from_value(value).unwrap()
    }

    fn rejection(value: Value) -> String {
        serde_json::from_value::<HostPolicy>(value)
            .unwrap_err()
            .to_string()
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

    /// Decide every request in turn, carrying the history forward as the host does.
    fn session(policy: &HostPolicy, requests: &[PermissionRequest]) -> Vec<Decision> {
        let mut history = History::default();
        requests
            .iter()
            .map(|request| {
                let decision = decide(policy, &history, request);
                history.record(request.tool_use_id.as_deref(), decision.reason);
                decision
            })
            .collect()
    }

    fn answered(reply: &str) -> Decision {
        Decision {
            reason: DecisionReason::ScriptedAnswer,
            outcome: Outcome::Answer(reply.into()),
        }
    }

    fn approved() -> Decision {
        Decision {
            reason: DecisionReason::PlanApproved,
            outcome: Outcome::Approve,
        }
    }

    fn denied(reason: DecisionReason, message: &str) -> Decision {
        Decision {
            reason,
            outcome: Outcome::Deny(message.into()),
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
                    question("q2", &["Which tone?"]),
                ]
            ),
            [
                answered("French."),
                denied(DecisionReason::DuplicateRequest, QUESTION_DECLINED),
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
    fn a_policy_with_a_missing_unknown_or_unusable_field_is_rejected() {
        let approve = json!({"type": "approve"});
        for (value, expected) in [
            (
                json!({"plan": approve, "max_replies": 8}),
                "missing field `answers`",
            ),
            (
                json!({"answers": [], "max_replies": 8}),
                "missing field `plan`",
            ),
            (
                json!({"answers": [], "plan": approve}),
                "missing field `max_replies`",
            ),
            (
                json!({"answers": [], "plan": approve, "max_replies": 8, "extra": 1}),
                "unknown field `extra`",
            ),
            (
                json!({"answers": [{"reply": "a", "matches": "b"}], "plan": approve, "max_replies": 8}),
                "unknown field `matches`",
            ),
            (
                json!({"answers": [], "plan": {"type": "approve", "feedback": "x"}, "max_replies": 8}),
                "unknown field `feedback`",
            ),
            (
                json!({"answers": [], "plan": {"type": "revise_once"}, "max_replies": 8}),
                "missing field `feedback`",
            ),
            (
                json!({"answers": [], "plan": {"type": "revise_once", "feedback": " "}, "max_replies": 8}),
                "blank",
            ),
            (
                json!({"answers": [{"reply": ""}], "plan": approve, "max_replies": 8}),
                "blank",
            ),
            (
                json!({"answers": [{"reply": "a", "question_matches": "("}], "plan": approve, "max_replies": 8}),
                "invalid question_matches regex",
            ),
        ] {
            let error = rejection(value);
            assert!(
                error.contains(expected),
                "expected {expected:?} in {error:?}"
            );
        }
    }
}
