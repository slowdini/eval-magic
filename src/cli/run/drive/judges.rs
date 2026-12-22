//! Runner-driven judge dispatch: the `--judges` half of `eval-magic dispatch`.
//!
//! A judge task is a one-shot dispatch like any other: the harness's
//! `judge_exec_template`, or its `exec_template` when none is declared, with the
//! placeholders bound differently — the judge's own directory instead of a private
//! task env, the copy of the judge prompt in it instead of the task prompt, and a
//! per-task capture directory derived from the response path. What makes a judge a
//! judge is the prompt `grade` wrote, not the command line.
//!
//! Each judge runs from a scratch directory made for its one task (see
//! `judge_dir`), not from the iteration: it holds copies of that task's files and
//! nothing of the other cells. The judge writes `verdict.json` there, and the
//! runner copies it to the task's response path once the process ends.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use serde::Deserialize;

use crate::adapters::descriptor_adapter::DescriptorAdapter;
use crate::adapters::harness::HarnessAdapter;
use crate::cli::run::conversation::render_dispatch_command;
use crate::cli::run::drive::{DispatchEnvelope, check_plan_selection};
use crate::cli::run::eval_selection::selects_eval;
use crate::core::capture_attempt::CaptureAttempt;
use crate::core::{DispatchRole, ShellOutcome, posix_shell, run_in_posix_shell};
use crate::pipeline::record_runs::partial::read_run;

use super::judge_dir::JudgeDir;
use super::{Describe, run_pool};

/// The parts of `judge-tasks.json` a dispatch needs.
#[derive(Debug, Deserialize)]
struct JudgeTasksFile {
    #[serde(default)]
    tasks: Vec<JudgeTask>,
}

#[derive(Debug, Deserialize)]
struct JudgeTask {
    eval_id: String,
    condition: String,
    assertion_id: String,
    #[serde(default)]
    model: Option<String>,
    /// The cell's run record, whose directory holds the files the judge is given. Absent from
    /// a task `grade` wrote before a judge ran from its own directory.
    #[serde(default)]
    run_record_path: Option<String>,
    subject_attempt_id: Option<String>,
    response_path: String,
    dispatch_prompt_path: String,
    #[serde(default)]
    sample_index: Option<u32>,
    #[serde(default)]
    sample_count: Option<u32>,
}

impl JudgeTask {
    fn verify_attempt(&self) -> anyhow::Result<()> {
        if let Some(path) = self.run_record_path.as_deref().map(Path::new)
            && let Some(cell) = path.parent()
        {
            let current = CaptureAttempt::read(cell)?;
            let fresh = match (current, self.subject_attempt_id.as_deref()) {
                (None, None) => true,
                (Some(attempt), Some(expected)) if attempt.attempt_id == expected => {
                    attempt.matches_run(&read_run(path)?)
                }
                _ => false,
            };
            if fresh {
                return Ok(());
            }
        } else if self.subject_attempt_id.is_none() {
            return Ok(());
        }
        anyhow::bail!(
            "{}: judge task belongs to another dispatch attempt. Regenerate judge tasks with eval-magic ingest.",
            self.description()
        );
    }

    fn description(&self) -> String {
        let base = format!("{}:{}:{}", self.eval_id, self.condition, self.assertion_id);
        match (self.sample_index, self.sample_count) {
            (Some(index), Some(count)) => format!("{base}:sample-{index}-of-{count}"),
            _ => base,
        }
    }

    /// A verdict is present once its response file exists and is non-empty —
    /// the same test the shipped recipe applied with `[ -s "$response_path" ]`.
    fn verdict_present(&self) -> bool {
        std::fs::metadata(&self.response_path).is_ok_and(|meta| meta.len() > 0)
    }

    /// This task's private capture directory: the response path minus its
    /// `.json` suffix. Several assertions share one `judge-responses/`
    /// directory, so binding captures there would have each judge overwrite the
    /// previous one's transcript.
    fn capture_dir(&self) -> PathBuf {
        Path::new(&self.response_path).with_extension("")
    }
}

