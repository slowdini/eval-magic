//! Runner-owned execution of one dispatched task.
//!
//! Given a frozen harness descriptor and one task, this starts a native session,
//! gates and delivers each canned user follow-up a scripted task declares, and
//! writes the ordered `conversation.json` completion artifact ingest reads. A
//! one-shot task takes the same path with no follow-ups to deliver.
//!
//! Loading the plan these tasks come from belongs to [`super::drive`].

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail, ensure};
use serde_json::json;

use crate::adapters::cli_command::shell_quote_arg;
use crate::adapters::descriptor::{InitialSubjectStdin, PlanFileSection, subst};
use crate::adapters::descriptor_adapter::DescriptorAdapter;
use crate::adapters::harness::HarnessAdapter;
use crate::adapters::transcript::TranscriptSummary;
use crate::core::capture_attempt::{CaptureAttempt, CaptureTask};
use crate::core::fs::{artifact_path, write_json_atomic};
use crate::core::runtime::run_in_posix_shell_with_stdin;
use crate::core::{
    ConversationEvent, ConversationRecord, ConversationStatus, ConversationStopReason,
    DispatchRole, PlanRecord, PlanSignal, ResponderOutcome, ResponderStopCause, RunnerTurn,
    SessionMode, ShellOutcome, TurnOrigin,
};
use crate::sandbox::now_ms;
use crate::validation::{SchemaName, validate_against_schema};

use super::dispatch::DispatchTask;
pub(crate) use host_responder::consult_in_session;
use interaction::{Interaction, PlanReview, Turn, agent_time, host_responder, settle_round};
use plan_files::{CreatedPlanFiles, capture_plan_round};
use plan_phase::{PLAN_APPROVAL_PROMPT, PlanDecision, PresentedPlan};
use responder::{Consultation, Moment, ResponderRuntime};
use turn_plan::{Consulting, NextTurn, TurnPlan};

mod codex;
mod draft;
mod host_responder;
mod interaction;
mod plan_files;
mod plan_phase;
mod responder;
mod turn_plan;

/// How one dispatched task ended. A failure is not represented here — it stays
/// an `Err`, which the batch driver records per task rather than propagating.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskOutcome {
    Completed {
        delivered_followups: u32,
        source: TurnSource,
        /// The round whose output was taken as the plan, for a plan-mode task.
        plan_presented_in_round: Option<u32>,
        /// The round the runner's plan approval opened. `None` on a plan-only
        /// task, which presents its plan and stops without one.
        plan_approved_in_round: Option<u32>,
    },
    Stopped {
        before_followup: u32,
        /// Always present in practice — the schema requires a stop reason on a
        /// stopped conversation — but carried as written rather than filled in
        /// with a guess, so an outcome can never name the wrong reason.
        reason: Option<ConversationStopReason>,
        /// Why the responder produced no usable reply, when it was the
        /// responder that stopped the run. An honest refusal and a broken
        /// dispatch end the run identically, so the warning has to say which.
        cause: Option<ResponderStopCause>,
    },
    TimedOut {
        round: u32,
    },
    SkippedExisting,
}

/// What produced a task's follow-up turns. Only used to word an outcome: a
/// scripted run and a responder-driven one stop for different reasons and an
/// operator reading the batch summary needs to know which they are looking at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnSource {
    Scripted,
    Responder,
}

impl TurnSource {
    fn noun(self) -> &'static str {
        match self {
            Self::Scripted => "scripted follow-up turn(s)",
            Self::Responder => "responder turn(s)",
        }
    }
}

impl TaskOutcome {
    /// The one-line human summary of this outcome.
    pub fn summary(&self) -> String {
        match self {
            Self::Completed {
                delivered_followups,
                plan_approved_in_round: Some(round),
                ..
            } => format!(
                "completed with {delivered_followups} follow-up turn(s), plan approved in round \
                 {round}"
            ),
            // A plan-only task delivers nothing and approves nothing, so
            // without this its whole output would go unmentioned.
            Self::Completed {
                plan_presented_in_round: Some(round),
                plan_approved_in_round: None,
                ..
            } => format!("completed — plan presented in round {round}, saved as outputs/plan.md"),
            Self::Completed {
                delivered_followups: 0,
                ..
            } => "completed".to_string(),
            Self::Completed {
                delivered_followups,
                source,
                ..
            } => format!("completed with {delivered_followups} {}", source.noun()),
            Self::Stopped {
                before_followup,
                reason: Some(ConversationStopReason::PlanNotPresented),
                ..
            } => format!(
                "stopped before turn {before_followup} — the planning phase ended without a plan \
                 to approve"
            ),
            Self::Stopped {
                before_followup,
                reason: Some(ConversationStopReason::PlanNotApproved),
                ..
            } => {
                format!("stopped before turn {before_followup} — the agent's plan was not approved")
            }
            Self::Stopped {
                before_followup,
                reason: Some(ConversationStopReason::ResponderCannotAnswer),
                cause,
            } => format!(
                "stopped before turn {before_followup} — the responder produced no usable reply \
                 ({})",
                cause_label(*cause)
            ),
            Self::Stopped {
                before_followup,
                reason: Some(ConversationStopReason::MaxTurnsReached),
                ..
            } => format!(
                "stopped at the responder's max_turns bound after {} turn(s)",
                before_followup.saturating_sub(1)
            ),
            // A conditional turn is delivered only if the agent asks for it. When
            // it does not, nothing went wrong: the follow-up was not needed.
            Self::Stopped {
                before_followup,
                reason:
                    Some(
                        ConversationStopReason::AgentDidNotAsk
                        | ConversationStopReason::AgentResponseMismatch,
                    ),
                ..
            } => format!(
                "conditional follow-up {before_followup} not needed: the agent's reply did not \
                 meet its condition"
            ),
            Self::Stopped {
                before_followup, ..
            } => format!("stopped before scripted follow-up {before_followup}"),
            Self::TimedOut { round } => format!("timed out in round {round}"),
            Self::SkippedExisting => "skipped (already complete)".to_string(),
        }
    }
}

