//! What the host asks the eval's responder, and what comes back.
//!
//! The host does not dispatch the responder itself: `serve` is given a function that does, because
//! that belongs to the runner.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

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

impl Ask {
    /// The questions of an `AskUserQuestion` input, each with the options it offers.
    pub(super) fn question(input: &Value) -> Self {
        let text = |value: &Value, key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let list = |value: &Value, key: &str| {
            value
                .get(key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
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
                    match text(option, "description").as_str() {
                        "" => format!("   - {label}"),
                        description => format!("   - {label}: {description}"),
                    }
                }));
                lines.join("\n")
            })
            .collect();
        Self::Question(questions.join("\n"))
    }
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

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
            Ask::question(&input),
            Ask::Question(
                "1. Which language?\n   - English (Recommended): Print Hello.\n   - French\n\
                 2. Which files? (more than one option may be picked)\n   - a.py"
                    .into()
            )
        );
    }
}
