//! An eval's opt-in to questions and plan approvals in the middle of a session.

use regex::Regex;
use serde::{Deserialize, Serialize};

/// How many replies an `interaction` that names no bound may give.
const DEFAULT_MAX_REPLIES: u32 = 8;

/// Who answers when the agent asks a question or presents a plan mid-session. Declaring it is the
/// opt-in; every field has a default.
///
/// The permission host reads this back from its policy file, so unknown fields are an error: one
/// that was ignored would change what the agent is granted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionPolicy {
    /// Answers in the order they are given out, one per question request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<InteractionAnswer>,
    #[serde(default)]
    pub plan: PlanPolicy,
    /// How many answers and revision requests the agent may receive over the whole task.
    /// Approving or refusing a plan is not a reply, just as a responder's `max_turns` leaves out
    /// the approval. Read through [`Self::max_replies`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_replies: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionAnswer {
    pub reply: String,
    /// Give this answer only to a request whose question text matches this regex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_matches: Option<String>,
}

/// How presented plans are treated. The variants without data are written with braces because
/// serde ignores unknown fields on an internally tagged unit variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanPolicy {
    Approve {},
    /// Send the first plan back with this feedback, then approve the next one.
    ReviseOnce {
        feedback: String,
    },
    Refuse {},
    /// Have the eval's responder approve each plan or send it back.
    AskResponder {},
}

impl Default for PlanPolicy {
    fn default() -> Self {
        Self::Approve {}
    }
}

impl InteractionPolicy {
    /// The reply bound this policy runs under.
    pub fn max_replies(&self) -> u32 {
        self.max_replies.unwrap_or(DEFAULT_MAX_REPLIES)
    }

    /// Reject what the types cannot: text the agent would receive blank, and an invalid regex.
    pub fn validate(&self) -> Result<(), String> {
        for (index, answer) in self.answers.iter().enumerate() {
            if answer.reply.trim().is_empty() {
                return Err(format!("answers[{index}]: reply is blank"));
            }
            if let Some(pattern) = &answer.question_matches
                && let Err(error) = Regex::new(pattern)
            {
                return Err(format!(
                    "answers[{index}]: invalid question_matches regex {pattern:?}: {error}"
                ));
            }
        }
        if let PlanPolicy::ReviseOnce { feedback } = &self.plan
            && feedback.trim().is_empty()
        {
            return Err("plan: feedback is blank".into());
        }
        Ok(())
    }
}