/// How a stop cause reads in a warning. Absent only for a stop the responder
/// did not produce, which no caller here words this way.
pub fn cause_label(cause: Option<ResponderStopCause>) -> &'static str {
    cause.map_or("cause unrecorded", ResponderStopCause::wire_name)
}

/// The location of the dispatch plan and the settings every task shares.
#[derive(Debug, Clone, Copy)]
pub struct DispatchSettings<'a> {
    pub iteration_dir: &'a Path,
    pub guard: bool,
    pub agent_model: Option<&'a str>,
    /// The model consulted after each round of a responder task. `None` runs the
    /// consultation on the harness's default model.
    pub responder_model: Option<&'a str>,
    pub agent_env: &'a BTreeMap<String, String>,
}

/// What running one task produced: how it ended, and the cleanup it could not do.
#[derive(Debug)]
pub struct TaskRun {
    pub result: anyhow::Result<TaskOutcome>,
    /// Cleanup that could not be done, one line each. Printed by `dispatch`, never fatal.
    pub warnings: Vec<String>,
}

/// Execute one task: start a native session, deliver every scripted follow-up
/// whose gate is met, and write the `conversation.json` completion artifact.
///
/// When the task ends, however it ends, the plan files its own tool calls
/// created under the harness's plan root are removed. The cleanup wraps
/// [`run_rounds`] rather than sitting at each of its exits, so an early return
/// or an error raised with `?` cannot skip it.
pub fn run_task(
    adapter: &DescriptorAdapter,
    task: &DispatchTask,
    settings: &DispatchSettings<'_>,
    overwrite: bool,
    timeout: Option<Duration>,
) -> TaskRun {
    let mut plan_files = None;
    let result = run_rounds(adapter, task, settings, overwrite, timeout, &mut plan_files);
    let warnings = plan_files
        .map(|mut files| {
            let cell = Path::new(&task.run_record_path)
                .parent()
                .expect("a prepared run has a cell");
            match files.persist_drafts(cell, Path::new(&task.outputs_dir)) {
                Ok(()) => files.remove(),
                Err(error) => vec![format!(
                    "could not preserve verified plan evidence: {error}"
                )],
            }
        })
        .unwrap_or_default()
        .into_iter()
        .map(|warning| format!("{}: {warning}", task.agent_description))
        .collect();
    TaskRun { result, warnings }
}

