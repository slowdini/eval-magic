//! The runner's side of an interactive round: configure its permission host beforehand, and check
//! afterwards that everything the agent asked was answered.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, anyhow};

use super::{RoundExecution, RoundOutcome};
use super::{codex, responder::ResponderRuntime};
use crate::adapters::capabilities::InteractionHost;
use crate::adapters::claude_code::permission_host::{
    Exchange, HostFiles, HostPolicy, HostResponder, audit_round, read_log,
};
use crate::adapters::cli_command::shell_quote_arg;
use crate::adapters::codex::questions::Session;
use crate::adapters::descriptor::interaction::CONFIG_PLACEHOLDER;
use crate::adapters::descriptor_adapter::DescriptorAdapter;
use crate::adapters::interaction::DecisionReason;
use crate::core::{InteractionPolicy, ResponderEnding, ResponderOutcome};

/// Variables with this prefix belong to a Claude Code session or configure one.
const CLAUDE_ENV: &str = "CLAUDE";

/// What every interactive round of one task shares.
pub(super) enum Interaction<'a> {
    Claude(Box<Claude<'a>>),
    Codex(Box<codex::Host>),
}

pub(super) struct Turn<'a> {
    pub number: u32,
    pub plan: bool,
    pub said: &'a [String],
    pub session: Option<&'a str>,
    pub prompt: Option<&'a str>,
}

pub(super) struct Claude<'a> {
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
        launch: codex::Launch<'_>,
    ) -> anyhow::Result<Self> {
        let support = adapter
            .descriptor()
            .interaction_support()
            .map_err(|reason| anyhow!("the harness cannot run an interactive eval: {reason}"))?;
        if support.host == InteractionHost::CodexAppServer {
            let session = Session {
                policy: policy.clone(),
                responder: responder.map(|r| r.config),
                prior: Vec::new(),
            };
            let disabled = crate::adapters::capture_capabilities::codex_interaction_support(
                adapter.descriptor(),
            )
            .map_err(anyhow::Error::msg)?;
            return Ok(Self::Codex(Box::new(codex::Host::start(
                Some(session),
                cell,
                launch,
                disabled,
            )?)));
        }
        // Claude Code starts the host in the agent's directory, so every path has to be absolute.
        let cell = std::path::absolute(cell)?;
        Ok(Self::Claude(Box::new(Claude {
            files: HostFiles::start(&cell).context("could not prepare the permission host")?,
            program: std::env::current_exe()?,
            policy,
            act_mode: support.act_mode.to_string(),
            responder,
        })))
    }

    pub(super) fn prepare(&self, turn: Turn<'_>, template: &str) -> anyhow::Result<String> {
        match self {
            Self::Claude(host) => host.prepare(turn.number, turn.said, template),
            Self::Codex(host) => host.prepare(turn),
        }
    }

    fn finish(&self, round: u32, transcript: &Path) -> anyhow::Result<RoundRequests> {
        match self {
            Self::Claude(host) => host.finish(round, transcript),
            Self::Codex(host) => host.finish(round, transcript),
        }
    }

    fn cut_off(&self, round: u32, ended_ms: i64, transcript: &Path) -> RoundRequests {
        match self {
            Self::Claude(host) => host.cut_off(round, ended_ms),
            Self::Codex(host) => host.cut_off(round, ended_ms, transcript),
        }
    }
}

