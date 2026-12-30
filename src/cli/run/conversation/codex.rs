//! Run the Codex subject under the conversation driver's process group and budget.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use tempfile::NamedTempFile;

use super::{
    DispatchSettings, DispatchTask, PlanDecision, PresentedPlan,
    interaction::{RoundRequests, Turn},
};
use crate::adapters::{
    cli_command::shell_quote_arg,
    codex::{
        app_capture,
        app_server::RoundConfig,
        checkout::Frozen,
        questions::{Record, Session},
    },
    interaction::DecisionReason,
};
use crate::core::{
    ConversationStopReason, GuardPolicyConfig, PlanSignal, ResponderEnding, ResponderKind,
    ResponderOutcome, TurnOrigin,
};
use crate::sandbox::now_ms;

pub(super) struct Host {
    session: RefCell<Option<Session>>,
    private_git: Option<Frozen>,
    cell: PathBuf,
    attempt: String,
    cwd: PathBuf,
    model: Option<String>,
    initial: String,
    planning: Cell<bool>,
    guard: Option<GuardPolicyConfig>,
    deadline: Option<Instant>,
    disable_plugins: bool,
    config: RefCell<Option<NamedTempFile>>,
}

impl Host {
    pub(super) fn start(
        session: Option<Session>,
        cell: &Path,
        launch: Launch<'_>,
        disable_plugins: bool,
    ) -> Result<Self> {
        let task = launch.task;
        let private_git = task
            .codex_git_dir
            .as_ref()
            .and_then(|checkout| checkout.app_server())
            .cloned();
        ensure!(
            (session.is_some() && task.codex_git_dir.is_none())
                || (session.is_none() && private_git.is_some() && launch.settings.guard),
            "invalid Codex app-server launch"
        );
        let cwd = std::path::absolute(
            task.eval_root
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("missing Codex eval root"))?,
        )?;
        let path = &task.dispatch_prompt_path;
        Ok(Self {
            session: RefCell::new(session),
            private_git,
            cell: std::path::absolute(cell)?,
            attempt: launch.attempt.into(),
            cwd,
            model: launch.settings.agent_model.map(str::to_owned),
            initial: format!("Read the file at {path} and follow its instructions exactly."),
            planning: Cell::new(false),
            guard: launch.settings.guard.then(|| task.guard_policy.clone()),
            deadline: launch.deadline,
            disable_plugins,
            config: RefCell::new(None),
        })
    }

    pub(super) fn prepare(&self, turn: Turn<'_>) -> Result<String> {
        let mut session = self.session.borrow().clone();
        if let Some(responder) = session.as_mut().and_then(|s| s.responder.as_mut()) {
            responder.prior_replies = turn.said.to_vec();
        }
        let deadline_ms = self.deadline.map(|end| {
            now_ms().saturating_add(
                i64::try_from(end.saturating_duration_since(Instant::now()).as_millis())
                    .unwrap_or(i64::MAX),
            )
        });
        let prior_plan = self.planning.replace(turn.plan);
        let config = RoundConfig {
            plan: turn.plan,
            reset_to_default: prior_plan && !turn.plan,
            cell: self.cell.clone(),
            attempt_id: self.attempt.clone(),
            round: turn.number,
            cwd: self.cwd.clone(),
            model: self.model.clone(),
            session_id: turn.session.map(str::to_owned),
            prompt: match turn.prompt {
                Some(text) => text.into(),
                None if turn.plan => self.initial.clone(),
                None => format!(
                    "{} When you finish, make your final response your closing summary.",
                    self.initial
                ),
            },
            deadline_ms,
            guard_policy: self.guard.clone(),
            interaction: session,
            private_git: self.private_git.clone(),
            disable_plugins: self.disable_plugins,
        };
        let file = NamedTempFile::new()?;
        serde_json::to_writer(file.as_file(), &config)?;
        let command = format!(
            "exec {} codex-round --config {} </dev/null > <outputs_dir>/codex-events.jsonl 2> <outputs_dir>/codex-stderr.log",
            shell_quote_arg(&std::env::current_exe()?.to_string_lossy()),
            shell_quote_arg(&file.path().to_string_lossy())
        );
        self.config.replace(Some(file));
        Ok(command)
    }

    pub(super) fn finish(&self, round: u32, path: &Path) -> Result<RoundRequests> {
        self.config.take();
        let audit = app_capture::audit(path, &self.attempt, round)?;
        let mut requests = Self::requests(&audit.records);
        requests.waited = audit.waited;
        requests.overlap = audit.overlap;
        let mut session = self.session.borrow_mut();
        let Some(session) = session.as_mut() else {
            ensure!(
                audit.records.is_empty() && audit.review.is_none(),
                "unexpected interaction in private Git turn"
            );
            return Ok(requests);
        };
        session.prior.extend(audit.records);
        if let Some(review) = audit.review {
            ensure!(
                self.planning.get(),
                "unexpected plan review outside Codex Plan mode"
            );
            let record = review.record;
            requests.waited += Duration::from_millis(record.responder_ms);
            requests.native_plan = Some(match record.reason {
                DecisionReason::PlanApproved => PlanDecision::Approve(PresentedPlan {
                    signal: PlanSignal::CodexPlan,
                    text: review.proposal,
                }),
                DecisionReason::PlanRevisionRequested => PlanDecision::Answer {
                    text: record.reply.clone().expect("validated revision feedback"),
                    origin: record.responder.as_ref().map(|note| TurnOrigin::Responder {
                        responder: ResponderKind::Llm,
                        rationale: note.rationale.clone(),
                    }),
                },
                DecisionReason::ResponderCannotAnswer => PlanDecision::Stop {
                    reason: ConversationStopReason::ResponderCannotAnswer,
                    responder: Self::requests(std::slice::from_ref(&record)).stopped,
                },
                _ => PlanDecision::Stop {
                    reason: ConversationStopReason::PlanNotApproved,
                    responder: None,
                },
            });
            session.prior.push(record);
        }
        Ok(requests)
    }

    pub(super) fn cut_off(&self, round: u32, ended_ms: i64, path: &Path) -> RoundRequests {
        self.config.take();
        let (waited, overlap) =
            app_capture::partial_responder_time(path, &self.attempt, round, ended_ms);
        RoundRequests {
            waited,
            overlap,
            ..Default::default()
        }
    }

    pub(super) fn requests(records: &[Record]) -> RoundRequests {
        let mut requests = RoundRequests::default();
        for record in records {
            if let Some(answer) = &record.reply {
                requests.replies.push(answer.clone());
            }
            if record.reason == DecisionReason::ResponderCannotAnswer && requests.stopped.is_none()
            {
                requests.stopped = Some(ResponderOutcome {
                    ending: ResponderEnding::CannotAnswer,
                    cause: record.responder.as_ref().and_then(|note| note.cause),
                    rationale: record
                        .responder
                        .as_ref()
                        .and_then(|note| note.rationale.clone()),
                });
            }
        }
        requests
    }
}

pub(super) struct Launch<'a> {
    pub task: &'a DispatchTask,
    pub attempt: &'a str,
    pub deadline: Option<Instant>,
    pub settings: &'a DispatchSettings<'a>,
}
