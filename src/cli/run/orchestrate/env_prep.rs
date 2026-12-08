//! The environment preparation phase: commands the suite declared, run once in each task
//! environment between the baseline commit and dispatch.
//!
//! An eval can declare a `baseline_check`, which asks whether the project's own
//! check is already red before the agent starts. The phase runs `eval-magic run`'s own
//! processes, not the agent's tool calls, so it runs outside the write guard. A failing command
//! is recorded and reported as a warning; it never fails `run`. A failing Git step of the phase
//! itself does, because a wrongly baselined environment would mis-measure silently.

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

static BASELINE_CHECK: Slot = Slot {
    label: "baseline_check",
    log_suffix: "baseline-check",
};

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

/// Every command `eval` declares, with the slot that names it.
fn declared_commands(eval: &Eval) -> Vec<(&'static Slot, &EnvCommand)> {
    eval.baseline_check
        .as_ref()
        .map(|command| (&BASELINE_CHECK, command))
        .into_iter()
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
/// Environments run one at a time, in `targets` order. Per environment the order is: the
/// command, `reassert_runner_git_config` (a project's `prepare` script can re-enable its hooks),
/// `capture_baseline_ref` (what the command left behind is the start state, not the agent's
/// change), then `remove_reflogs` (a command can write reflog entries). A stale record from an
/// earlier build of this iteration is deleted first, whether or not anything is declared.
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
        let mut entry = EnvPrepEnv {
            eval_id: eval.id.clone(),
            condition: condition.to_string(),
            run_index: target.run_index,
            baseline_check: None,
        };
        for (slot, command) in commands {
            let run = target
                .run_index
                .map(|run| format!(", run {run}"))
                .unwrap_or_default();
            println!(
                "  env prep ({}/{total}): {} `{}` in eval '{}', {condition}{run}",
                index + 1,
                slot.label,
                command.command,
                eval.id
            );
            let record = run_command(
                slot,
                command,
                target,
                &eval.id,
                &evals_dir,
                &r.iteration_dir,
            )?;
            store(&mut entry, slot, record);
        }
        record_start_state(target, &git)?;
        envs.push(entry);
    }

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

    Ok(EnvPrepOutcome {
        warnings: baseline_check_warnings(&record.envs, &r.iteration_dir),
    })
}

/// Keep the record field a slot owns in step with its slot.
fn store(entry: &mut EnvPrepEnv, slot: &Slot, record: CommandRecord) {
    if std::ptr::eq(slot, &BASELINE_CHECK) {
        entry.baseline_check = Some(record);
    }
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
        log.push_str(&format!("--- error ---\n{error}\n"));
    }
    log.push_str(&format!(
        "--- stdout ---\n{}\n--- stderr ---\n{}\n",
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
        BASELINE_CHECK, CommandRecord, EnvPrepEnv, EnvPrepRecord, baseline_check_warnings,
        failure_reason, log_name, render_log, ttl_for,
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
        let envs = vec![
            env("with_skill", None, Some(0)),
            env("with_skill", None, Some(1)),
            EnvPrepEnv {
                eval_id: "e1".into(),
                condition: "with_skill".into(),
                run_index: Some(2),
                baseline_check: Some(timeout),
            },
            EnvPrepEnv {
                eval_id: "e1".into(),
                condition: "without_skill".into(),
                run_index: None,
                baseline_check: Some(unstartable),
            },
        ];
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
        assert!(first["baseline_check"].get("error").is_none());
        let timed_out = &value["envs"][2]["baseline_check"];
        assert!(timed_out["exit_code"].is_null(), "null, not absent");

        let mut with_unknown_key = value.clone();
        with_unknown_key["envs"][0]["setup"] = json!({});
        assert!(
            validate_against_schema::<serde_json::Value>(
                SchemaName::EnvPrep,
                &with_unknown_key,
                "env-prep.json"
            )
            .is_err()
        );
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
    }
}
