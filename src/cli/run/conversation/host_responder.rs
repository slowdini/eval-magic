//! Consulting the responder from inside a session, on behalf of the permission host.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::interaction::outside_the_session;
use super::responder::{Consultation, Moment, ResponderRuntime, Verdict};
use crate::adapters::claude_code::permission_host::{
    Ask, Consult, Consulted, HostResponder, ResponderReply,
};
use crate::core::ResponderStopCause;
use crate::sandbox::now_ms;

/// Put `consult` to the responder and wait for its reply. The agent waits too, so this runs under
/// the same limits as a consultation between rounds.
pub(crate) fn consult_in_session(responder: &HostResponder, consult: &Consult) -> Consulted {
    // The host inherits the agent's environment, which the runner had already added its own
    // variables to.
    let agent_env = BTreeMap::new();
    let command = outside_the_session(
        &responder.command,
        std::env::vars_os().filter_map(|(name, _)| name.into_string().ok()),
        &responder.claude_env,
    );
    let runtime = ResponderRuntime {
        command: &command,
        agent_env: &agent_env,
        iteration_dir: &responder.iteration_dir,
        capture_dir: &responder.capture_dir,
        deadline: responder.deadline_ms.map(|deadline| {
            let left = u64::try_from(deadline.saturating_sub(now_ms())).unwrap_or(0);
            Instant::now() + Duration::from_millis(left)
        }),
        time: Cell::default(),
    };
    let said: Vec<String> = responder
        .prior_replies
        .iter()
        .chain(&consult.said_this_round)
        .cloned()
        .collect();
    let (moment, message) = match &consult.ask {
        Ask::Question(questions) => (Moment::Question, questions),
        Ask::Plan(plan) => (Moment::PresentedPlan, plan),
    };
    // The same answer to two questions is ordinary. The same feedback on two plans means that the
    // exchange is circling.
    let previous = match moment {
        Moment::PresentedPlan => said.last().map(String::as_str),
        _ => None,
    };
    let verdict = runtime.consult(
        &consult.capture,
        &Consultation {
            task_prompt: &responder.task_prompt,
            prior_replies: &said,
            message,
            moment,
        },
        previous,
    );
    let (reply, rationale) = match verdict {
        Ok(Verdict::Answer { reply, rationale }) => (Ok(ResponderReply::Say(reply)), rationale),
        Ok(Verdict::Done { rationale }) => (Ok(ResponderReply::Approve), rationale),
        Ok(Verdict::CannotAnswer { rationale }) => (Err(ResponderStopCause::Declined), rationale),
        Err(cause) => (Err(cause), None),
    };
    Consulted { reply, rationale }
}
