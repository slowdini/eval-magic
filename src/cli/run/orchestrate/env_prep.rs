//! The environment preparation phase: what the suite declared, done once in each task
//! environment between the baseline commit and dispatch.
//!
//! An eval can declare a `setup`, which prepares the project (for example installs its
//! dependencies), a `starting_state`, which puts the environment on a branch with files left
//! uncommitted, and a `baseline_check`, which asks whether the project's own check is already
//! red before the agent starts. They happen in that order, as [`steps`]. The phase runs
//! `eval-magic run`'s own processes, not the agent's tool calls, so it runs outside the write
//! guard. A failing `baseline_check` is recorded and reported as a warning. A failing `setup` or
//! `starting_state` stops `run` before anything is dispatched, because every task would start on
//! an environment the suite did not intend. So does a failing Git step of the phase, because a
//! wrongly baselined environment would mis-measure silently.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;

use super::super::RunError;
use super::super::overlays::starting_state_file_pairs;
use super::Resolved;
use super::envs::EnvTarget;
use super::git::{reassert_runner_git_config, remove_reflogs};
use super::start_state::{apply_starting_state, capture_baseline_ref};
use crate::core::{
    CapturedRun, EnvCommand, Eval, IsolatedGit, RunContext, ShellOutcome, StartingState,
    run_captured_in_posix_shell,
};
use crate::sandbox::install::GUARD_TTL;
use crate::validation::{SchemaName, validate_against_schema};

/// The record, relative to the iteration directory.
const RECORD_FILE: &str = "env-prep.json";
/// Directory of per-command logs, relative to the iteration directory.
const LOG_DIR: &str = "env-prep";
/// Variable naming the absolute path of the skill's `evals/` directory for a command.
const EVALS_DIR_VARIABLE: &str = "EVAL_MAGIC_EVALS_DIR";
/// Bytes of each stream a log keeps; the last ones win.
const LOG_STREAM_CAP: usize = 262_144;
/// Headings of a log's sections, as [`render_log`] writes them and [`log_tail`] skips them.
const ERROR_HEADING: &str = "--- error ---";
const STDOUT_HEADING: &str = "--- stdout ---";
const STDERR_HEADING: &str = "--- stderr ---";

/// What the phase did, for the caller to print.
#[derive(Debug, Default)]
pub(super) struct EnvPrepOutcome {
    /// One warning per failing arm, then one per eval whose arms disagree. The library layer
    /// never prints; `post_build` writes each with the `⚠ ` prefix.
    pub warnings: Vec<String>,
}

/// A kind of command an eval can declare, and how its output is named.
struct Slot {
    /// The field name, as the author and the warnings spell it.
    label: &'static str,
    /// Spelled into the log file name.
    log_suffix: &'static str,
}

static SETUP: Slot = Slot {
    label: "setup",
    log_suffix: "setup",
};

static BASELINE_CHECK: Slot = Slot {
    label: "baseline_check",
    log_suffix: "baseline-check",
};

/// Lines of a failed `setup`'s log that its error repeats.
const SETUP_TAIL_LINES: usize = 10;

#[derive(Debug, Serialize)]
struct EnvPrepRecord {
    generated: String,
    iteration: u32,
    envs: Vec<EnvPrepEnv>,
}

#[derive(Debug, Serialize)]
struct EnvPrepEnv {
    eval_id: String,
    condition: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    setup: Option<CommandRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    starting_state: Option<StartingStateRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline_check: Option<CommandRecord>,
}

/// What an environment was put into, as the eval declared it.
#[derive(Debug, Serialize)]
struct StartingStateRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    uncommitted_files: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
struct CommandRecord {
    command: String,
    timeout_seconds: u64,
    /// Always serialized: null for a timeout, a signal or a start failure.
    exit_code: Option<i32>,
    timed_out: bool,
    passed: bool,
    duration_ms: u64,
    /// Relative to the iteration directory, `/`-separated.
    log: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// One thing the phase does in an environment.
enum Step<'a> {
    /// A shell command the eval declared, and the slot that names it.
    Command(&'static Slot, &'a EnvCommand),
    /// Putting the environment into the git state the eval declared. Done by `eval-magic`
    /// itself, not by a shell, so it has no timeout and no log.
    StartingState(&'a StartingState),
}

/// Everything `eval` declares for its environments, in the order it happens: `setup`, then the
/// `starting_state`, then `baseline_check`. `setup` goes first because it may install or
/// generate files, and it must not be able to overwrite the declared ones. The check goes last
/// because it should see the environment as the agent will find it.
fn steps(eval: &Eval) -> Vec<Step<'_>> {
    let mut steps = Vec::new();
    if let Some(command) = &eval.setup {
        steps.push(Step::Command(&SETUP, command));
    }
    if let Some(state) = &eval.starting_state {
        steps.push(Step::StartingState(state));
    }
    if let Some(command) = &eval.baseline_check {
        steps.push(Step::Command(&BASELINE_CHECK, command));
    }
    steps
}

