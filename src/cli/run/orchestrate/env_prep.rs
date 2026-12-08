//! The environment preparation phase: commands the suite declared, run once in each task
//! environment between the baseline commit and dispatch.
//!
//! An eval can declare a `setup`, which prepares the project (for example installs its
//! dependencies), and a `baseline_check`, which asks whether the project's own check is already
//! red before the agent starts. `setup` runs first. The phase runs `eval-magic run`'s own
//! processes, not the agent's tool calls, so it runs outside the write guard. A failing
//! `baseline_check` is recorded and reported as a warning. A failing `setup` stops `run` before
//! anything is dispatched, because every task would start on an environment the suite did not
//! intend. So does a failing Git step of the phase, because a wrongly baselined environment
//! would mis-measure silently.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;

use super::super::RunError;
use super::Resolved;
use super::envs::EnvTarget;
use super::git::{reassert_runner_git_config, remove_reflogs};
use super::start_state::capture_baseline_ref;
use crate::core::{
    CapturedRun, EnvCommand, Eval, IsolatedGit, RunContext, ShellOutcome,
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
    baseline_check: Option<CommandRecord>,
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

/// Every command `eval` declares, in the order they run, with the slot that names each.
fn declared_commands(eval: &Eval) -> Vec<(&'static Slot, &EnvCommand)> {
    [
        (&SETUP, &eval.setup),
        (&BASELINE_CHECK, &eval.baseline_check),
    ]
    .into_iter()
    .filter_map(|(slot, command)| command.as_ref().map(|command| (slot, command)))
    .collect()
}

/// The eval an environment belongs to. An environment holds exactly one.
fn eval_for<'a>(r: &'a Resolved, target: &EnvTarget) -> Result<&'a Eval, RunError> {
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
/// installing it and dispatching, so the lifetime grows by every declared command's timeout, an
/// upper bound since each command is killed at its timeout. `None` when nothing is declared,
/// which keeps the default lifetime. The marker is a tracked file in the baseline, so it is
/// extended at install rather than rewritten after the phase.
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

