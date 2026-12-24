//! Translate Claude Code permission requests and decisions to and from the shared policy.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adapters::interaction::{
    self, Decision, DecisionReason, History, Outcome, Request, ResponderConfig, Step,
};
use crate::core::{InteractionPolicy, PlanPolicy};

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
    #[serde(flatten)]
    pub(crate) config: ResponderConfig,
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

    /// What the host tells Claude Code and records as the decision message.
    pub(super) fn message(&self, outcome: &Outcome) -> Option<String> {
        match outcome {
            Outcome::Answer(_) | Outcome::Approve => outcome.words().map(str::to_owned),
            Outcome::Revise(feedback) => Some(format!("{REVISION_REQUESTED} {feedback}")),
            Outcome::Decline => Some(
                match self.tool.as_deref() {
                    Some(QUESTION_TOOL) => QUESTION_DECLINED,
                    Some(PLAN_TOOL) => PLAN_NOT_APPROVED,
                    _ => PERMISSION_DENIED,
                }
                .to_owned(),
            ),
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

/// Only the two interactive tools may reach the policy. Keep the original rejection reason
/// when a repeated ID comes with an invalid input or a different tool.
pub(super) fn decide(policy: &HostPolicy, history: &History, request: &PermissionRequest) -> Step {
    use DecisionReason::*;

    let deny = |reason| Step::Decided(Decision::decline(reason));
    let (Some(id), Some(tool)) = (request.tool_use_id.as_deref(), request.tool.as_deref()) else {
        return deny(MalformedRequest);
    };
    let invalid = |reason| {
        deny(if history.has_decided(id) {
            DuplicateRequest
        } else {
            reason
        })
    };
    let normalized = match tool {
        QUESTION_TOOL => {
            let Some(text) = question_text(&request.input) else {
                return invalid(MalformedRequest);
            };
            Request::Question {
                text,
                prompt: question_prompt(&request.input),
            }
        }
        PLAN_TOOL => {
            let Some(plan) = plan_text(&request.input) else {
                return invalid(MalformedRequest);
            };
            Request::Plan(plan.to_owned())
        }
        _ => return invalid(UnsupportedTool),
    };
    interaction::decide(
        &policy.interaction,
        policy.responder.is_some(),
        history,
        id,
        normalized,
    )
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

/// The questions of an `AskUserQuestion` input, each with the options it offers.
fn question_prompt(input: &Value) -> String {
    fn text<'a>(value: &'a Value, key: &str) -> &'a str {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
    }
    fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
        value
            .get(key)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    let questions: Vec<String> = list(input, "questions")
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let mut lines = vec![format!("{}. {}", index + 1, text(question, "question"))];
            if question.get("multiSelect") == Some(&Value::Bool(true)) {
                lines[0].push_str(" (more than one option may be picked)");
            }
            lines.extend(list(question, "options").iter().map(|option| {
                let label = text(option, "label");
                match text(option, "description") {
                    "" => format!("   - {label}"),
                    description => format!("   - {label}: {description}"),
                }
            }));
            lines.join("\n")
        })
        .collect();
    questions.join("\n")
}

#[cfg(test)]
mod tests;
