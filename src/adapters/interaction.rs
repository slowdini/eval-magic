//! Task-wide decisions for interactive evals.
//!
//! Adapters translate native requests and replies. Replaying the recorded decisions into
//! [`History`] keeps the same answer order and limits across rounds and process restarts.

use std::collections::BTreeSet;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::core::{InteractionAnswer, InteractionPolicy, PlanPolicy, ResponderStopCause};

mod consult;
pub(crate) use consult::{
    Ask, CONSULT_TIMEOUT, Consult, Consulted, ResponderConfig, ResponderNote, ResponderReply,
};

/// The adapter supplies the question text for regex matching and the full prompt with options
/// for the responder. A plan goes to the responder as presented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Request {
    Question { text: String, prompt: String },
    Plan(String),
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

/// The policy's decision before the adapter encodes it for the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    Answer(String),
    Approve,
    Revise(String),
    Decline,
}

impl Outcome {
    pub(crate) fn words(&self) -> Option<&str> {
        match self {
            Self::Answer(reply) | Self::Revise(reply) => Some(reply),
            Self::Approve | Self::Decline => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decision {
    pub(crate) reason: DecisionReason,
    pub(crate) outcome: Outcome,
    /// How the responder came to it, when the responder was asked.
    pub(crate) responder: Option<ResponderNote>,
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
            outcome: Outcome::Revise(feedback.to_owned()),
            responder: None,
        }
    }

    pub(crate) fn decline(reason: DecisionReason) -> Self {
        Self {
            reason,
            outcome: Outcome::Decline,
            responder: None,
        }
    }
}

/// What earlier decisions used up.
#[derive(Debug, Default)]
pub(crate) struct History {
    scripted_answers: usize,
    revisions: u32,
    decided: BTreeSet<String>,
    /// What the user said, with the round it was said in.
    replies: Vec<(u32, String)>,
    /// How often the responder was asked.
    consultations: u32,
    responder_failed: bool,
    /// The responder wanted a plan revised when no replies were left. Asking it about the next
    /// plan could not help, and an agent that keeps presenting one would keep costing money.
    unrevisable: bool,
}

impl History {
    /// Apply a decision once, on commit or replay. Supply only the user's own words, without
    /// any text the adapter added to deliver them.
    pub(crate) fn record(
        &mut self,
        round: u32,
        request_id: Option<&str>,
        reason: DecisionReason,
        words: Option<&str>,
        consulted: bool,
    ) {
        match reason {
            DecisionReason::ScriptedAnswer => self.scripted_answers += 1,
            DecisionReason::PlanRevisionRequested => self.revisions += 1,
            DecisionReason::ResponderCannotAnswer => self.responder_failed = true,
            DecisionReason::ReplyLimitReached => self.unrevisable |= consulted,
            _ => {}
        }
        if let Some(words) = words {
            self.replies.push((round, words.to_string()));
        }
        if consulted {
            self.consultations += 1;
        }
        if let Some(id) = request_id {
            self.decided.insert(id.to_string());
        }
    }

    pub(crate) fn has_decided(&self, id: &str) -> bool {
        self.decided.contains(id)
    }

    /// Each responder capture has a task-wide sequence number. The runner supplies prior rounds
    /// separately, so include only the replies from this round.
    pub(crate) fn consult(&self, round: u32, ask: Ask) -> Consult {
        Consult {
            ask,
            capture: format!("turn-{round}-request-{}", self.consultations + 1),
            said_this_round: self
                .replies
                .iter()
                .filter(|(said_in, _)| *said_in == round)
                .map(|(_, reply)| reply.clone())
                .collect(),
        }
    }
}

/// A final decision or a request to consult the responder.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Step {
    Decided(Decision),
    Consult(Ask),
}