/// One judge dispatch's result, reported under the assertion it graded.
#[derive(Debug)]
struct JudgeReport {
    description: String,
    result: Result<(), String>,
}

impl Describe for JudgeReport {
    fn describe(&self) -> String {
        match &self.result {
            Ok(()) => format!("{}: dispatched", self.description),
            Err(_) => format!("{}: failed", self.description),
        }
    }
}

/// What a judge batch did. The verdict counts drive the exit status: a judge
/// batch is finished only once every verdict is on disk.
#[derive(Debug, Default)]
pub struct JudgeSummary {
    pub total: usize,
    pub present: usize,
    pub dispatched: usize,
    pub skipped: usize,
    pub failures: Vec<String>,
}

impl JudgeSummary {
    /// `N/M verdicts present` — the sentence the shipped recipe printed, kept
    /// word for word so an operator reads the same thing either way.
    pub fn verdict_line(&self) -> String {
        format!("{}/{} verdicts present", self.present, self.total)
    }

    /// Whether every judge task has a verdict and nothing failed on the way.
    pub fn complete(&self) -> bool {
        self.present == self.total && self.failures.is_empty()
    }
}

/// Dispatch every judge task that has no verdict yet, for the evals `--only` /
/// `--skip` select. The totals and the completion check cover that selection.
pub fn command_dispatch_judges(
    iteration_dir: &Path,
    only: Option<&[String]>,
    skip: Option<&[String]>,
    overwrite: bool,
    timeout: Option<Duration>,
    jobs: usize,
) -> anyhow::Result<JudgeSummary> {
    let judge_path = iteration_dir.join("judge-tasks.json");
    let raw = std::fs::read_to_string(&judge_path).with_context(|| {
        format!(
            "failed to read {} — run `eval-magic ingest` to emit judge tasks first",
            judge_path.display()
        )
    })?;
    let file: JudgeTasksFile = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse {}", judge_path.display()))?;

    // A judge runs against the harness the campaign was planned with, so the
    // descriptor comes from the same frozen envelope the eval tasks used.
    let dispatch_path = iteration_dir.join("dispatch.json");
    let envelope = DispatchEnvelope::load(&dispatch_path)?;
    check_plan_selection(&envelope, only, skip)?;

    let selected: Vec<&JudgeTask> = file
        .tasks
        .iter()
        .filter(|task| selects_eval(&task.eval_id, only, skip))
        .collect();
    run_judge_batch(
        iteration_dir,
        &dispatch_path,
        &envelope,
        selected,
        overwrite,
        timeout,
        jobs,
    )
}

/// Dispatch the judge tasks a calibration plan wrote to `tasks_path`, through the
/// harness the iteration in `iteration_dir` was prepared with.
///
/// Plan selection is not checked: the plan holds only the fixtures `--only` /
/// `--skip` kept, and an iteration prepared with `--only` would otherwise reject
/// evals outside its own plan. Every task is selected and none is overwritten,
/// because the plan already removed each verdict whose prompt changed.
pub fn dispatch_calibration_judges(
    iteration_dir: &Path,
    tasks_path: &Path,
    timeout: Option<Duration>,
    jobs: usize,
) -> anyhow::Result<JudgeSummary> {
    let raw = std::fs::read_to_string(tasks_path)
        .with_context(|| format!("failed to read {}", tasks_path.display()))?;
    let file: JudgeTasksFile = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse {}", tasks_path.display()))?;
    let dispatch_path = iteration_dir.join("dispatch.json");
    let envelope = DispatchEnvelope::load(&dispatch_path)?;
    run_judge_batch(
        iteration_dir,
        &dispatch_path,
        &envelope,
        file.tasks.iter().collect(),
        false,
        timeout,
        jobs,
    )
}

