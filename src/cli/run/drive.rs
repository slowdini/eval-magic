//! The batch dispatch driver behind `eval-magic dispatch`.
//!
//! `run` prepares a plan; this executes it. One command owns the whole batch —
//! concurrency, per-task failure accounting, and deciding what a rerun may skip
//! — so no operator drives tasks one at a time from a generated recipe.

mod judge_dir;
pub mod judges;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, anyhow};
use serde::Deserialize;

use crate::adapters::descriptor::{InitialSubjectStdin, finalize_descriptor};
use crate::adapters::descriptor_adapter::DescriptorAdapter;
use crate::adapters::harness::HarnessAdapter;
use crate::cli::run::conversation::{DispatchSettings, TaskOutcome, cause_label, run_task};
use crate::cli::run::dispatch::DispatchTask;
use crate::cli::run::eval_selection::{selects_eval, validate_eval_selection};
use crate::core::{ConversationStopReason, posix_shell, validate_agent_environment_entry};

/// The run-time half of `dispatch.json`: everything the driver needs to execute
/// a task, frozen at plan time so a dispatch is reproducible from the workspace
/// alone.
#[derive(Debug, Deserialize)]
pub struct DispatchEnvelope {
    #[serde(default)]
    pub guard: bool,
    #[serde(default)]
    pub codex_git_writes: bool,
    #[serde(default)]
    pub agent_model: Option<String>,
    #[serde(default)]
    pub responder_model: Option<String>,
    #[serde(default)]
    pub agent_env: BTreeMap<String, String>,
    pub harness_descriptor: serde_json::Value,
    pub tasks: Vec<DispatchTask>,
}

impl DispatchEnvelope {
    /// Read and validate a plan. The `agent_env` check happens here rather than
    /// per task so a malformed environment fails before anything is dispatched.
    pub fn load(dispatch_path: &Path) -> anyhow::Result<Self> {
        let raw = fs::read_to_string(dispatch_path)
            .with_context(|| format!("failed to read {}", dispatch_path.display()))?;
        let envelope: Self = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse {}", dispatch_path.display()))?;
        for (name, value) in &envelope.agent_env {
            validate_agent_environment_entry(name, value).map_err(|message| {
                anyhow!(
                    "invalid agent_env in {}: {message}",
                    dispatch_path.display()
                )
            })?;
        }
        Ok(envelope)
    }

    /// Build an adapter over the frozen descriptor. Each dispatch worker calls
    /// this for itself: the adapter is cheap to build from a value both threads
    /// only read, which keeps the pool from having to share one.
    pub fn adapter(&self, dispatch_path: &Path) -> anyhow::Result<DescriptorAdapter> {
        let descriptor = finalize_descriptor(
            &self.harness_descriptor,
            &format!("{}#harness_descriptor", dispatch_path.display()),
        )?;
        Ok(DescriptorAdapter::from_descriptor(descriptor))
    }
}

/// What one task did, paired with the identity to report it under. Every task
/// produces one of these, including the ones that failed, which is what lets a
/// batch finish rather than abort on the first bad dispatch.
#[derive(Debug)]
pub struct TaskReport {
    pub description: String,
    pub result: Result<TaskOutcome, String>,
    /// Cleanup the task could not do, already prefixed with its description.
    pub warnings: Vec<String>,
}

/// The tally a dispatch prints when it finishes, in task order.
#[derive(Debug, Default)]
pub struct DispatchSummary {
    pub reports: Vec<TaskReport>,
}

impl DispatchSummary {
    fn count(&self, matching: impl Fn(&TaskOutcome) -> bool) -> usize {
        self.reports
            .iter()
            .filter(|report| report.result.as_ref().is_ok_and(&matching))
            .count()
    }

    pub fn completed(&self) -> usize {
        self.count(|outcome| matches!(outcome, TaskOutcome::Completed { .. }))
    }

    pub fn stopped(&self) -> usize {
        self.count(|outcome| matches!(outcome, TaskOutcome::Stopped { .. }))
    }

    pub fn skipped(&self) -> usize {
        self.count(|outcome| matches!(outcome, TaskOutcome::SkippedExisting))
    }

    pub fn timed_out(&self) -> usize {
        self.count(|outcome| matches!(outcome, TaskOutcome::TimedOut { .. }))
    }

    pub fn failed(&self) -> usize {
        self.reports
            .iter()
            .filter(|report| report.result.is_err())
            .count()
    }

