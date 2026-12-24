//! One question or plan review sent to the eval's responder.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::core::ResponderStopCause;

/// How long one consultation may run, inside a session or between rounds. It is capped apart from
/// the task's own budget so that a hung responder stops the run as a responder failure instead of
/// using up the agent's time and being recorded as an agent timeout.
pub(crate) const CONSULT_TIMEOUT: Duration = Duration::from_secs(300);

/// What the agent asked, as the responder reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    Question(String),
    Plan(String),
}

/// What consulting the eval's responder takes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResponderConfig {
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
}

/// One consultation the host wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Consult {
    pub(crate) ask: Ask,
    /// Names the capture directory of this consultation.
    pub(crate) capture: String,
    /// What the user said earlier in this round.
    pub(crate) said_this_round: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResponderReply {
    /// Answers a question, or sends a plan back.
    Say(String),
    /// Approves the plan.
    Approve,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Consulted {
    pub(crate) reply: Result<ResponderReply, ResponderStopCause>,
    pub(crate) rationale: Option<String>,
}

/// How the responder came to a logged decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResponderNote {
    /// The consultation's directory beneath the task's `responder/`.
    pub(crate) capture: String,
    /// Why there was no usable reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cause: Option<ResponderStopCause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) rationale: Option<String>,
}