/// Dispatch the `selected` tasks that lack a verdict (every one, with
/// `overwrite`) and count what is on disk afterwards.
fn run_judge_batch(
    iteration_dir: &Path,
    dispatch_path: &Path,
    envelope: &DispatchEnvelope,
    selected: Vec<&JudgeTask>,
    overwrite: bool,
    timeout: Option<Duration>,
    jobs: usize,
) -> anyhow::Result<JudgeSummary> {
    // Both fail once, here, rather than identically inside every worker.
    posix_shell().map_err(|message| anyhow::anyhow!("{message}"))?;
    envelope.adapter(dispatch_path)?;

    for task in &selected {
        task.verify_attempt()?;
    }

    let pending: Vec<&JudgeTask> = selected
        .iter()
        .copied()
        .filter(|task| overwrite || !task.verdict_present())
        .collect();
    let mut summary = JudgeSummary {
        total: selected.len(),
        skipped: selected.len() - pending.len(),
        ..JudgeSummary::default()
    };

    let reports = run_pool(jobs, pending.len(), |slot| {
        let task = pending[slot];
        let adapter = envelope.adapter(dispatch_path)?;
        Ok(JudgeReport {
            description: task.description(),
            result: dispatch_judge(&adapter, task, iteration_dir, &envelope.agent_env, timeout),
        })
    })?;

    summary.dispatched = reports.len();
    summary.failures = reports
        .into_iter()
        .filter_map(|report| {
            report
                .result
                .err()
                .map(|reason| format!("{}: {reason}", report.description))
        })
        .collect();
    // Counted from disk rather than from what was dispatched: a judge that ran
    // without writing its verdict has not produced one.
    summary.present = selected
        .iter()
        .filter(|task| task.verdict_present())
        .count();
    Ok(summary)
}

/// Run one judge task through the harness's judge command, from a directory staged for it.
///
/// The directory is removed when this returns, whatever happened. The verdict is copied out
/// after the process ends however it ended: a judge that wrote its verdict and then failed or
/// timed out has still judged.
fn dispatch_judge(
    adapter: &DescriptorAdapter,
    task: &JudgeTask,
    iteration_dir: &Path,
    agent_env: &BTreeMap<String, String>,
    timeout: Option<Duration>,
) -> Result<(), String> {
    task.verify_attempt().map_err(|error| error.to_string())?;
    // Guard arguments are deliberately off: a judge runs outside every guarded
    // task env, and the hook-trust bypass exists only for eval-agent dispatches
    // whose cwd actually contains the vetted guard hook.
    let template = adapter
        .cli_exec_command_for_role(DispatchRole::Judge, task.model.as_deref(), agent_env)
        .ok_or_else(|| "harness declares no dispatch exec command".to_string())?;

    let capture_dir = task.capture_dir();
    std::fs::create_dir_all(&capture_dir)
        .map_err(|error| format!("failed to create {}: {error}", capture_dir.display()))?;

    let judge_dir = JudgeDir::stage(
        iteration_dir,
        &task.response_path,
        &task.dispatch_prompt_path,
        task.run_record_path.as_deref(),
    )?;
    let command = render_dispatch_command(
        &template,
        &judge_dir.path().to_string_lossy(),
        &judge_dir.prompt_path().to_string_lossy(),
        &capture_dir,
    );
    let process = match run_in_posix_shell(&command, judge_dir.path(), agent_env, timeout) {
        Ok(ShellOutcome::Exited(status)) if status.success() => Ok(()),
        Ok(ShellOutcome::Exited(status)) => Err(format!("judge command exited with {status}")),
        Ok(ShellOutcome::TimedOut) => Err("judge command timed out".to_string()),
        Err(message) => Err(message),
    };
    task.verify_attempt().map_err(|error| error.to_string())?;
    let collected = judge_dir.collect_verdict(Path::new(&task.response_path));
    match (process, collected) {
        (Ok(()), collected) => collected,
        (Err(process), Ok(())) => Err(process),
        (Err(process), Err(copy)) => Err(format!("{process}; {copy}")),
    }
}