/// Every round of one task. `plan_files` is filled once the plan root has been
/// listed, so the caller can clean up after any exit past that point.
fn run_rounds(
    adapter: &DescriptorAdapter,
    task: &DispatchTask,
    settings: &DispatchSettings<'_>,
    overwrite: bool,
    timeout: Option<Duration>,
    plan_files: &mut Option<CreatedPlanFiles>,
) -> anyhow::Result<TaskOutcome> {
    let DispatchSettings {
        iteration_dir,
        guard,
        agent_model,
        responder_model,
        agent_env,
    } = *settings;
    // One budget for the whole task, not per round: a scripted conversation is
    // a single dispatch from the operator's point of view.
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    // A one-shot task takes the same path with nothing to deliver, so the loop
    // below is the single delivery path for every shape of task.
    let plan = TurnPlan::for_task(task);
    let conversation_path = task
        .conversation_path
        .as_deref()
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("multi-turn task is missing conversation_path"))?;
    // A finished task is skipped rather than refused: a rerun of `dispatch`
    // is how an operator retries the failures in a batch, and the tasks that
    // already completed must not be redone on the way.
    if conversation_path.exists() && !overwrite {
        return Ok(TaskOutcome::SkippedExisting);
    }
    let events_filename = adapter
        .cli_events_filename()
        .ok_or_else(|| anyhow!("harness declares no transcript events filename"))?;
    let cell = Path::new(&task.run_record_path)
        .parent()
        .ok_or_else(|| anyhow!("task run record has no parent directory"))?;
    let base_outputs = Path::new(&task.outputs_dir);
    let previous = (!task.plan_mode.starts_in_plan_mode())
        .then(|| CaptureAttempt::read(cell).ok().flatten())
        .flatten();
    let mut attempt = CaptureAttempt::start(
        cell,
        CaptureTask::new(&task.eval_id, &task.condition, task.run_index),
        super::util::make_run_nonce(),
        events_filename.clone(),
    )?;
    let eval_root = task
        .eval_root
        .as_deref()
        .ok_or_else(|| anyhow!("multi-turn task is missing eval_root"))?;
    if let Some(previous) = previous {
        attempt.ensure_current()?;
        previous.clear_previous_draft(Path::new(eval_root), base_outputs)?;
    }
    // Plan mode starts a planning phase and the approval resumes it, so
    // a plan-mode task needs the resume template even when it is otherwise
    // one-shot. Other one-shot tasks never resume, and a harness may support
    // them without declaring `[conversation]` at all (cline does).
    let plan_mode = task.plan_mode;
    let starts_planning = plan_mode.starts_in_plan_mode();
    let scripted_plan = plan.selects_plan();
    let has_planning_phase = starts_planning || scripted_plan;
    let mut mode = if starts_planning {
        SessionMode::Plan
    } else {
        SessionMode::Act
    };
    let interactive = task.interaction.is_some();
    let initial_template = adapter
        .initial_subject_command(mode, interactive, guard, agent_model, agent_env)
        .ok_or_else(|| match mode {
            SessionMode::Plan => anyhow!("harness declares no plan-mode dispatch command"),
            SessionMode::Act => anyhow!("harness declares no initial dispatch command"),
        })?;
    let needs_resume = plan.delivers_followups() || plan_mode.implements_the_plan();
    let resume_templates = if needs_resume {
        Some(ResumeTemplates {
            act: adapter
                .resume_subject_command(
                    SessionMode::Act,
                    interactive,
                    guard,
                    agent_model,
                    agent_env,
                )
                .ok_or_else(|| anyhow!("harness declares no native conversation resume command"))?,
            plan: has_planning_phase
                .then(|| {
                    adapter
                        .resume_subject_command(
                            SessionMode::Plan,
                            interactive,
                            guard,
                            agent_model,
                            agent_env,
                        )
                        .ok_or_else(|| anyhow!("harness declares no plan-mode resume command"))
                })
                .transpose()?,
        })
    } else {
        None
    };
    let plan_file = adapter.plan_file();
    let home = std::env::home_dir();
    // The files already under the plan root are the operator's, and another
    // task's. Listed before round 1 so only what this task creates is removed.
    if let Some(plan_file) = &plan_file
        && let Some(tracking_home) = home
            .as_deref()
            .or_else(|| (!plan_file.root.starts_with('~')).then_some(Path::new(eval_root)))
    {
        let mut files =
            CreatedPlanFiles::before_first_round(plan_file, tracking_home, Path::new(eval_root));
        if adapter
            .observation_support()
            .owners
            .get(&crate::core::ObservationKind::PlanDraft)
            .is_some_and(|owner| owner == "claude-stream-json")
        {
            files.drafts = Some(draft::Drafts::new(
                attempt.attempt_id.clone(),
                !starts_planning,
            ));
        }
        *plan_files = Some(files);
    }
    if overwrite && conversation_path.exists() {
        attempt.ensure_current()?;
        fs::remove_file(&conversation_path).with_context(|| {
            format!(
                "failed to remove stale conversation artifact {}",
                conversation_path.display()
            )
        })?;
    }

    // Guard arguments are deliberately off, for the reason a judge's are: this
    // dispatch runs outside every guarded task env.
    let responder_command = match &plan {
        TurnPlan::Responder(_) => Some(
            adapter
                .cli_exec_command_for_role(DispatchRole::Responder, responder_model, agent_env)
                .ok_or_else(|| anyhow!("harness declares no responder dispatch command"))?,
        ),
        TurnPlan::OneShot | TurnPlan::Scripted(_) => None,
    };
    let responder_runtime = match &responder_command {
        Some(command) => Some(ResponderRuntime {
            iteration_dir,
            command,
            agent_env,
            capture_dir: Path::new(
                task.responder_dir
                    .as_deref()
                    .ok_or_else(|| anyhow!("responder task is missing responder_dir"))?,
            ),
            deadline,
            time: Cell::default(),
        }),
        None => None,
    };
    let launch = codex::Launch {
        task,
        settings,
        deadline,
        attempt: &attempt.attempt_id,
    };
    let interaction = if let Some(policy) = &task.interaction {
        let responder = responder_runtime
            .as_ref()
            .map(|runtime| host_responder(runtime, &task.user_prompt))
            .transpose()?;
        Some(Interaction::start(
            adapter, policy, cell, responder, launch,
        )?)
    } else if task
        .codex_git_dir
        .as_ref()
        .and_then(|checkout| checkout.app_server())
        .is_some()
    {
        // Reuse the turn driver and capture audit without creating a question
        // policy, enabling Plan mode or changing the scripted follow-ups.
        Some(Interaction::Codex(Box::new(codex::Host::start(
            None, cell, launch, false,
        )?)))
    } else {
        None
    };

    let app_reader = matches!(interaction, Some(Interaction::Codex(_)))
        .then(|| adapter.descriptor().app_adapter());
    let adapter = app_reader.as_ref().unwrap_or(adapter);
    let mut agent_duration = Duration::ZERO;
    let mut events = vec![ConversationEvent::UserMessage {
        ordinal: 0,
        round: 1,
        text: task.user_prompt.clone(),
        origin: None,
        mode: has_planning_phase.then_some(mode),
    }];
    let initial_stdin = adapter
        .initial_subject_stdin()
        .map(|encoding| prepare_subject_stdin(Path::new(&task.dispatch_prompt_path), encoding))
        .transpose()
        .with_context(|| {
            format!(
                "turn 1: subject prompt delivery failed for {}",
                task.dispatch_prompt_path
            )
        })?;
    let stderr_evidence = adapter
        .observation_support()
        .host_abort_stderr
        .map(|source| (source.filename, source.marker));
    let first_outputs = base_outputs.join("turn-1");
    let initial_template = match &interaction {
        Some(interaction) => interaction.prepare(
            Turn {
                number: 1,
                plan: mode == SessionMode::Plan,
                said: &[],
                session: None,
                prompt: None,
            },
            &initial_template,
        )?,
        None => initial_template,
    };
    let initial_command = render_command(
        &initial_template,
        eval_root,
        &task.dispatch_prompt_path,
        &first_outputs,
        None,
        None,
        1,
    );
    let (initial_command, turn_deadline) =
        super::codex_git::launch(iteration_dir, task, initial_command, deadline)?;
    attempt.enter(
        Path::new(eval_root),
        &first_outputs,
        &events[0],
        None,
        stderr_evidence,
    )?;
    let first_execution = execute_round(
        RoundCommand {
            text: &initial_command,
            stdin: initial_stdin,
            codex_driver: app_reader.is_some(),
        },
        Path::new(eval_root),
        &first_outputs,
        agent_env,
        1,
        turn_deadline,
    );
    capture_plan_round(
        plan_files,
        adapter,
        &mut attempt,
        &first_outputs,
        first_execution.as_ref().ok(),
    )?;
    let (first_execution, mut requests) = settle_round(
        first_execution,
        interaction.as_ref(),
        1,
        &first_outputs.join(&events_filename),
    )?;
    let responder_ms = || {
        let responder = responder_runtime.as_ref();
        responder.map(|responder| duration_millis(responder.time()))
    };
    agent_duration = agent_duration.saturating_add(agent_time(
        &first_execution,
        &requests,
        responder_runtime.as_ref(),
    ));
    if first_execution.outcome == RoundOutcome::TimedOut {
        // Turn 1 never answered, so there is no session to resume.
        return write_conversation(
            &conversation_path,
            ConversationRecord {
                status: ConversationStatus::TimedOut,
                delivered_followups: 0,
                stop_reason: None,
                stopped_before_followup: None,
                timed_out_in_round: Some(1),
                duration_ms: Some(duration_millis(agent_duration)),
                responder_ms: responder_ms(),
                events,
                responder_outcome: None,
                plan: None,
            },
            plan.source(),
            &mut attempt,
            Path::new(eval_root),
        );
    }
    let first_summary = parse_round(adapter, &first_outputs, &events_filename, 1)?;
    let session_id = if needs_resume {
        Some(
            first_summary
                .session_id
                .clone()
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| anyhow!("turn 1 transcript did not expose a native session id"))?,
        )
    } else {
        None
    };
    let mut presented = plan_hit(
        &first_summary,
        mode,
        plan_file.as_ref(),
        home.as_deref(),
        Path::new(eval_root),
    );
    let mut preceding_assistant = round_text(
        1,
        &first_summary,
        presented.as_ref(),
        app_reader.is_some() && mode == SessionMode::Plan,
    )?;
    let mut final_message = preceding_assistant.clone();
    let mut last_round = 1_u32;

    let mut delivered_followups = 0_u32;
    // Follow-ups the planning phase consumed — responder answers and the
    // approval — which a script must not count as its own deliveries.
    let mut plan_phase_followups = 0_u32;
    let mut plan_record: Option<PlanRecord> = None;
    let mut stop_reason = None;
    let mut stopped_before_followup = None;
    let mut timed_out_in_round = None;
    let mut responder_outcome: Option<ResponderOutcome> = None;
    // Every follow-up the responder has produced, in order: its `max_turns`
    // count and the repeat guard's memory.
    let mut responder_replies: Vec<String> = Vec::new();
    // Everything the user has said after the prompt, inside a session or as a
    // responder's follow-up: what the next consultation is shown.
    let mut said: Vec<String> = Vec::new();

    loop {
        let followup = delivered_followups.saturating_add(1);
        said.append(&mut requests.replies);
        if let Some(outcome) = requests.stopped.take() {
            stop_reason = Some(ConversationStopReason::ResponderCannotAnswer);
            stopped_before_followup = Some(followup);
            responder_outcome = Some(outcome);
            break;
        }
        if mode == SessionMode::Plan {
            match requests.plan.take() {
                // The session went on in act mode by itself, so what follows
                // this round is what follows any act-mode round.
                Some(PlanReview::Approved(text)) => {
                    let plan_path = base_outputs.join("plan.md");
                    write_atomic(&plan_path, text)?;
                    plan_record = Some(PlanRecord {
                        presented_in_round: last_round,
                        approved_in_round: Some(last_round),
                        signal: PlanSignal::ExitPlanMode,
                        artifact_path: Some(artifact_path(&plan_path)),
                    });
                    mode = SessionMode::Act;
                }
                Some(PlanReview::NotApproved) => {
                    stop_reason = Some(ConversationStopReason::PlanNotApproved);
                    stopped_before_followup = Some(followup);
                    break;
                }
                // The agent ended its turn instead of presenting a plan, or a
                // revised one. Its closing message is then the plan, as it is
                // without an interaction policy.
                Some(PlanReview::SentBack) | None => {}
            }
        }
        let consulting = Consulting {
            runtime: responder_runtime.as_ref(),
            followup,
            consultation: Consultation {
                task_prompt: &task.user_prompt,
                prior_replies: &said,
                message: &final_message,
                moment: match mode {
                    SessionMode::Plan => Moment::PlanningTurn,
                    SessionMode::Act => Moment::Turn,
                },
            },
            synthesized: &responder_replies,
        };
        let (prompt, origin, next_mode) = if mode == SessionMode::Plan {
            let responder = match &plan {
                TurnPlan::Responder(policy) => Some(*policy),
                TurnPlan::OneShot | TurnPlan::Scripted(_) => None,
            };
            let decision = if app_reader.is_some() {
                plan_phase::codex_decision(requests.native_plan.take(), responder, &consulting)
            } else {
                plan_phase::decide(presented.take(), responder, &consulting)
            };
            match decision {
                PlanDecision::Approve(approved) => {
                    let plan_path = base_outputs.join("plan.md");
                    write_atomic(&plan_path, approved.text.clone())?;
                    let implements = scripted_plan || plan_mode.implements_the_plan();
                    plan_record = Some(PlanRecord {
                        presented_in_round: last_round,
                        approved_in_round: implements.then(|| last_round.saturating_add(1)),
                        signal: approved.signal,
                        artifact_path: Some(artifact_path(&plan_path)),
                    });
                    if !implements {
                        // A plan-only eval is finished: the plan is the output,
                        // so there is nothing to approve and no act round.
                        break;
                    }
                    (
                        PLAN_APPROVAL_PROMPT.to_string(),
                        Some(TurnOrigin::Runner {
                            runner: RunnerTurn::PlanApproval,
                        }),
                        SessionMode::Act,
                    )
                }
                PlanDecision::Answer { text, origin } => {
                    if origin.is_some() {
                        responder_replies.push(text.clone());
                    }
                    said.push(text.clone());
                    (text, origin, SessionMode::Plan)
                }
                PlanDecision::Stop { reason, responder } => {
                    stop_reason = Some(reason);
                    stopped_before_followup = Some(followup);
                    responder_outcome = responder;
                    break;
                }
            }
        } else {
            let next = plan.next_turn(
                delivered_followups.saturating_sub(plan_phase_followups),
                &preceding_assistant,
                &consulting,
            )?;
            match next {
                NextTurn::Done { responder } => {
                    responder_outcome = responder;
                    break;
                }
                NextTurn::Stop { reason, responder } => {
                    stop_reason = Some(reason);
                    stopped_before_followup = Some(followup);
                    responder_outcome = responder;
                    break;
                }
                NextTurn::Deliver { text, origin, mode } => {
                    if origin.is_some() {
                        responder_replies.push(text.clone());
                        said.push(text.clone());
                    }
                    (text, origin, mode)
                }
            }
        };
        if mode == SessionMode::Plan {
            plan_phase_followups = plan_phase_followups.saturating_add(1);
        }
        mode = next_mode;

        let round = followup.saturating_add(1);
        events.push(ConversationEvent::UserMessage {
            ordinal: events.len() as u32,
            round,
            text: prompt.clone(),
            origin,
            mode: has_planning_phase.then_some(mode),
        });
        delivered_followups = delivered_followups.saturating_add(1);

        let round_outputs = base_outputs.join(format!("turn-{round}"));
        let templates = resume_templates
            .as_ref()
            .expect("a task that delivers follow-ups resolved its resume templates above");
        let resume_template = match mode {
            SessionMode::Act => templates.act.as_str(),
            SessionMode::Plan => templates
                .plan
                .as_deref()
                .expect("a plan-mode task resolved its plan-mode resume template above"),
        };
        let resume_template = match &interaction {
            Some(interaction) => interaction.prepare(
                Turn {
                    number: round,
                    plan: mode == SessionMode::Plan,
                    said: &said,
                    session: session_id.as_deref(),
                    prompt: Some(&prompt),
                },
                resume_template,
            )?,
            None => resume_template.to_string(),
        };
        let command = render_command(
            &resume_template,
            eval_root,
            &task.dispatch_prompt_path,
            &round_outputs,
            Some(
                session_id
                    .as_deref()
                    .expect("a follow-up task resolved a session id above"),
            ),
            Some(&prompt),
            round,
        );
        let (command, turn_deadline) =
            super::codex_git::launch(iteration_dir, task, command, deadline)?;
        attempt.enter(
            Path::new(eval_root),
            &round_outputs,
            events.last().expect("the follow-up was appended"),
            session_id.as_deref(),
            stderr_evidence,
        )?;
        let execution = execute_round(
            RoundCommand {
                text: &command,
                stdin: None,
                codex_driver: app_reader.is_some(),
            },
            Path::new(eval_root),
            &round_outputs,
            agent_env,
            round,
            turn_deadline,
        );
        capture_plan_round(
            plan_files,
            adapter,
            &mut attempt,
            &round_outputs,
            execution.as_ref().ok(),
        )?;
        let (execution, round_requests) = settle_round(
            execution,
            interaction.as_ref(),
            round,
            &round_outputs.join(&events_filename),
        )?;
        requests = round_requests;
        agent_duration = agent_duration.saturating_add(agent_time(
            &execution,
            &requests,
            responder_runtime.as_ref(),
        ));
        let parsed = parse_round(adapter, &round_outputs, &events_filename, round);
        if execution.outcome == RoundOutcome::TimedOut {
            timed_out_in_round = Some(round);
            break;
        }
        let summary = parsed?;
        if let Some(observed) = summary.session_id.as_deref()
            && Some(observed) != session_id.as_deref()
        {
            bail!(
                "turn {round} resumed session {observed:?}, expected {:?}",
                session_id.as_deref().unwrap_or_default()
            );
        }
        presented = plan_hit(
            &summary,
            mode,
            plan_file.as_ref(),
            home.as_deref(),
            Path::new(eval_root),
        );
        preceding_assistant = round_text(
            round,
            &summary,
            presented.as_ref(),
            app_reader.is_some() && mode == SessionMode::Plan,
        )?;
        final_message = preceding_assistant.clone();
        last_round = round;
    }

    // A timeout outranks a gate stop: the conversation was cut short, so what
    // the last round would have gated on was never observed.
    let status = match (timed_out_in_round, stop_reason) {
        (Some(_), _) => ConversationStatus::TimedOut,
        (None, Some(_)) => ConversationStatus::Stopped,
        (None, None) => ConversationStatus::Completed,
    };
    write_conversation(
        &conversation_path,
        ConversationRecord {
            status,
            delivered_followups,
            stop_reason: timed_out_in_round.map_or(stop_reason, |_| None),
            stopped_before_followup: timed_out_in_round.map_or(stopped_before_followup, |_| None),
            timed_out_in_round,
            duration_ms: Some(duration_millis(agent_duration)),
            responder_ms: responder_ms(),
            events,
            // A timeout outranks the responder's verdict for the same reason it
            // outranks a gate stop: the round it judged never finished.
            responder_outcome: timed_out_in_round.map_or(responder_outcome, |_| None),
            // An approval that happened stays recorded even if a later round
            // timed out: the plan was presented and approved as written.
            plan: plan_record,
        },
        plan.source(),
        &mut attempt,
        Path::new(eval_root),
    )
}

