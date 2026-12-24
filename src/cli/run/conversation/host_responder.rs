//! Consulting the responder during an interactive round.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::responder::{Consultation, Moment, ResponderRuntime, Verdict};
use crate::adapters::interaction::{Ask, Consult, Consulted, ResponderConfig, ResponderReply};
use crate::core::ResponderStopCause;
use crate::sandbox::now_ms;

/// Prepare the same responder used between rounds for an in-session consultation.
pub(super) fn responder_config(
    runtime: &ResponderRuntime<'_>,
    task_prompt: &str,
) -> anyhow::Result<ResponderConfig> {
    Ok(ResponderConfig {
        command: runtime.command.to_string(),
        iteration_dir: std::path::absolute(runtime.iteration_dir)?,
        capture_dir: std::path::absolute(runtime.capture_dir)?,
        task_prompt: task_prompt.to_string(),
        prior_replies: Vec::new(),
        deadline_ms: runtime.deadline.map(|deadline| {
            let left = deadline.saturating_duration_since(Instant::now());
            now_ms().saturating_add(i64::try_from(left.as_millis()).unwrap_or(i64::MAX))
        }),
    })
}

/// Consult the responder under the same limits as between rounds. Pass runner environment
/// overrides separately so the policy file never needs their values.
pub(crate) fn consult_in_session(
    responder: &ResponderConfig,
    consult: &Consult,
    agent_env: &BTreeMap<String, String>,
) -> Consulted {
    let runtime = ResponderRuntime {
        command: &responder.command,
        agent_env,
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