    /// Warnings naming every task whose result needs a second look. A scripted
    /// gate stop is not one: the script said what to do and the run did it.
    ///
    /// A responder stop is. Nothing failed and nothing needs rerunning, but the
    /// conversation ended with the task unfinished, so the record it leaves is
    /// weaker evidence than a completed run and must not be read as one.
    pub fn warnings(&self) -> Vec<String> {
        let outcomes = self
            .reports
            .iter()
            .filter_map(|report| match &report.result {
                Err(reason) => Some(format!("{} failed: {reason}", report.description)),
                Ok(TaskOutcome::TimedOut { round }) => Some(format!(
                    "{} timed out in round {round}; its environment holds whatever the \
                     agent finished before the deadline",
                    report.description
                )),
                Ok(TaskOutcome::Stopped {
                    reason: Some(ConversationStopReason::ResponderCannotAnswer),
                    cause,
                    ..
                }) => Some(format!(
                    "{} stopped: the responder could not answer the agent's question ({}), so the \
                     run ended mid-task. Read the last assistant message under its outputs before \
                     trusting this data point.",
                    report.description,
                    cause_label(*cause)
                )),
                Ok(TaskOutcome::Stopped {
                    reason: Some(ConversationStopReason::MaxTurnsReached),
                    ..
                }) => Some(format!(
                    "{} stopped at the responder's max_turns bound with the agent still asking, \
                     so the run ended mid-task. Raise max_turns or read the transcript before \
                     trusting this data point.",
                    report.description
                )),
                Ok(TaskOutcome::Stopped {
                    reason: Some(ConversationStopReason::PlanNotPresented),
                    ..
                }) => Some(format!(
                    "{} stopped in plan mode without presenting a plan, so the run never reached \
                     implementation. Read the planning-phase transcript under its outputs before \
                     trusting this data point.",
                    report.description
                )),
                Ok(_) => None,
            });
        let cleanup = self
            .reports
            .iter()
            .flat_map(|report| report.warnings.clone());
        outcomes.chain(cleanup).collect()
    }

    /// Tasks that produced no usable result. Drives the exit status: a script
    /// has to be able to tell a clean batch from one that needs a rerun.
    pub fn unusable(&self) -> usize {
        self.failed() + self.timed_out()
    }

    /// The headline tally line.
    pub fn tally(&self) -> String {
        format!(
            "{} completed, {} stopped, {} timed out, {} failed, {} skipped",
            self.completed(),
            self.stopped(),
            self.timed_out(),
            self.failed(),
            self.skipped()
        )
    }
}

/// Execute every task in `dispatch_path`, or just the selected indices and evals.
pub fn command_dispatch(
    dispatch_path: &Path,
    task_indices: &[usize],
    only: Option<&[String]>,
    skip: Option<&[String]>,
    overwrite: bool,
    timeout: Option<Duration>,
    jobs: usize,
) -> anyhow::Result<DispatchSummary> {
    let envelope = DispatchEnvelope::load(dispatch_path)?;
    let iteration_dir = dispatch_path
        .parent()
        .context("dispatch plan has no parent directory")?;
    check_plan_selection(&envelope, only, skip)?;
    let selected = select_tasks(&envelope, task_indices, only, skip)?;
    // Fail before spawning anything if this host has no shell, and warm the
    // process-wide cache so workers only ever read it.
    posix_shell().map_err(|message| anyhow!("{message}"))?;
    // Every worker builds its own adapter, so a bad descriptor must fail once,
    // here, rather than identically in each thread.
    let adapter = envelope.adapter(dispatch_path)?;
    // A frozen task can be edited after run. Check all selected scripted
    // switches before starting even the first session.
    for task in selected.iter().map(|&i| &envelope.tasks[i]) {
        let mut plans = task
            .turns
            .iter()
            .flatten()
            .filter(|turn| turn.mode.is_some());
        if plans.next().is_some() {
            anyhow::ensure!(
                plans.next().is_none()
                    && task.plan_mode.is_off()
                    && task.plan_source.is_none()
                    && task.interaction.is_some()
                    && task.responder.is_none()
                    && adapter.supports_scripted_plan(),
                "eval '{}': a single scripted Plan turn requires interactive Codex, a Default start and no plan_source or responder",
                task.eval_id
            );
        }
    }
    if envelope.codex_git_writes || envelope.tasks.iter().any(|t| t.codex_git_dir.is_some()) {
        super::codex_git::check_plan(&envelope)?;
    }
    if envelope.tasks.iter().any(|t| {
        t.codex_git_dir
            .as_ref()
            .is_some_and(|c| c.app_server().is_some())
    }) {
        eprintln!(
            "⚠ Codex app-server checks the private Git profile and runner hook before each prompt. Verify a disposable commit and guard denial on this host before scoring. See `eval-magic docs isolation`."
        );
    } else if envelope.guard
        && adapter.descriptor().label == "codex"
        && selected
            .iter()
            .any(|&i| envelope.tasks[i].interaction.is_none())
    {
        eprintln!(
            "⚠ This Codex plan was prepared with the write guard. Hook loading and enforcement are unverified. An empty guard denial log is inconclusive. See `eval-magic docs guard`."
        );
    }

    println!(
        "Subject prompt delivery: {}",
        InitialSubjectStdin::delivery_label(adapter.initial_subject_stdin())
    );
    let reports = run_pool(jobs, selected.len(), |slot| {
        let adapter = envelope.adapter(dispatch_path)?;
        let task = &envelope.tasks[selected[slot]];
        let run = run_task(
            &adapter,
            task,
            &DispatchSettings {
                iteration_dir,
                guard: envelope.guard,
                agent_model: envelope.agent_model.as_deref(),
                responder_model: envelope.responder_model.as_deref(),
                agent_env: &envelope.agent_env,
            },
            overwrite,
            timeout,
        );
        // A failed task is data about the campaign, not a reason to abandon the
        // rest of it. `{:#}` keeps anyhow's context chain in the reported reason.
        let result = run.result.map_err(|error| format!("{error:#}"));
        Ok(TaskReport {
            description: task.agent_description.clone(),
            result,
            warnings: run.warnings,
        })
    })?;
    Ok(DispatchSummary { reports })
}