/// The resume commands a task may need: act mode for every task that resumes,
/// plan mode only while a plan-mode task is still planning.
struct ResumeTemplates {
    act: String,
    plan: Option<String>,
}

/// The plan a plan-mode round presented through the harness's plan file, when
/// the round ran in plan mode and the harness declares such a file.
fn plan_hit(
    summary: &TranscriptSummary,
    mode: SessionMode,
    plan_file: Option<&PlanFileSection>,
    home: Option<&Path>,
    eval_root: &Path,
) -> Option<PresentedPlan> {
    if mode != SessionMode::Plan {
        return None;
    }
    plan_phase::plan_file_written(summary, plan_file?, home?, eval_root)
}

/// The round's final assistant message. A plan-mode round that ended by writing
/// its plan file may have no closing message; the plan then stands in for it.
fn round_text(
    round: u32,
    summary: &TranscriptSummary,
    presented: Option<&PresentedPlan>,
    native_planning: bool,
) -> anyhow::Result<String> {
    match final_text_for_round(round, summary) {
        Ok(text) => Ok(text),
        Err(_) if native_planning => Ok(String::new()),
        Err(error) => presented.map(|plan| plan.text.clone()).ok_or(error),
    }
}

/// Validate, commit, and report one task's completion artifact.
fn write_conversation(
    conversation_path: &Path,
    conversation: ConversationRecord,
    source: TurnSource,
    attempt: &mut CaptureAttempt,
    eval_root: &Path,
) -> anyhow::Result<TaskOutcome> {
    let _: ConversationRecord = validate_against_schema(
        SchemaName::Conversation,
        &serde_json::to_value(&conversation)?,
        &conversation_path.to_string_lossy(),
    )?;
    attempt.ensure_current()?;
    write_json_atomic(conversation_path, &conversation)?;
    let plan = conversation
        .plan
        .as_ref()
        .and_then(|plan| plan.artifact_path.as_deref());
    attempt.bind_completion(conversation_path, eval_root, plan.map(Path::new))?;

    Ok(match conversation.status {
        ConversationStatus::Completed => TaskOutcome::Completed {
            delivered_followups: conversation.delivered_followups,
            source,
            plan_presented_in_round: conversation
                .plan
                .as_ref()
                .map(|plan| plan.presented_in_round),
            plan_approved_in_round: conversation
                .plan
                .as_ref()
                .and_then(|plan| plan.approved_in_round),
        },
        ConversationStatus::Stopped => TaskOutcome::Stopped {
            before_followup: conversation.stopped_before_followup.unwrap_or_default(),
            reason: conversation.stop_reason,
            cause: conversation
                .responder_outcome
                .as_ref()
                .and_then(|outcome| outcome.cause),
        },
        ConversationStatus::TimedOut => TaskOutcome::TimedOut {
            round: conversation.timed_out_in_round.unwrap_or(1),
        },
    })
}

