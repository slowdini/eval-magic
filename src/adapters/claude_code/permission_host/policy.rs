//! What the host answers.
//!
//! [`decide`] is pure: the same policy, history and request always give the same step. The history
//! comes from the log, so a restarted host decides as the first one would have. Only a request the
//! eval leaves to its responder needs more, and [`settle`] turns the responder's reply into the
//! decision.

use std::collections::BTreeSet;
use std::path::PathBuf;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::consult::{Ask, Consulted, ResponderNote, ResponderReply};
use crate::core::{InteractionAnswer, InteractionPolicy, PlanPolicy, ResponderStopCause};

/// The tool Claude Code uses to ask the user multiple-choice questions.
pub(super) const QUESTION_TOOL: &str = "AskUserQuestion";
/// The tool Claude Code uses to present a plan and ask to leave plan mode.
pub(super) const PLAN_TOOL: &str = "ExitPlanMode";

/// What the agent reads when a question gets no answer.
const QUESTION_DECLINED: &str = "The user declined to answer this question.";
/// What the agent reads when a plan is neither approved nor sent back with feedback.
const PLAN_NOT_APPROVED: &str = "The user has not approved this plan.";
/// What the agent reads before the feedback on a plan. A denial arrives as a tool error, and an
/// agent that cannot tell the feedback is the user's presents the same plan again.
const REVISION_REQUESTED: &str = "The user has not approved this plan and asked for a revision:";
/// What the agent reads when any other tool asks for permission.
const PERMISSION_DENIED: &str = "The user denied permission for this tool call.";

/// What one host process answers from, in the file `--policy` names. The runner writes one for
/// each round.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HostPolicy {
    /// The eval's own declaration.
    pub(crate) interaction: InteractionPolicy,
    /// The permission mode the session continues in once a plan is approved.
    pub(crate) act_mode: String,
    /// The conversation round this host serves, recorded on everything it logs.
    pub(crate) round: u32,
    /// Answers what the declaration leaves open. Absent when the eval has no responder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) responder: Option<HostResponder>,
}

/// What consulting the eval's responder takes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HostResponder {
    /// The responder's dispatch command, with its path placeholders open.
    pub(crate) command: String,
    pub(crate) iteration_dir: PathBuf,
    /// Holds one capture directory per consultation.
    pub(crate) capture_dir: PathBuf,
    pub(crate) task_prompt: String,
    /// What the user said before this round.
    pub(crate) prior_replies: Vec<String>,
    /// When the task's time runs out, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) deadline_ms: Option<i64>,
    /// The `CLAUDE*` variables the runner itself had. The others came from the session that
    /// started the host, and the responder is not part of that session.
    pub(crate) claude_env: BTreeSet<String>,
}

impl HostPolicy {
    /// Reject what would leave a request without anyone to decide it.
    pub(super) fn validate(&self) -> Result<(), String> {
        self.interaction.validate()?;
        if self.interaction.plan == (PlanPolicy::AskResponder {}) && self.responder.is_none() {
            return Err("plan is `ask_responder` but no `responder` is set".into());
        }
        Ok(())
    }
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
    ResponderAnswer,
    QuestionMismatch,
    NoScriptedAnswer,
    PlanApproved,
    PlanRevisionRequested,
    PlanRefused,
    ReplyLimitReached,
    /// The responder gave no usable reply to this request or to an earlier one.
    ResponderCannotAnswer,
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
    /// How the responder came to it, when the responder was asked.
    pub(super) responder: Option<ResponderNote>,
}

impl Decision {
    fn answer(reason: DecisionReason, reply: String) -> Self {
        Self {
            reason,
            outcome: Outcome::Answer(reply),
            responder: None,
        }
    }

    fn approve() -> Self {
        Self {
            reason: DecisionReason::PlanApproved,
            outcome: Outcome::Approve,
            responder: None,
        }
    }

    fn revise(feedback: &str) -> Self {
        Self {
            reason: DecisionReason::PlanRevisionRequested,
            outcome: Outcome::Deny(format!("{REVISION_REQUESTED} {feedback}")),
            responder: None,
        }
    }

    fn deny(reason: DecisionReason, tool: Option<&str>) -> Self {
        let message = match tool {
            Some(QUESTION_TOOL) => QUESTION_DECLINED,
            Some(PLAN_TOOL) => PLAN_NOT_APPROVED,
            _ => PERMISSION_DENIED,
        };
        Self {
            reason,
            outcome: Outcome::Deny(message.to_string()),
            responder: None,
        }
    }
}

/// What the user said in a decision that `reason` and `message` describe: the reply to a question
/// or the feedback on a plan. The other decisions carry the host's own words or none.
pub(super) fn users_words(reason: DecisionReason, message: Option<&str>) -> Option<&str> {
    match reason {
        DecisionReason::ScriptedAnswer | DecisionReason::ResponderAnswer => message,
        DecisionReason::PlanRevisionRequested => message?
            .strip_prefix(REVISION_REQUESTED)
            .map(str::trim_start),
        _ => None,
    }
}

/// What earlier decisions used up.
#[derive(Debug, Default)]
pub(crate) struct History {
    scripted_answers: usize,
    revisions: u32,
    decided: BTreeSet<String>,
    /// What the user said, with the round it was said in.
    pub(super) replies: Vec<(u32, String)>,
    /// How often the responder was asked.
    pub(super) consultations: u32,
    responder_failed: bool,
    /// The responder wanted a plan revised when no replies were left. Asking it about the next
    /// plan could not help, and an agent that keeps presenting one would keep costing money.
    unrevisable: bool,
}