impl Claude<'_> {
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
            responder: self.responder.clone().map(|mut responder| {
                responder.config.prior_replies = said.to_vec();
                responder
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
        audit_round(transcript, self.files.log(), round)
            .map(|exchanges| RoundRequests::from_exchanges(&exchanges))
            .map_err(|problem| anyhow!("turn {round}: {problem}"))
    }

    /// What is known of a `round` that was cut off at `ended_ms`. A request that was open then is
    /// part of the timeout, so nothing here says that the round cannot be trusted.
    fn cut_off(&self, round: u32, ended_ms: i64) -> RoundRequests {
        let exchanges = read_log(self.files.log()).unwrap_or_default();
        let open_until = self.responder.is_some().then_some(ended_ms);
        RoundRequests {
            waited: exchanges
                .iter()
                .filter(|exchange| exchange.round == round)
                .map(|exchange| waited(exchange, open_until))
                .sum(),
            ..RoundRequests::default()
        }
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
    /// The policy decision on a completed native Codex proposal.
    pub(super) native_plan: Option<super::PlanDecision>,
    /// How long the agent waited for the responder.
    pub(super) waited: Duration,
    /// Asynchronous consultations run alongside the agent.
    pub(super) overlap: Duration,
}

/// The part of a round that the agent worked. The rest, which it spent waiting for the responder,
/// is added to the responder's time.
pub(super) fn agent_time(
    execution: &RoundExecution,
    requests: &RoundRequests,
    responder: Option<&ResponderRuntime<'_>>,
) -> Duration {
    if let Some(responder) = responder {
        responder.add_time(requests.waited.saturating_add(requests.overlap));
    }
    execution.duration.saturating_sub(requests.waited)
}

/// How long the agent waited for the responder to settle `exchange`. A request without a decision
/// was put to the responder until `open_until`, if the eval has one.
///
/// Requests that Claude Code sends together overlap from its point of view. The host takes them up
/// one at a time and logs each when it does, so these waits never overlap and can be added up.
fn waited(exchange: &Exchange, open_until: Option<i64>) -> Duration {
    let ended_ms = match &exchange.decision {
        Some(decision) => decision.responder.as_ref().map(|_| decision.decided_ms),
        None => open_until,
    };
    // The times are wall-clock times, which can be set back.
    let elapsed_ms = ended_ms.map_or(0, |ended_ms| ended_ms - exchange.requested_ms);
    Duration::from_millis(u64::try_from(elapsed_ms).unwrap_or(0))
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
            requests.waited += waited(exchange, None);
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
        config: super::host_responder::responder_config(runtime, task_prompt)?,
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

impl HostResponder {
    /// The permission host inherits the Claude Code session's environment.
    pub(crate) fn prepare_command(&mut self) {
        self.config.command = outside_the_session(
            &self.config.command,
            std::env::vars_os().filter_map(|(name, _)| name.into_string().ok()),
            &self.claude_env,
        );
    }
}

/// Run `command` without the variables of the session around the host. The responder is a separate
/// user, and a consultation should not depend on whether it happens inside a session or between
/// rounds.
fn outside_the_session(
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
    if execution.outcome == RoundOutcome::TimedOut {
        let requests = interaction.cut_off(round, execution.ended_ms, transcript);
        return Ok((execution, requests));
    }
    Ok((execution, interaction.finish(round, transcript)?))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::adapters::claude_code::permission_host::LoggedDecision;
    use crate::adapters::interaction::ResponderNote;

    fn plan(text: &str, reason: DecisionReason) -> Exchange {
        Exchange {
            round: 1,
            requested_ms: 0,
            tool_use_id: Some(text.into()),
            tool: Some("ExitPlanMode".into()),
            input: Some(json!({"plan": text})),
            decision: Some(LoggedDecision {
                decided_ms: 0,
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
    fn only_what_the_responder_took_counts_as_waiting_for_it() {
        let exchange = |requested_ms, decided_ms: Option<i64>, asked_responder: bool| Exchange {
            requested_ms,
            decision: decided_ms.map(|decided_ms| LoggedDecision {
                decided_ms,
                reason: DecisionReason::ResponderAnswer,
                message: None,
                responder: asked_responder.then(|| ResponderNote {
                    capture: "turn-1-request-1".into(),
                    cause: None,
                    rationale: None,
                }),
            }),
            ..plan("", DecisionReason::ResponderAnswer)
        };
        let ms = |exchange: &Exchange, open_until| waited(exchange, open_until).as_millis();

        assert_eq!(ms(&exchange(1_000, Some(4_000), true), None), 3_000);
        assert_eq!(ms(&exchange(1_000, Some(4_000), false), Some(9_000)), 0);
        assert_eq!(ms(&exchange(1_000, None, false), Some(9_000)), 8_000);
        assert_eq!(ms(&exchange(1_000, None, false), None), 0);
        assert_eq!(
            ms(&exchange(4_000, Some(1_000), true), None),
            0,
            "a clock that was set back"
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