fn parse_round(
    adapter: &DescriptorAdapter,
    outputs_dir: &Path,
    events_filename: &str,
    round: u32,
) -> anyhow::Result<TranscriptSummary> {
    let path = outputs_dir.join(events_filename);
    adapter
        .parse_cli_events_full(&path)
        .with_context(|| format!("failed to parse turn {round} transcript {}", path.display()))
}

fn final_text_for_round(round: u32, summary: &TranscriptSummary) -> anyhow::Result<String> {
    summary
        .final_text
        .as_deref()
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow!("turn {round} transcript did not contain a final assistant message"))
}

/// Render a one-shot dispatch command: the exec template with its task
/// placeholders bound and no session to resume. Judge dispatch uses this too,
/// binding the judge's own directory and its prompt copy.
pub fn render_dispatch_command(
    template: &str,
    eval_root: &str,
    dispatch_prompt_path: &str,
    outputs_dir: &Path,
) -> String {
    render_command(
        template,
        eval_root,
        dispatch_prompt_path,
        outputs_dir,
        None,
        None,
        1,
    )
}

fn render_command(
    template: &str,
    eval_root: &str,
    dispatch_prompt_path: &str,
    outputs_dir: &Path,
    session_id: Option<&str>,
    prompt: Option<&str>,
    round: u32,
) -> String {
    let eval_root = shell_quote_arg(eval_root);
    let prompt_path = shell_quote_arg(dispatch_prompt_path);
    let outputs_dir = shell_quote_arg(&outputs_dir.to_string_lossy());
    let session_arg = shell_quote_arg(session_id.unwrap_or_default());
    let prompt_arg = shell_quote_arg(prompt.unwrap_or_default());
    let round = round.to_string();
    subst(
        &template
            .replace("<eval-root>", &eval_root)
            .replace("<dispatch_prompt_path>", &prompt_path)
            .replace("<outputs_dir>", &outputs_dir)
            .replace("<round>", &round),
        &[("session_arg", &session_arg), ("prompt_arg", &prompt_arg)],
    )
}