impl History {
    pub(super) fn record(
        &mut self,
        round: u32,
        tool_use_id: Option<&str>,
        reason: DecisionReason,
        message: Option<&str>,
        consulted: bool,
    ) {
        match reason {
            DecisionReason::ScriptedAnswer => self.scripted_answers += 1,
            DecisionReason::PlanRevisionRequested => self.revisions += 1,
            DecisionReason::ResponderCannotAnswer => self.responder_failed = true,
            DecisionReason::ReplyLimitReached => self.unrevisable |= consulted,
            _ => {}
        }
        if let Some(words) = users_words(reason, message) {
            self.replies.push((round, words.to_string()));
        }
        if consulted {
            self.consultations += 1;
        }
        if let Some(id) = tool_use_id {
            self.decided.insert(id.to_string());
        }
    }
}

/// What to do with a request: answer it as decided, or ask the responder first.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Step {
    Decided(Decision),
    Consult(Ask),
}

/// Decide one request, or name what the responder has to decide. Anything the policy does not
/// grant is denied.
pub(super) fn decide(policy: &HostPolicy, history: &History, request: &PermissionRequest) -> Step {
    use DecisionReason::*;

    let interaction = &policy.interaction;
    let tool = request.tool.as_deref();
    let deny = |reason| Step::Decided(Decision::deny(reason, tool));
    let (Some(id), Some(tool)) = (request.tool_use_id.as_deref(), tool) else {
        return deny(MalformedRequest);
    };
    if history.decided.contains(id) {
        return deny(DuplicateRequest);
    }
    match tool {
        QUESTION_TOOL => {
            let Some(questions) = question_text(&request.input) else {
                return deny(MalformedRequest);
            };
            if history.responder_failed {
                return deny(ResponderCannotAnswer);
            }
            let next = interaction.answers.get(history.scripted_answers);
            let scripted = next.filter(|answer| fits(answer, &questions));
            if scripted.is_none() && policy.responder.is_none() {
                return deny(match next {
                    Some(_) => QuestionMismatch,
                    None => NoScriptedAnswer,
                });
            }
            if limit_reached(policy, history) {
                return deny(ReplyLimitReached);
            }
            match scripted {
                Some(answer) => {
                    Step::Decided(Decision::answer(ScriptedAnswer, answer.reply.clone()))
                }
                None => Step::Consult(Ask::question(&request.input)),
            }
        }
        PLAN_TOOL => {
            let Some(plan) = plan_text(&request.input) else {
                return deny(MalformedRequest);
            };
            if history.responder_failed {
                return deny(ResponderCannotAnswer);
            }
            match &interaction.plan {
                PlanPolicy::Refuse {} => deny(PlanRefused),
                PlanPolicy::ReviseOnce { feedback } if history.revisions == 0 => {
                    if limit_reached(policy, history) {
                        deny(ReplyLimitReached)
                    } else {
                        Step::Decided(Decision::revise(feedback))
                    }
                }
                PlanPolicy::Approve {} | PlanPolicy::ReviseOnce { .. } => {
                    Step::Decided(Decision::approve())
                }
                PlanPolicy::AskResponder {} if history.unrevisable => deny(ReplyLimitReached),
                PlanPolicy::AskResponder {} => Step::Consult(Ask::Plan(plan.to_string())),
            }
        }
        _ => deny(UnsupportedTool),
    }
}

/// Turn what the responder said about `ask` into the decision. `capture` names where the
/// consultation was kept.
pub(super) fn settle(
    policy: &HostPolicy,
    history: &History,
    ask: &Ask,
    consulted: Consulted,
    capture: String,
) -> Decision {
    let Consulted { reply, rationale } = consulted;
    let tool = match ask {
        Ask::Question(_) => QUESTION_TOOL,
        Ask::Plan(_) => PLAN_TOOL,
    };
    let (decision, cause) = match (ask, reply) {
        (Ask::Question(_), Ok(ResponderReply::Say(reply))) => (
            Decision::answer(DecisionReason::ResponderAnswer, reply),
            None,
        ),
        (Ask::Plan(_), Ok(ResponderReply::Approve)) => (Decision::approve(), None),
        (Ask::Plan(_), Ok(ResponderReply::Say(_))) if limit_reached(policy, history) => (
            Decision::deny(DecisionReason::ReplyLimitReached, Some(tool)),
            None,
        ),
        (Ask::Plan(_), Ok(ResponderReply::Say(feedback))) => (Decision::revise(&feedback), None),
        // Approval answers no question.
        (Ask::Question(_), Ok(ResponderReply::Approve)) => (
            Decision::deny(DecisionReason::ResponderCannotAnswer, Some(tool)),
            Some(ResponderStopCause::MalformedVerdict),
        ),
        (_, Err(cause)) => (
            Decision::deny(DecisionReason::ResponderCannotAnswer, Some(tool)),
            Some(cause),
        ),
    };
    Decision {
        responder: Some(ResponderNote {
            capture,
            cause,
            rationale,
        }),
        ..decision
    }
}

fn limit_reached(policy: &HostPolicy, history: &History) -> bool {
    history.replies.len() >= policy.interaction.max_replies() as usize
}

/// Whether `answer` may be given to `questions`. [`HostPolicy::validate`] has checked the regex.
fn fits(answer: &InteractionAnswer, questions: &str) -> bool {
    answer
        .question_matches
        .as_ref()
        .is_none_or(|pattern| Regex::new(pattern).is_ok_and(|pattern| pattern.is_match(questions)))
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

fn plan_text(input: &Value) -> Option<&str> {
    input
        .get("plan")
        .and_then(Value::as_str)
        .filter(|plan| !plan.trim().is_empty())
}

#[cfg(test)]
mod tests;