/// The commands among [`steps`], with the slot that names each. Only a command has a timeout, so
/// only commands extend the guard lifetime.
fn declared_commands(eval: &Eval) -> Vec<(&'static Slot, &EnvCommand)> {
    steps(eval)
        .into_iter()
        .filter_map(|step| match step {
            Step::Command(slot, command) => Some((slot, command)),
            Step::StartingState(_) => None,
        })
        .collect()
}

/// The eval an environment belongs to. An environment holds exactly one.
pub(super) fn eval_for<'a>(r: &'a Resolved, target: &EnvTarget) -> Result<&'a Eval, RunError> {
    let [eval_id] = target.eval_ids.as_slice() else {
        return Err(RunError::msg(format!(
            "private task environment must contain exactly one eval, found: {}",
            target.eval_ids.join(", ")
        )));
    };
    r.selected_evals
        .iter()
        .find(|eval| &eval.id == eval_id)
        .ok_or_else(|| RunError::msg(format!("eval '{eval_id}' is not among the selected evals")))
}

fn condition_of(target: &EnvTarget) -> &'static str {
    target.conditions.first().map_or("", |(name, _)| name)
}

/// How long the write guard must stay armed so it outlives preparation.
///
/// The guard marker expires, and an expired marker disarms the guard. Preparation sits between
/// installing it and dispatching, so the lifetime grows by every declared command's timeout. That
/// bounds what preparation uses up, give or take the seconds a timed-out command takes to stop.
/// `None` when nothing is declared, which keeps the default lifetime. The marker is a tracked file
/// in the baseline, so it is extended at install rather than rewritten after the phase.
pub(super) fn guard_ttl(r: &Resolved, targets: &[EnvTarget]) -> Option<Duration> {
    let evals: Vec<&Eval> = targets
        .iter()
        .filter_map(|target| eval_for(r, target).ok())
        .collect();
    ttl_for(&evals)
}

fn ttl_for(evals: &[&Eval]) -> Option<Duration> {
    let budget: Vec<Duration> = evals
        .iter()
        .flat_map(|eval| declared_commands(eval))
        .map(|(_, command)| command.timeout())
        .collect();
    (!budget.is_empty()).then(|| GUARD_TTL + budget.iter().sum::<Duration>())
}