/// Open and encode the prepared prompt before the shell or harness can start.
fn prepare_subject_stdin(path: &Path, encoding: InitialSubjectStdin) -> anyhow::Result<File> {
    // Check before opening so a FIFO cannot block. Check the opened handle too
    // because some hosts allow opening a directory for reading.
    ensure!(fs::metadata(path)?.is_file(), "expected a regular file");
    let mut source = File::open(path)?;
    ensure!(source.metadata()?.is_file(), "expected a regular file");
    if encoding == InitialSubjectStdin::Text {
        return Ok(source);
    }
    let mut content = String::new();
    source.read_to_string(&mut content)?;
    let mut input = tempfile::tempfile()?;
    serde_json::to_writer(
        &mut input,
        &json!({"type":"user","message":{"role":"user","content":content}}),
    )?;
    input.write_all(b"\n")?;
    input.rewind()?;
    Ok(input)
}

struct RoundCommand<'a> {
    text: &'a str,
    stdin: Option<File>,
    codex_driver: bool,
}

/// Run one round's harness command. `deadline` is the whole task's, not this
/// round's: a scripted conversation is one dispatch from the operator's point
/// of view, so its budget spans every turn it delivers.
///
/// Both the process monitor and the private Codex driver can report a task
/// timeout. Any other nonzero exit is a harness failure.
fn execute_round(
    command: RoundCommand<'_>,
    eval_root: &Path,
    outputs_dir: &Path,
    agent_env: &BTreeMap<String, String>,
    round: u32,
    deadline: Option<Instant>,
) -> anyhow::Result<RoundExecution> {
    fs::create_dir_all(outputs_dir)
        .with_context(|| format!("failed to create turn {round} outputs"))?;
    // Saturating: a deadline already passed leaves zero budget, so a turn that
    // cannot finish is not begun.
    let remaining = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
    let started = Instant::now();
    let shell_result =
        run_in_posix_shell_with_stdin(command.text, eval_root, agent_env, remaining, command.stdin);
    let duration = started.elapsed();
    let ended_ms = now_ms();
    let outcome = shell_result.map_err(|message| anyhow!("turn {round}: {message}"))?;
    let outcome = match outcome {
        ShellOutcome::Exited(status) if status.success() => RoundOutcome::Completed,
        ShellOutcome::TimedOut => RoundOutcome::TimedOut,
        // The helper can observe the dispatch deadline and exit before
        // the outer monitor polls. Ordinary harnesses own their exit codes.
        ShellOutcome::Exited(status)
            if command.codex_driver
                && deadline.is_some()
                && status.code() == Some(crate::adapters::codex::app_server::TIMEOUT_EXIT) =>
        {
            RoundOutcome::TimedOut
        }
        ShellOutcome::Exited(status) => {
            bail!("harness command for turn {round} exited with {status}")
        }
    };
    Ok(RoundExecution {
        outcome,
        duration,
        ended_ms,
    })
}

