//! The runner's side of an interactive round: configure its permission host beforehand, and check
//! afterwards that everything the agent asked was answered.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, anyhow};

use super::responder::ResponderRuntime;
use super::{RoundExecution, RoundOutcome};
use crate::adapters::capabilities::InteractionHost;
use crate::adapters::claude_code::permission_host::{
    DecisionReason, Exchange, HostFiles, HostPolicy, HostResponder, audit_round,
};
use crate::adapters::cli_command::shell_quote_arg;
use crate::adapters::descriptor::interaction::CONFIG_PLACEHOLDER;
use crate::adapters::descriptor_adapter::DescriptorAdapter;
use crate::core::{InteractionPolicy, ResponderEnding, ResponderOutcome};
use crate::sandbox::now_ms;

/// Variables with this prefix belong to a Claude Code session or configure one.
const CLAUDE_ENV: &str = "CLAUDE";

/// What every interactive round of one task shares.
pub(super) struct Interaction<'a> {
    files: HostFiles,
    program: PathBuf,
    policy: &'a InteractionPolicy,
    act_mode: String,
    /// Complete but for the replies given before each round.
    responder: Option<HostResponder>,
}

impl<'a> Interaction<'a> {
    pub(super) fn start(
        adapter: &DescriptorAdapter,
        policy: &'a InteractionPolicy,
        cell: &Path,
        responder: Option<HostResponder>,
    ) -> anyhow::Result<Self> {
        let support = adapter
            .descriptor()
            .interaction_support()
            .map_err(|reason| anyhow!("the harness cannot run an interactive eval: {reason}"))?;
        let InteractionHost::ClaudePermissionTool = support.host;
        // Claude Code starts the host in the agent's directory, so every path has to be absolute.
        let cell = std::path::absolute(cell)?;
        Ok(Self {
            files: HostFiles::start(&cell).context("could not prepare the permission host")?,
            program: std::env::current_exe()?,
            policy,
            act_mode: support.act_mode.to_string(),
            responder,
        })
    }

    /// Write the host's files for `round` and name them in its command `template`. `said` is
    /// everything the user has said so far.
    pub(super) fn prepare(
        &self,
        round: u32,
        said: &[String],
        template: &str,
    ) -> anyhow::Result<String> {
        let policy = HostPolicy {
            interaction: self.policy.clone(),
            act_mode: self.act_mode.clone(),
            round,
            responder: self.responder.clone().map(|responder| HostResponder {
                prior_replies: said.to_vec(),
                ..responder
            }),
        };
        let config = self
            .files
            .write_round(&policy, &self.program)
            .with_context(|| format!("turn {round}: could not configure the permission host"))?;
        Ok(template.replace(
            CONFIG_PLACEHOLDER,
            &shell_quote_arg(&config.to_string_lossy()),
        ))
    }

    /// What was decided in `round`, or why the round cannot be trusted.
    pub(super) fn finish(&self, round: u32, transcript: &Path) -> anyhow::Result<RoundRequests> {
        audit_round(transcript, &self.files.log(), round)
            .map(|exchanges| RoundRequests::from_exchanges(&exchanges))
            .map_err(|problem| anyhow!("turn {round}: {problem}"))
    }
}

/// What the runner needs to know about the requests of one round.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct RoundRequests {
    /// What the user said inside the session, in order.
    pub(super) replies: Vec<String>,
    /// Set when the responder gave no usable reply, which ends the run.
    pub(super) stopped: Option<ResponderOutcome>,
    /// How the last plan the agent presented was received.
    pub(super) plan: Option<PlanReview>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PlanReview {
    Approved(String),
    SentBack,
    NotApproved,
}

impl RoundRequests {
    fn from_exchanges(exchanges: &[Exchange]) -> Self {
        let mut requests = Self::default();
        for exchange in exchanges {
            let Some(decision) = &exchange.decision else {
                continue;
            };
            requests
                .replies
                .extend(decision.users_words().map(str::to_string));
            if decision.reason == DecisionReason::ResponderCannotAnswer
                && requests.stopped.is_none()
            {
                requests.stopped = Some(ResponderOutcome {
                    ending: ResponderEnding::CannotAnswer,
                    cause: decision.responder.as_ref().and_then(|note| note.cause),
                    rationale: decision
                        .responder
                        .as_ref()
                        .and_then(|note| note.rationale.clone()),
                });
            }
            let Some(plan) = exchange.plan() else {
                continue;
            };
            match decision.reason {
                DecisionReason::PlanApproved => {
                    requests.plan = Some(PlanReview::Approved(plan.to_string()));
                }
                DecisionReason::PlanRevisionRequested => {
                    requests.plan = Some(PlanReview::SentBack);
                }
                DecisionReason::PlanRefused | DecisionReason::ReplyLimitReached => {
                    requests.plan = Some(PlanReview::NotApproved);
                }
                // The other reasons say something about the request, not about the plan.
                _ => {}
            }
        }
        requests
    }
}