/// Do every declared step once in each environment that declares one, then fix up the
/// environment's Git state and baseline ref.
///
/// Environments run one at a time, in `targets` order. Per environment the order is: its
/// [`steps`] (`setup`, then `starting_state`, then `baseline_check`), `reassert_runner_git_config`
/// (a project's `prepare` script can re-enable its hooks), `capture_baseline_ref` (what the steps
/// left behind is the start state, not the agent's change; the files a `starting_state` declared
/// are forced into it), then `remove_reflogs` (a command or the branch switch can write reflog
/// entries). A stale record from an earlier build of this iteration is deleted first, whether or
/// not anything is declared.
///
/// A `setup` that fails stops the phase there: no later step or Git step runs in that
/// environment, and no later environment starts. The record, holding every environment prepared
/// so far plus the failing one, is written before the error is returned. A `starting_state` that
/// cannot be applied stops it the same way but writes no record, as a failing Git step does: the
/// environment was not put into what the eval declared, and there is no command output to keep.
pub(super) fn prepare_environments(
    ctx: &RunContext,
    r: &Resolved,
    targets: &[EnvTarget],
    staged: &super::Staged,
) -> Result<EnvPrepOutcome, RunError> {
    remove_stale_record(&r.iteration_dir)?;

    let mut declared = Vec::new();
    for target in targets {
        let eval = eval_for(r, target)?;
        let steps = steps(eval);
        if !steps.is_empty() {
            declared.push((target, eval, steps));
        }
    }
    if declared.is_empty() {
        return Ok(EnvPrepOutcome::default());
    }

    let evals_dir = std::path::absolute(&ctx.evals_dir)?
        .to_string_lossy()
        .into_owned();
    let git = IsolatedGit::new().map_err(RunError::msg)?;
    let total = declared.len();
    let mut envs = Vec::with_capacity(total);
    for (index, (target, eval, steps)) in declared.into_iter().enumerate() {
        let condition = condition_of(target);
        let at = place(&eval.id, condition, target.run_index);
        let mut entry = EnvPrepEnv {
            eval_id: eval.id.clone(),
            condition: condition.to_string(),
            run_index: target.run_index,
            setup: None,
            starting_state: None,
            baseline_check: None,
        };
        let mut declared_files = Vec::new();
        for step in steps {
            match step {
                Step::Command(slot, command) => {
                    println!(
                        "  env prep ({}/{total}): {} `{}` in {at}",
                        index + 1,
                        slot.label,
                        command.command,
                    );
                    let record = run_command(
                        slot,
                        command,
                        target,
                        &eval.id,
                        &evals_dir,
                        &r.iteration_dir,
                    )?;
                    if std::ptr::eq(slot, &SETUP) && !record.passed {
                        let log_path = r.iteration_dir.join(&record.log);
                        let message = setup_failure_message(
                            &command.command,
                            &at,
                            &failure_reason(&record),
                            &log_tail(&log_path, SETUP_TAIL_LINES),
                            &log_path,
                            r.iteration,
                        );
                        store(&mut entry, slot, record);
                        envs.push(entry);
                        write_record(r, envs)?;
                        return Err(RunError::msg(message));
                    }
                    store(&mut entry, slot, record);
                    staged.check_private_git(&target.root)?;
                }
                Step::StartingState(state) => {
                    let copies = starting_state_file_pairs(eval, &ctx.evals_dir)
                        .map_err(|error| error.to_string())
                        .and_then(|copies| {
                            apply_starting_state(
                                &target.root,
                                &git,
                                state.branch.as_deref(),
                                &copies,
                            )
                            .map(|()| copies)
                        })
                        .map_err(|error| {
                            RunError::msg(starting_state_failure_message(&at, &error, r.iteration))
                        })?;
                    declared_files = copies
                        .into_iter()
                        .map(|(destination, _)| destination)
                        .collect();
                    entry.starting_state = Some(StartingStateRecord {
                        branch: state.branch.clone(),
                        uncommitted_files: state.uncommitted_files.clone(),
                    });
                }
            }
        }
        record_start_state(target, &git, &declared_files)?;
        envs.push(entry);
    }

    let warnings = baseline_check_warnings(&envs, &r.iteration_dir);
    write_record(r, envs)?;
    Ok(EnvPrepOutcome { warnings })
}

/// Validate the record against its schema and write it to the iteration directory.
fn write_record(r: &Resolved, envs: Vec<EnvPrepEnv>) -> Result<(), RunError> {
    let record = EnvPrepRecord {
        generated: crate::pipeline::io::now_iso8601(),
        iteration: r.iteration,
        envs,
    };
    let path = r.iteration_dir.join(RECORD_FILE);
    validate_against_schema::<serde_json::Value>(
        SchemaName::EnvPrep,
        &serde_json::to_value(&record)?,
        &path.to_string_lossy(),
    )?;
    crate::core::fs::write_json(&path, &record)?;
    Ok(())
}

/// Keep the record field a slot owns in step with its slot.
fn store(entry: &mut EnvPrepEnv, slot: &Slot, record: CommandRecord) {
    if std::ptr::eq(slot, &SETUP) {
        entry.setup = Some(record);
    } else if std::ptr::eq(slot, &BASELINE_CHECK) {
        entry.baseline_check = Some(record);
    }
}

/// "eval '<id>', <condition>[, run <k>]": where a command ran, as the progress line and the
/// errors spell it.
fn place(eval_id: &str, condition: &str, run_index: Option<u32>) -> String {
    let run = run_index
        .map(|run| format!(", run {run}"))
        .unwrap_or_default();
    format!("eval '{eval_id}', {condition}{run}")
}

/// The last `max_lines` lines a command printed, read back from its log: stdout, then stderr,
/// without the log's section headings or blank lines. Empty when the command printed nothing,
/// never started (its `error` section is not output), or the log cannot be read.
fn log_tail(path: &Path, max_lines: usize) -> String {
    let Ok(text) = fs::read_to_string(path) else {
        return String::new();
    };
    let printed: Vec<&str> = text
        .lines()
        .skip_while(|line| *line != STDOUT_HEADING)
        .filter(|line| *line != STDOUT_HEADING && *line != STDERR_HEADING)
        .filter(|line| !line.trim().is_empty())
        .collect();
    printed[printed.len().saturating_sub(max_lines)..].join("\n")
}