/// One harness subprocess result plus the time spent waiting for that process.
struct RoundExecution {
    outcome: RoundOutcome,
    duration: Duration,
    /// When the process ended, in Unix milliseconds.
    ended_ms: i64,
}

/// How one round's harness command ended, once a nonzero exit has been ruled
/// out by [`execute_round`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundOutcome {
    Completed,
    TimedOut,
}

fn duration_millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// Write `body` to `path` through a sibling temp file, so a reader never sees a
/// half-written artifact.
fn write_atomic(path: &Path, body: String) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("artifact path has no parent: {}", path.display()))?;
    fs::create_dir_all(parent)?;
    let temp_path = parent.join(format!(
        ".{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("artifact")
    ));
    fs::write(&temp_path, body)?;
    fs::rename(&temp_path, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{RoundCommand, TaskOutcome, TurnSource, execute_round, final_text_for_round};
    use crate::adapters::TranscriptSummary;
    use crate::adapters::cli_command::shell_quote_arg;
    use crate::core::ConversationStopReason;

    #[test]
    fn only_a_managed_codex_round_can_report_task_timeout_as_an_exit_code() {
        use crate::core::runtime::test_binary_path;
        use std::time::{Duration, Instant};
        let tmp = tempfile::TempDir::new().unwrap();
        for (code, codex, timed_out) in [(124, true, true), (124, false, false), (1, true, false)] {
            let command = format!(
                "{} __fixture --exit {code}",
                shell_quote_arg(&test_binary_path().to_string_lossy())
            );
            let result = execute_round(
                RoundCommand {
                    text: &command,
                    stdin: None,
                    codex_driver: codex,
                },
                tmp.path(),
                tmp.path(),
                &BTreeMap::new(),
                1,
                Some(Instant::now() + Duration::from_secs(5)),
            );
            if timed_out {
                assert_eq!(result.unwrap().outcome, super::RoundOutcome::TimedOut);
            } else {
                assert!(result.is_err(), "code={code} codex={codex}");
            }
        }
    }

    #[test]
    fn execute_round_creates_the_round_output_directory_before_shell_redirection() {
        let tmp = tempfile::TempDir::new().unwrap();
        let outputs = tmp.path().join("outputs").join("turn-1");
        let events = outputs.join("events.jsonl");
        let command = format!(
            "printf '%s\\n' '{{\"type\":\"done\"}}' > {}",
            shell_quote_arg(&events.to_string_lossy())
        );

        execute_round(
            RoundCommand {
                text: &command,
                stdin: None,
                codex_driver: false,
            },
            tmp.path(),
            &outputs,
            &BTreeMap::new(),
            1,
            None,
        )
        .unwrap();

        assert_eq!(
            std::fs::read_to_string(events).unwrap(),
            "{\"type\":\"done\"}\n"
        );
    }

    /// A conditional turn whose condition never arose is not a failure: the
    /// script said to deliver it only on a question, and none came. The summary
    /// says the follow-up was not needed rather than reading as a stop.
    #[test]
    fn a_conditional_turn_whose_condition_never_arose_says_it_was_not_needed() {
        for reason in [
            ConversationStopReason::AgentDidNotAsk,
            ConversationStopReason::AgentResponseMismatch,
        ] {
            let summary = TaskOutcome::Stopped {
                before_followup: 2,
                reason: Some(reason),
                cause: None,
            }
            .summary();
            assert!(summary.contains("follow-up 2 not needed"), "{summary}");
            assert!(!summary.contains("stopped"), "{summary}");
        }
    }

    /// A stop with no recorded reason keeps the existing wording, which names a
    /// skipped follow-up as a real stop.
    #[test]
    fn a_stop_without_a_conditional_reason_keeps_the_stopped_wording() {
        let summary = TaskOutcome::Stopped {
            before_followup: 2,
            reason: None,
            cause: None,
        }
        .summary();
        assert_eq!(summary, "stopped before scripted follow-up 2");
    }

    /// A plan-only run completes with no follow-ups and no approval, so a bare
    /// "completed" would hide the one thing it produced. The summary says the
    /// plan was presented and where it landed.
    #[test]
    fn a_plan_only_outcome_says_the_plan_was_presented() {
        let outcome = TaskOutcome::Completed {
            delivered_followups: 0,
            source: TurnSource::Scripted,
            plan_presented_in_round: Some(1),
            plan_approved_in_round: None,
        };
        let summary = outcome.summary();
        assert!(summary.contains("plan presented in round 1"), "{summary}");
        assert!(summary.contains("outputs/plan.md"), "{summary}");
        assert!(!summary.contains("approved"), "{summary}");
    }

    /// A plan-then-act run still reports its approval round, unchanged.
    #[test]
    fn a_plan_then_act_outcome_still_names_the_approval_round() {
        let outcome = TaskOutcome::Completed {
            delivered_followups: 1,
            source: TurnSource::Scripted,
            plan_presented_in_round: Some(1),
            plan_approved_in_round: Some(2),
        };
        let summary = outcome.summary();
        assert!(summary.contains("plan approved in round 2"), "{summary}");
    }

    #[test]
    fn final_text_for_round_returns_the_parser_result() {
        let summary = TranscriptSummary {
            tool_outcomes: Default::default(),
            tool_result_boundaries: Default::default(),
            tool_invocations: Vec::new(),
            events: Vec::new(),
            session_id: Some("session-1".into()),
            total_tokens: None,
            usage: None,
            duration_ms: None,
            final_text: Some("Which timezone?\nPlease include the locale.".into()),
        };
        let assistant = final_text_for_round(1, &summary).unwrap();

        assert_eq!(assistant, "Which timezone?\nPlease include the locale.");
    }
}