/// What the host of an eval with a responder needs to consult it, from the consultation the runner
/// holds between rounds.
pub(super) fn host_responder(
    runtime: &ResponderRuntime<'_>,
    task_prompt: &str,
) -> anyhow::Result<HostResponder> {
    Ok(HostResponder {
        command: runtime.command.to_string(),
        iteration_dir: std::path::absolute(runtime.iteration_dir)?,
        capture_dir: std::path::absolute(runtime.capture_dir)?,
        task_prompt: task_prompt.to_string(),
        prior_replies: Vec::new(),
        deadline_ms: runtime.deadline.map(|deadline| {
            let left = deadline.saturating_duration_since(Instant::now());
            now_ms().saturating_add(i64::try_from(left.as_millis()).unwrap_or(i64::MAX))
        }),
        claude_env: claude_env(
            std::env::vars_os().filter_map(|(name, _)| name.into_string().ok()),
            runtime.agent_env,
        ),
    })
}

/// The `CLAUDE*` variables a dispatch from the runner carries: its own and the ones it sets.
fn claude_env(
    inherited: impl Iterator<Item = String>,
    agent_env: &BTreeMap<String, String>,
) -> BTreeSet<String> {
    inherited
        .chain(agent_env.keys().cloned())
        .filter(|name| name.starts_with(CLAUDE_ENV))
        .collect()
}

/// Run `command` without the variables of the session around the host. The responder is a separate
/// user, and a consultation should not depend on whether it happens inside a session or between
/// rounds.
pub(super) fn outside_the_session(
    command: &str,
    inherited: impl Iterator<Item = String>,
    claude_env: &BTreeSet<String>,
) -> String {
    let added: Vec<String> = inherited
        .filter(|name| {
            name.starts_with(CLAUDE_ENV)
                && !claude_env.contains(name)
                && crate::core::runtime::is_portable_env_name(name)
        })
        .collect();
    if added.is_empty() {
        command.to_string()
    } else {
        format!("unset {}; {command}", added.join(" "))
    }
}

/// Check that everything the agent asked in a finished interactive round was
/// answered, and return what was decided. A round that failed keeps its own
/// error, with the host's part in it added: Claude Code exits nonzero when it
/// needs a host that never started, and says nothing about that.
pub(super) fn settle_round(
    execution: anyhow::Result<RoundExecution>,
    interaction: Option<&Interaction<'_>>,
    round: u32,
    transcript: &Path,
) -> anyhow::Result<(RoundExecution, RoundRequests)> {
    let Some(interaction) = interaction else {
        return Ok((execution?, RoundRequests::default()));
    };
    let execution = match execution {
        Ok(execution) => execution,
        Err(error) => {
            return Err(match interaction.finish(round, transcript) {
                Ok(_) => error,
                Err(problem) => error.context(problem.to_string()),
            });
        }
    };
    // A request that was open when the time ran out is part of the timeout.
    if execution.outcome == RoundOutcome::TimedOut {
        return Ok((execution, RoundRequests::default()));
    }
    Ok((execution, interaction.finish(round, transcript)?))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::adapters::claude_code::permission_host::LoggedDecision;

    fn plan(text: &str, reason: DecisionReason) -> Exchange {
        Exchange {
            round: 1,
            tool_use_id: Some(text.into()),
            tool: Some("ExitPlanMode".into()),
            input: Some(json!({"plan": text})),
            decision: Some(LoggedDecision {
                reason,
                message: None,
                responder: None,
            }),
        }
    }

    /// An agent can present more than one plan in a round. What became of the last one is where
    /// the session stands.
    #[test]
    fn the_last_reviewed_plan_decides_where_the_round_stands() {
        use DecisionReason::*;
        let review = |exchanges: &[Exchange]| RoundRequests::from_exchanges(exchanges).plan;
        let approved = |text: &str| Some(PlanReview::Approved(text.into()));

        assert_eq!(review(&[]), None);
        assert_eq!(
            review(&[
                plan("first", PlanRevisionRequested),
                plan("second", PlanApproved),
            ]),
            approved("second")
        );
        assert_eq!(
            review(&[plan("first", PlanApproved), plan("second", PlanRefused)]),
            Some(PlanReview::NotApproved)
        );
        assert_eq!(
            review(&[plan("first", PlanRevisionRequested)]),
            Some(PlanReview::SentBack)
        );
        assert_eq!(
            review(&[plan("first", ReplyLimitReached)]),
            Some(PlanReview::NotApproved)
        );
        assert_eq!(
            review(&[
                plan("first", PlanApproved),
                plan("first", DuplicateRequest),
                plan("", MalformedRequest),
            ]),
            approved("first"),
            "a request that was never reviewed takes nothing back"
        );
    }

    #[test]
    fn the_responder_runs_without_the_variables_the_session_added() {
        let own = claude_env(
            ["CLAUDE_CONFIG_DIR", "PATH"]
                .into_iter()
                .map(str::to_string),
            &BTreeMap::from([("CLAUDE_CODE_USE_BEDROCK".into(), "1".into())]),
        );
        let inherited = [
            "CLAUDECODE",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CONFIG_DIR",
            "PATH",
        ];

        let names = || inherited.into_iter().map(str::to_string);
        assert_eq!(
            outside_the_session("claude -p", names(), &own),
            "unset CLAUDECODE CLAUDE_CODE_SESSION_ID; claude -p"
        );
        assert_eq!(
            outside_the_session("claude -p", names(), &names().collect()),
            "claude -p"
        );
    }
}