/// The error that stops `run` when a `setup` fails: the command, where it ran and why it
/// failed, the end of its output, where the rest is, and how to run the iteration again.
fn setup_failure_message(
    command: &str,
    place: &str,
    reason: &str,
    tail: &str,
    log_path: &Path,
    iteration: u32,
) -> String {
    let mut message = format!("setup `{command}` failed in {place}: {reason}");
    if !tail.is_empty() {
        message.push_str("\n  last output:");
        for line in tail.lines() {
            message.push_str(&format!("\n    {line}"));
        }
    }
    message.push_str(&format!("\n  full log: {}", log_path.display()));
    message.push_str(&rerun_hint(iteration, "the setup command"));
    message
}

/// The error that stops `run` when a `starting_state` cannot be applied (a branch name the
/// environment already has, a source that has gone): where it failed, why, and how to run the
/// iteration again.
fn starting_state_failure_message(place: &str, error: &str, iteration: u32) -> String {
    format!(
        "could not apply starting_state in {place}: {error}{}",
        rerun_hint(iteration, "the starting_state")
    )
}

/// The last line of an error that leaves the iteration built but not dispatched: `fix` names what
/// the author corrects before running it again.
fn rerun_hint(iteration: u32, fix: &str) -> String {
    format!(
        "\n  iteration-{iteration} is incomplete: fix {fix}, then rerun with --iteration \
         {iteration}"
    )
}

/// The Git work that follows an environment's steps. `declared_files` are the destinations of the
/// eval's `uncommitted_files`, which the start-state snapshot must hold even where the codebase
/// ignores them.
fn record_start_state(
    target: &EnvTarget,
    git: &IsolatedGit,
    declared_files: &[String],
) -> Result<(), RunError> {
    let failed = |error: String| {
        RunError::msg(format!(
            "could not record the start state of {}: {error}",
            target.root.display()
        ))
    };
    reassert_runner_git_config(&target.root, git).map_err(failed)?;
    capture_baseline_ref(&target.root, declared_files).map_err(failed)?;
    remove_reflogs(&target.root).map_err(failed)
}