/// Run `total` units of work across at most `jobs` threads, returning what each
/// produced in slot order — which worker finished first is not something a
/// report should depend on.
///
/// `work` is called once per slot and may run on any thread. An `Err` from it
/// aborts the batch: it means the runner itself could not proceed (a bad
/// descriptor, an unreachable shell), as distinct from a task that failed,
/// which `work` reports inside its own return value.
pub(crate) fn run_pool<T, F>(jobs: usize, total: usize, work: F) -> anyhow::Result<Vec<T>>
where
    T: Send + Describe,
    F: Fn(usize) -> anyhow::Result<T> + Sync,
{
    let cursor = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let slots: Mutex<Vec<Option<T>>> = Mutex::new((0..total).map(|_| None).collect());

    std::thread::scope(|scope| -> anyhow::Result<()> {
        // Never more threads than there is work for them to do.
        let workers: Vec<_> = (0..jobs.min(total).max(1))
            .map(|_| {
                let (cursor, done, slots, work) = (&cursor, &done, &slots, &work);
                scope.spawn(move || -> anyhow::Result<()> {
                    loop {
                        let slot = cursor.fetch_add(1, Ordering::Relaxed);
                        if slot >= total {
                            return Ok(());
                        }
                        let produced = work(slot)?;
                        // One lock covers the progress line and the slot write,
                        // so concurrent workers cannot interleave mid-line.
                        let mut slots = slots.lock().expect("dispatch pool lock");
                        let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
                        println!("[{finished}/{total}] {}", produced.describe());
                        slots[slot] = Some(produced);
                    }
                })
            })
            .collect();
        // Joined explicitly: dropping the handles would discard a worker's
        // error, leaving a short batch that looks like a successful one.
        for worker in workers {
            worker
                .join()
                .map_err(|_| anyhow!("a dispatch worker panicked"))??;
        }
        Ok(())
    })?;

    Ok(slots
        .into_inner()
        .expect("dispatch pool lock")
        .into_iter()
        .flatten()
        .collect())
}

/// The one-line progress text a pooled unit of work reports when it finishes.
pub(crate) trait Describe {
    fn describe(&self) -> String;
}

impl Describe for TaskReport {
    fn describe(&self) -> String {
        match &self.result {
            Ok(outcome) => format!("{}: {}", self.description, outcome.summary()),
            // The reason follows as a ⚠ line, so this stays scannable.
            Err(_) => format!("{}: failed", self.description),
        }
    }
}

/// Validate `--only` / `--skip` against the evals the plan names. The plan is
/// the reference rather than the judge tasks, so an eval with no judge tasks
/// (every assertion code-checked) is still a valid id.
pub(crate) fn check_plan_selection(
    envelope: &DispatchEnvelope,
    only: Option<&[String]>,
    skip: Option<&[String]>,
) -> anyhow::Result<()> {
    let mut available: Vec<&str> = Vec::new();
    for task in &envelope.tasks {
        if !available.contains(&task.eval_id.as_str()) {
            available.push(task.eval_id.as_str());
        }
    }
    validate_eval_selection(&available, only, skip).map_err(|error| anyhow!("{error}"))
}

/// The task indices to run: every task by default, or exactly those requested,
/// then narrowed to the selected evals. An out-of-range index is an error before
/// anything is dispatched, so a typo cannot half-run a batch.
fn select_tasks(
    envelope: &DispatchEnvelope,
    requested: &[usize],
    only: Option<&[String]>,
    skip: Option<&[String]>,
) -> anyhow::Result<Vec<usize>> {
    let total = envelope.tasks.len();
    let indices: Vec<usize> = if requested.is_empty() {
        (0..total).collect()
    } else {
        for index in requested {
            anyhow::ensure!(
                *index < total,
                "--task-index {index} is out of range for {total} task(s)"
            );
        }
        requested.to_vec()
    };
    Ok(indices
        .into_iter()
        .filter(|&index| selects_eval(&envelope.tasks[index].eval_id, only, skip))
        .collect())
}