/// Run every declared command once in each environment that declares one, then fix up the
/// environment's Git state and baseline ref.
///
/// Environments run one at a time, in `targets` order. Per environment the order is: its
/// commands (`setup`, then `baseline_check`), `reassert_runner_git_config` (a project's `prepare`
/// script can re-enable its hooks), `capture_baseline_ref` (what the commands left behind is the
/// start state, not the agent's change), then `remove_reflogs` (a command can write reflog
/// entries). A stale record from an earlier build of this iteration is deleted first, whether or
/// not anything is declared.
///
/// A `setup` that fails stops the phase there: no later command or Git step runs in that
/// environment, and no later environment starts. The record, holding every environment prepared
/// so far plus the failing one, is written before the error is returned.
pub(super) fn prepare_environments(
    ctx: &RunContext,
    r: &Resolved,
    targets: &[EnvTarget],
) -> Result<EnvPrepOutcome, RunError> {
    remove_stale_record(&r.iteration_dir)?;

    let mut declared = Vec::new();
    for target in targets {
        let eval = eval_for(r, target)?;
        let commands = declared_commands(eval);
        if !commands.is_empty() {
            declared.push((target, eval, commands));
        }
    }
    if declared.is_empty() {
        return Ok(EnvPrepOutcome::default());
    }

    let evals_dir = std::path::absolute(ctx.skill_subdir.join("evals"))?
        .to_string_lossy()
        .into_owned();
    let git = IsolatedGit::new().map_err(RunError::msg)?;
    let total = declared.len();
    let mut envs = Vec::with_capacity(total);
    for (index, (target, eval, commands)) in declared.into_iter().enumerate() {
        let condition = condition_of(target);
        let at = place(&eval.id, condition, target.run_index);
        let mut entry = EnvPrepEnv {
            eval_id: eval.id.clone(),
            condition: condition.to_string(),
            run_index: target.run_index,
            setup: None,
            baseline_check: None,
        };
        for (slot, command) in commands {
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
        }
        record_start_state(target, &git)?;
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
    message.push_str(&format!(
        "\n  iteration-{iteration} is incomplete: fix the setup command, then rerun with \
         --iteration {iteration}"
    ));
    message
}

/// The Git work that follows an environment's commands.
fn record_start_state(target: &EnvTarget, git: &IsolatedGit) -> Result<(), RunError> {
    let failed = |error: String| {
        RunError::msg(format!(
            "could not record the start state of {}: {error}",
            target.root.display()
        ))
    };
    reassert_runner_git_config(&target.root, git).map_err(failed)?;
    capture_baseline_ref(&target.root).map_err(failed)?;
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
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use serde_json::json;

    use super::{
        BASELINE_CHECK, CommandRecord, EnvPrepEnv, EnvPrepRecord, SETUP, baseline_check_warnings,
        declared_commands, failure_reason, log_name, log_tail, place, render_log,
        setup_failure_message, ttl_for,
    };
    use crate::core::Eval;
    use crate::sandbox::install::GUARD_TTL;
    use crate::validation::{SchemaName, validate_against_schema};

    const COMMAND: &str = "npm run lint";

    fn record(exit_code: Option<i32>, run: Option<u32>, condition: &str) -> CommandRecord {
        CommandRecord {
            command: COMMAND.into(),
            timeout_seconds: 600,
            exit_code,
            timed_out: false,
            passed: exit_code == Some(0),
            duration_ms: 12,
            log: format!(
                "env-prep/{}",
                log_name("e1", condition, run, &BASELINE_CHECK)
            ),
            error: None,
        }
    }

    fn env(condition: &str, run: Option<u32>, exit_code: Option<i32>) -> EnvPrepEnv {
        EnvPrepEnv {
            eval_id: "e1".into(),
            condition: condition.into(),
            run_index: run,
            setup: None,
            baseline_check: Some(record(exit_code, run, condition)),
        }
    }

    #[test]
    fn log_name_includes_the_run_only_for_multi_run_cells() {
        assert_eq!(
            log_name("fix-lint", "with_skill", None, &BASELINE_CHECK),
            "fix-lint-with_skill-baseline-check.log"
        );
        assert_eq!(
            log_name("fix-lint", "with_skill", Some(2), &BASELINE_CHECK),
            "fix-lint-with_skill-run-2-baseline-check.log"
        );
    }

    #[test]
    fn failure_reason_covers_exit_signal_timeout_and_start_failure() {
        let exited = record(Some(3), None, "with_skill");
        assert_eq!(failure_reason(&exited), "exit code 3");

        let signalled = record(None, None, "with_skill");
        assert_eq!(failure_reason(&signalled), "terminated by a signal");

        let mut timed_out = record(None, None, "with_skill");
        timed_out.timed_out = true;
        timed_out.timeout_seconds = 5;
        assert_eq!(failure_reason(&timed_out), "timed out after 5s");

        let mut unstartable = record(None, None, "with_skill");
        unstartable.error = Some("no POSIX shell found.".into());
        assert_eq!(
            failure_reason(&unstartable),
            "could not be run: no POSIX shell found."
        );
    }

    #[test]
    fn warnings_name_every_failing_arm_and_count_runs() {
        let envs = vec![
            env("with_skill", Some(1), Some(0)),
            env("with_skill", Some(2), Some(1)),
            env("with_skill", Some(3), Some(2)),
            env("without_skill", Some(1), Some(0)),
            env("without_skill", Some(2), Some(0)),
            env("without_skill", Some(3), Some(0)),
        ];

        let warnings = baseline_check_warnings(&envs, Path::new("/it"));

        assert_eq!(warnings.len(), 1, "{warnings:#?}");
        let warning = &warnings[0];
        assert!(
            warning.starts_with(
                "baseline_check `npm run lint` failed in eval 'e1', with_skill (2 of 3 runs): \
                 exit code 1. The environment does not pass the project's own check before the \
                 agent starts. Output: "
            ),
            "{warning}"
        );
        assert!(
            warning.ends_with("env-prep/e1-with_skill-run-2-baseline-check.log"),
            "names the first failing run's log: {warning}"
        );
    }

    #[test]
    fn a_check_that_fails_in_one_arm_adds_the_asymmetry_warning() {
        let envs = vec![
            env("with_skill", None, Some(1)),
            env("without_skill", None, Some(0)),
        ];

        let warnings = baseline_check_warnings(&envs, Path::new("/it"));

        assert_eq!(warnings.len(), 2, "{warnings:#?}");
        assert!(warnings[0].contains("failed in eval 'e1', with_skill: exit code 1."));
        assert_eq!(
            warnings[1],
            "baseline_check `npm run lint` passes in eval 'e1', without_skill but fails in \
             with_skill: something that exists in only one arm (for example the staged skill) is \
             visible to the project's own tooling, so only the with_skill arm starts red and the \
             comparison is biased. See `eval-magic docs codebase`."
        );
    }

    #[test]
    fn a_check_that_fails_in_both_arms_adds_no_asymmetry_warning() {
        let envs = vec![
            env("with_skill", None, Some(1)),
            env("without_skill", None, Some(1)),
        ];

        let warnings = baseline_check_warnings(&envs, Path::new("/it"));

        assert_eq!(warnings.len(), 2, "{warnings:#?}");
        assert!(
            warnings
                .iter()
                .all(|warning| !warning.contains("but fails in"))
        );
    }

    #[test]
    fn a_mix_of_passing_and_failing_runs_in_one_arm_is_not_asymmetry() {
        let envs = vec![
            env("with_skill", Some(1), Some(0)),
            env("with_skill", Some(2), Some(1)),
            env("without_skill", Some(1), Some(0)),
            env("without_skill", Some(2), Some(0)),
        ];

        let warnings = baseline_check_warnings(&envs, Path::new("/it"));

        assert_eq!(warnings.len(), 1, "{warnings:#?}");
        assert!(warnings[0].contains("(1 of 2 runs)"), "{}", warnings[0]);
    }

    #[test]
    fn a_passing_check_produces_no_warning() {
        let envs = vec![
            env("with_skill", None, Some(0)),
            env("without_skill", None, Some(0)),
        ];

        assert!(baseline_check_warnings(&envs, Path::new("/it")).is_empty());
    }

    #[test]
    fn the_record_matches_its_schema() {
        let mut timeout = record(None, Some(2), "with_skill");
        timeout.timed_out = true;
        let mut unstartable = record(None, None, "without_skill");
        unstartable.error = Some("could not start".into());
        let mut envs = vec![
            env("with_skill", None, Some(0)),
            env("with_skill", None, Some(1)),
            EnvPrepEnv {
                eval_id: "e1".into(),
                condition: "with_skill".into(),
                run_index: Some(2),
                setup: None,
                baseline_check: Some(timeout),
            },
            EnvPrepEnv {
                eval_id: "e1".into(),
                condition: "without_skill".into(),
                run_index: None,
                setup: None,
                baseline_check: Some(unstartable),
            },
        ];
        // A `setup` in each of the four ways a command ends. The last one is the record a
        // failed setup leaves: no `baseline_check`, because run stopped there.
        let mut setup_timeout = setup_record(None, None);
        setup_timeout.timed_out = true;
        for setup in [
            setup_record(Some(0), None),
            setup_record(Some(1), None),
            setup_timeout,
            setup_record(None, Some("no POSIX shell found.")),
        ] {
            envs.push(EnvPrepEnv {
                eval_id: "e2".into(),
                condition: "with_skill".into(),
                run_index: None,
                setup: Some(setup),
                baseline_check: None,
            });
        }
        let value = serde_json::to_value(EnvPrepRecord {
            generated: "2026-12-08T10:15:00.000Z".into(),
            iteration: 3,
            envs,
        })
        .unwrap();

        validate_against_schema::<serde_json::Value>(SchemaName::EnvPrep, &value, "env-prep.json")
            .unwrap();
        let first = &value["envs"][0];
        assert!(first.get("run_index").is_none(), "absent for a single run");
        assert!(first.get("setup").is_none(), "absent when none is declared");
        assert!(first["baseline_check"].get("error").is_none());
        let timed_out = &value["envs"][2]["baseline_check"];
        assert!(timed_out["exit_code"].is_null(), "null, not absent");
        let failed_setup = &value["envs"][4];
        assert!(failed_setup.get("baseline_check").is_none());
        assert_eq!(
            failed_setup["setup"]["log"],
            "env-prep/e2-with_skill-setup.log"
        );
        assert!(value["envs"][6]["setup"]["exit_code"].is_null());

        let mut with_unknown_key = value.clone();
        with_unknown_key["envs"][0]["unknown_key"] = json!(true);
        let mut with_unknown_setup_key = value.clone();
        with_unknown_setup_key["envs"][4]["setup"]["retries"] = json!(2);
        for invalid in [with_unknown_key, with_unknown_setup_key] {
            assert!(
                validate_against_schema::<serde_json::Value>(
                    SchemaName::EnvPrep,
                    &invalid,
                    "env-prep.json"
                )
                .is_err(),
                "{invalid}"
            );
        }
    }

    /// A `setup` record for the schema test: its log name comes from [`SETUP`].
    fn setup_record(exit_code: Option<i32>, error: Option<&str>) -> CommandRecord {
        CommandRecord {
            command: "npm ci".into(),
            timeout_seconds: 900,
            exit_code,
            timed_out: false,
            passed: exit_code == Some(0),
            duration_ms: 4_200,
            log: format!("env-prep/{}", log_name("e2", "with_skill", None, &SETUP)),
            error: error.map(str::to_string),
        }
    }

    #[test]
    fn a_long_stream_keeps_its_last_bytes_under_a_notice() {
        let short = render_log(None, b"ok", b"");
        assert_eq!(short, "--- stdout ---\nok\n--- stderr ---\n\n");

        let long = format!("{}{}", "a".repeat(300_000), "THE END");
        let log = render_log(None, long.as_bytes(), b"");
        assert!(
            log.starts_with(
                "--- stdout ---\n[eval-magic] showing the last 262144 of 300007 bytes\n"
            ),
            "{}",
            &log[..120]
        );
        assert!(log.contains("THE END\n--- stderr ---"));
        assert!(
            log.len() < 262_144 + 200,
            "kept only the cap: {}",
            log.len()
        );

        let failed = render_log(Some("no shell"), b"", b"");
        assert!(failed.starts_with("--- error ---\nno shell\n--- stdout ---\n"));
    }

    fn eval_with_timeout(check: Option<serde_json::Value>) -> Eval {
        let mut eval = json!({"id": "e1", "prompt": "p", "expected_output": "o"});
        if let Some(check) = check {
            eval["baseline_check"] = check;
        }
        serde_json::from_value(eval).unwrap()
    }

    #[test]
    fn the_guard_lifetime_grows_by_the_declared_timeouts_only() {
        let hundred = eval_with_timeout(Some(json!({"command": "a", "timeout_seconds": 100})));
        let default = eval_with_timeout(Some(json!({"command": "b"})));
        let none = eval_with_timeout(None);

        assert_eq!(
            ttl_for(&[&hundred, &default, &none]),
            Some(GUARD_TTL + Duration::from_secs(700))
        );
        assert_eq!(ttl_for(&[&none, &none]), None);
        assert_eq!(ttl_for(&[]), None);

        let both = eval_declaring(json!({
            "setup": {"command": "npm ci", "timeout_seconds": 200},
            "baseline_check": {"command": "npm run lint"},
        }));
        assert_eq!(
            ttl_for(&[&both]),
            Some(GUARD_TTL + Duration::from_secs(800)),
            "setup's 200s plus baseline_check's default 600s"
        );
        let only_setup = eval_declaring(json!({"setup": {"command": "npm ci"}}));
        assert_eq!(
            ttl_for(&[&only_setup]),
            Some(GUARD_TTL + Duration::from_secs(600))
        );
    }

    fn eval_declaring(fields: serde_json::Value) -> Eval {
        let mut eval = json!({"id": "e1", "prompt": "p", "expected_output": "o"});
        eval.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        serde_json::from_value(eval).unwrap()
    }

    fn labels(eval: &Eval) -> Vec<&'static str> {
        declared_commands(eval)
            .iter()
            .map(|(slot, _)| slot.label)
            .collect()
    }

    #[test]
    fn declared_commands_lists_setup_before_baseline_check() {
        let both = eval_declaring(json!({
            "baseline_check": {"command": "npm run lint"},
            "setup": {"command": "npm ci"},
        }));
        assert_eq!(labels(&both), ["setup", "baseline_check"]);

        let only_check = eval_declaring(json!({"baseline_check": {"command": "npm run lint"}}));
        assert_eq!(labels(&only_check), ["baseline_check"]);

        let only_setup = eval_declaring(json!({"setup": {"command": "npm ci"}}));
        assert_eq!(labels(&only_setup), ["setup"]);
        assert_eq!(declared_commands(&only_setup)[0].1.command, "npm ci");

        assert!(labels(&eval_declaring(json!({}))).is_empty());
    }

    #[test]
    fn place_names_the_run_only_for_multi_run_cells() {
        assert_eq!(
            place("fix-lint", "with_skill", None),
            "eval 'fix-lint', with_skill"
        );
        assert_eq!(
            place("fix-lint", "without_skill", Some(2)),
            "eval 'fix-lint', without_skill, run 2"
        );
    }

    #[test]
    fn log_tail_keeps_only_the_last_lines_and_tolerates_a_missing_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("setup.log");
        let twelve: Vec<String> = (1..=12).map(|n| format!("line {n}")).collect();
        std::fs::write(&path, render_log(None, twelve.join("\n").as_bytes(), b"")).unwrap();

        let tail = log_tail(&path, 10);

        let kept: Vec<&str> = tail.lines().collect();
        assert_eq!(kept.len(), 10, "{tail}");
        assert_eq!(kept[0], "line 3");
        assert_eq!(kept[9], "line 12");
        assert_eq!(log_tail(&dir.path().join("missing.log"), 10), "");
    }

    #[test]
    fn log_tail_shows_what_the_command_printed_not_the_logs_framing() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("setup.log");

        std::fs::write(
            &path,
            render_log(None, b"added 3 packages\n\n", b"\nnpm ERR!\n"),
        )
        .unwrap();
        assert_eq!(log_tail(&path, 10), "added 3 packages\nnpm ERR!");

        std::fs::write(&path, render_log(None, b"", b"")).unwrap();
        assert_eq!(log_tail(&path, 10), "", "a silent command has no tail");

        std::fs::write(&path, render_log(Some("no shell"), b"", b"")).unwrap();
        assert_eq!(
            log_tail(&path, 10),
            "",
            "a command that could not start printed nothing; the failure reason carries its error"
        );
    }

    #[test]
    fn setup_failure_message_lists_the_tail_the_log_and_the_rerun_command() {
        let message = setup_failure_message(
            "npm ci",
            "eval 'fix-lint', with_skill, run 2",
            "exit code 1",
            "a\nb",
            Path::new("/x/env-prep/l.log"),
            3,
        );

        assert_eq!(
            message,
            "setup `npm ci` failed in eval 'fix-lint', with_skill, run 2: exit code 1\n  \
             last output:\n    a\n    b\n  full log: /x/env-prep/l.log\n  iteration-3 is \
             incomplete: fix the setup command, then rerun with --iteration 3"
        );
    }

    #[test]
    fn setup_failure_message_omits_the_output_block_when_there_is_no_output() {
        let message = setup_failure_message(
            "npm ci",
            "eval 'e1', with_skill",
            "timed out after 1s",
            "",
            Path::new("/x/env-prep/l.log"),
            1,
        );

        assert_eq!(
            message,
            "setup `npm ci` failed in eval 'e1', with_skill: timed out after 1s\n  full log: \
             /x/env-prep/l.log\n  iteration-1 is incomplete: fix the setup command, then rerun \
             with --iteration 1"
        );
    }
}