/// Delete a record and logs left by an earlier build of the same iteration, so an explicit
/// rebuild cannot leave an old record beside new environments.
fn remove_stale_record(iteration_dir: &Path) -> Result<(), RunError> {
    for result in [
        fs::remove_file(iteration_dir.join(RECORD_FILE)),
        fs::remove_dir_all(iteration_dir.join(LOG_DIR)),
    ] {
        match result {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Run one command in the environment root and write its log.
///
/// The process environment is inherited, plus `EVAL_MAGIC_EVALS_DIR`. A command that cannot be
/// started is a record with an `error`, not a failure of the run.
fn run_command(
    slot: &Slot,
    command: &EnvCommand,
    target: &EnvTarget,
    eval_id: &str,
    evals_dir: &str,
    iteration_dir: &Path,
) -> Result<CommandRecord, RunError> {
    let env = BTreeMap::from([(EVALS_DIR_VARIABLE.to_string(), evals_dir.to_string())]);
    let started = Instant::now();
    let result = run_captured_in_posix_shell(
        &command.command,
        &target.root,
        &env,
        Some(command.timeout()),
    );
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

    let (exit_code, timed_out, error, stdout, stderr) = match result {
        Err(message) => (None, false, Some(message), Vec::new(), Vec::new()),
        Ok(CapturedRun {
            outcome: ShellOutcome::Exited(status),
            stdout,
            stderr,
        }) => (status.code(), false, None, stdout, stderr),
        Ok(CapturedRun {
            outcome: ShellOutcome::TimedOut,
            stdout,
            stderr,
        }) => (None, true, None, stdout, stderr),
    };

    let name = log_name(eval_id, condition_of(target), target.run_index, slot);
    fs::create_dir_all(iteration_dir.join(LOG_DIR))?;
    fs::write(
        iteration_dir.join(LOG_DIR).join(&name),
        render_log(error.as_deref(), &stdout, &stderr),
    )?;

    Ok(CommandRecord {
        command: command.command.clone(),
        timeout_seconds: command.timeout().as_secs(),
        exit_code,
        timed_out,
        passed: exit_code == Some(0) && !timed_out,
        duration_ms,
        log: format!("{LOG_DIR}/{name}"),
        error,
    })
}

fn log_name(eval_id: &str, condition: &str, run_index: Option<u32>, slot: &Slot) -> String {
    let run = run_index
        .map(|run| format!("-run-{run}"))
        .unwrap_or_default();
    format!("{eval_id}-{condition}{run}-{}.log", slot.log_suffix)
}

/// The log body: an `error` section when the command could not start, then both streams.
fn render_log(error: Option<&str>, stdout: &[u8], stderr: &[u8]) -> String {
    let mut log = String::new();
    if let Some(error) = error {
        log.push_str(&format!("{ERROR_HEADING}\n{error}\n"));
    }
    log.push_str(&format!(
        "{STDOUT_HEADING}\n{}\n{STDERR_HEADING}\n{}\n",
        capped(stdout),
        capped(stderr)
    ));
    log
}

/// A stream as lossy UTF-8, keeping only its last [`LOG_STREAM_CAP`] bytes under a notice.
fn capped(bytes: &[u8]) -> String {
    if bytes.len() <= LOG_STREAM_CAP {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    format!(
        "[eval-magic] showing the last {LOG_STREAM_CAP} of {} bytes\n{}",
        bytes.len(),
        String::from_utf8_lossy(&bytes[bytes.len() - LOG_STREAM_CAP..])
    )
}

/// Why a command did not pass, in the words of the warning.
fn failure_reason(record: &CommandRecord) -> String {
    if let Some(error) = &record.error {
        format!("could not be run: {error}")
    } else if record.timed_out {
        format!("timed out after {}s", record.timeout_seconds)
    } else if let Some(code) = record.exit_code {
        format!("exit code {code}")
    } else {
        "terminated by a signal".to_string()
    }
}

/// One `(eval, condition)` and the `baseline_check` runs behind it.
struct Cell<'a> {
    eval_id: &'a str,
    condition: &'a str,
    runs: Vec<&'a CommandRecord>,
}

impl Cell<'_> {
    fn all_passed(&self) -> bool {
        self.runs.iter().all(|run| run.passed)
    }

    fn all_failed(&self) -> bool {
        self.runs.iter().all(|run| !run.passed)
    }
}

/// The warnings for a set of `baseline_check` records, in cell order: one per failing
/// `(eval, condition)`, then one per eval whose arms disagree.
///
/// A mix of passing and failing runs inside one condition is flakiness, not asymmetry, so only
/// a condition that passed in every run set against one that failed in every run counts.
fn baseline_check_warnings(envs: &[EnvPrepEnv], iteration_dir: &Path) -> Vec<String> {
    let mut cells: Vec<Cell> = Vec::new();
    for env in envs {
        let Some(record) = &env.baseline_check else {
            continue;
        };
        match cells
            .iter_mut()
            .find(|cell| cell.eval_id == env.eval_id && cell.condition == env.condition)
        {
            Some(cell) => cell.runs.push(record),
            None => cells.push(Cell {
                eval_id: &env.eval_id,
                condition: &env.condition,
                runs: vec![record],
            }),
        }
    }

    let mut warnings = Vec::new();
    for cell in &cells {
        let failing: Vec<&&CommandRecord> = cell.runs.iter().filter(|run| !run.passed).collect();
        let Some(first) = failing.first() else {
            continue;
        };
        let runs = if cell.runs.len() > 1 {
            format!(" ({} of {} runs)", failing.len(), cell.runs.len())
        } else {
            String::new()
        };
        warnings.push(format!(
            "{} `{}` failed in eval '{}', {}{runs}: {}. The environment does not pass the \
             project's own check before the agent starts. Output: {}",
            BASELINE_CHECK.label,
            first.command,
            cell.eval_id,
            cell.condition,
            failure_reason(first),
            iteration_dir.join(&first.log).display()
        ));
    }

    let mut evals: Vec<&str> = Vec::new();
    for cell in &cells {
        if !evals.contains(&cell.eval_id) {
            evals.push(cell.eval_id);
        }
    }
    for eval_id in evals {
        let arms: Vec<&Cell> = cells
            .iter()
            .filter(|cell| cell.eval_id == eval_id)
            .collect();
        let [first, second] = arms.as_slice() else {
            continue;
        };
        let (passing, failing) = if first.all_passed() && second.all_failed() {
            (first, second)
        } else if second.all_passed() && first.all_failed() {
            (second, first)
        } else {
            continue;
        };
        warnings.push(format!(
            "{} `{}` passes in eval '{eval_id}', {} but fails in {}: something that exists in \
             only one arm (for example the staged skill) is visible to the project's own \
             tooling, so only the {} arm starts red and the comparison is biased. See \
             `eval-magic docs codebase`.",
            BASELINE_CHECK.label,
            failing.runs[0].command,
            passing.condition,
            failing.condition,
            failing.condition
        ));
    }
    warnings
}

#[cfg(test)]
#[path = "env_prep_tests.rs"]
mod tests;