/// Decide one validated request or name what the responder has to decide.
pub(crate) fn decide(
    policy: &InteractionPolicy,
    has_responder: bool,
    history: &History,
    id: &str,
    request: Request,
) -> Step {
    use DecisionReason::*;

    let deny = |reason| Step::Decided(Decision::decline(reason));
    if history.has_decided(id) {
        return deny(DuplicateRequest);
    }
    if history.responder_failed {
        return deny(ResponderCannotAnswer);
    }
    match request {
        Request::Question { text, prompt } => {
            let next = policy.answers.get(history.scripted_answers);
            let scripted = next.filter(|answer| fits(answer, &text));
            if scripted.is_none() && !has_responder {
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
                None => Step::Consult(Ask::Question(prompt)),
            }
        }
        Request::Plan(plan) => match &policy.plan {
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
            PlanPolicy::AskResponder {} if !has_responder => deny(ResponderCannotAnswer),
            PlanPolicy::AskResponder {} if history.unrevisable => deny(ReplyLimitReached),
            PlanPolicy::AskResponder {} => Step::Consult(Ask::Plan(plan)),
        },
    }
}

/// Turn what the responder said about `ask` into the decision. `capture` names where the
/// consultation was kept.
pub(crate) fn settle(
    policy: &InteractionPolicy,
    history: &History,
    ask: &Ask,
    consulted: Consulted,
    capture: String,
) -> Decision {
    let Consulted { reply, rationale } = consulted;
    let (decision, cause) = match (ask, reply) {
        (Ask::Question(_), Ok(ResponderReply::Say(reply))) => (
            Decision::answer(DecisionReason::ResponderAnswer, reply),
            None,
        ),
        (Ask::Plan(_), Ok(ResponderReply::Approve)) => (Decision::approve(), None),
        (Ask::Plan(_), Ok(ResponderReply::Say(_))) if limit_reached(policy, history) => {
            (Decision::decline(DecisionReason::ReplyLimitReached), None)
        }
        (Ask::Plan(_), Ok(ResponderReply::Say(feedback))) => (Decision::revise(&feedback), None),
        // Approval answers no question.
        (Ask::Question(_), Ok(ResponderReply::Approve)) => (
            Decision::decline(DecisionReason::ResponderCannotAnswer),
            Some(ResponderStopCause::MalformedVerdict),
        ),
        (_, Err(cause)) => (
            Decision::decline(DecisionReason::ResponderCannotAnswer),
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

fn limit_reached(policy: &InteractionPolicy, history: &History) -> bool {
    history.replies.len() >= policy.max_replies() as usize
}

/// Match the question text using the regex checked by [`InteractionPolicy::validate`].
fn fits(answer: &InteractionAnswer, questions: &str) -> bool {
    answer
        .question_matches
        .as_ref()
        .is_none_or(|pattern| Regex::new(pattern).is_ok_and(|pattern| pattern.is_match(questions)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use DecisionReason::*;

    fn question(text: &str) -> Request {
        Request::Question {
            text: text.into(),
            prompt: format!("{text}\n- French\n- English"),
        }
    }

    fn decided(step: Step) -> Decision {
        let Step::Decided(decision) = step else {
            panic!("unexpected consultation");
        };
        decision
    }

    #[test]
    fn only_the_question_text_matches_and_a_miss_keeps_the_next_answer() {
        let policy = InteractionPolicy {
            answers: vec![InteractionAnswer {
                reply: "Yes".into(),
                question_matches: Some("French".into()),
            }],
            ..Default::default()
        };
        let mut history = History::default();
        let miss = question("Which language?");
        assert_eq!(
            decide(&policy, true, &history, "first", miss.clone()),
            Step::Consult(Ask::Question("Which language?\n- French\n- English".into()))
        );
        let reason = decided(decide(&policy, false, &history, "first", miss)).reason;
        assert_eq!(reason, QuestionMismatch);
        history.record(1, Some("first"), reason, None, false);
        let reply = |id| {
            decided(decide(
                &policy,
                false,
                &history,
                id,
                question("Use French?"),
            ))
        };
        assert_eq!(reply("first").reason, DuplicateRequest);
        assert_eq!(reply("next").outcome, Outcome::Answer("Yes".into()));
    }

    #[test]
    fn replay_counts_revisions_across_rounds_and_limits_only_replies() {
        let mut policy = InteractionPolicy {
            plan: PlanPolicy::ReviseOnce {
                feedback: "Test first.".into(),
            },
            max_replies: Some(1),
            ..Default::default()
        };
        let plan = || Request::Plan("Write code.".into());
        let mut history = History::default();
        let first = decided(decide(&policy, false, &history, "first", plan()));
        assert_eq!(first.outcome, Outcome::Revise("Test first.".into()));
        history.record(1, Some("first"), first.reason, first.outcome.words(), false);
        assert_eq!(
            decided(decide(&policy, true, &history, "q", question("Why?"))).reason,
            ReplyLimitReached
        );
        assert_eq!(
            decided(decide(&policy, false, &history, "next", plan())).outcome,
            Outcome::Approve
        );
        policy.plan = PlanPolicy::Refuse {};
        assert_eq!(
            decided(decide(&policy, false, &history, "next", plan())).reason,
            PlanRefused
        );
    }

    #[test]
    fn a_responder_plan_needs_a_responder_and_can_only_be_approved_at_the_limit() {
        let policy = InteractionPolicy {
            plan: PlanPolicy::AskResponder {},
            max_replies: Some(0),
            ..Default::default()
        };
        let mut history = History::default();
        let plan = || Request::Plan("Write code.".into());
        assert_eq!(
            decided(decide(&policy, false, &history, "p", plan())).reason,
            ResponderCannotAnswer
        );
        let Step::Consult(ask) = decide(&policy, true, &history, "p", plan()) else {
            panic!("the responder can still approve");
        };
        let verdict = |answer| {
            let reply = Consulted {
                reply: Ok(answer),
                rationale: None,
            };
            settle(&policy, &history, &ask, reply, "capture".into())
        };
        assert_eq!(verdict(ResponderReply::Approve).outcome, Outcome::Approve);
        let refused = verdict(ResponderReply::Say("Add tests.".into()));
        assert_eq!(refused.reason, ReplyLimitReached);
        history.record(1, Some("p"), refused.reason, refused.outcome.words(), true);
        assert_eq!(
            decided(decide(&policy, true, &history, "later", plan())).reason,
            ReplyLimitReached
        );
    }

    #[test]
    fn consultations_include_only_this_round_and_an_unusable_reply_stops_further_calls() {
        let policy = InteractionPolicy::default();
        let mut history = History::default();
        history.record(1, Some("old"), ResponderAnswer, Some("Old."), true);
        history.record(
            2,
            Some("plan"),
            PlanRevisionRequested,
            Some("Revise."),
            false,
        );
        let Step::Consult(ask) = decide(&policy, true, &history, "q", question("Which?")) else {
            panic!("expected consultation");
        };
        let consult = history.consult(2, ask);
        assert_eq!(consult.capture, "turn-2-request-2");
        assert_eq!(consult.said_this_round, ["Revise."]);
        let reply = Consulted {
            reply: Ok(ResponderReply::Approve),
            rationale: Some("Looks good.".into()),
        };
        let failed = settle(&policy, &history, &consult.ask, reply, consult.capture);
        assert_eq!(failed.reason, ResponderCannotAnswer);
        assert_eq!(failed.outcome, Outcome::Decline);
        assert_eq!(
            failed.responder.unwrap(),
            ResponderNote {
                cause: Some(ResponderStopCause::MalformedVerdict),
                capture: "turn-2-request-2".into(),
                rationale: Some("Looks good.".into()),
            }
        );
        history.record(2, Some("q"), failed.reason, None, true);
        assert_eq!(
            decided(decide(&policy, true, &history, "later", question("Why?"))).reason,
            ResponderCannotAnswer
        );
    }
}
