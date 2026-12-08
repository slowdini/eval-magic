//! Runner-owned command-check grading.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::core::fs::write_json;
use crate::core::runtime::{ShellOutcome, run_captured_in_posix_shell};
use crate::core::{
    Assertion, AssertionCommandCheck, CheckUnverifiable, DEFAULT_CHECK_TIMEOUT_SECONDS,
};
use crate::pipeline::error::PipelineError;
use crate::pipeline::grade::instrument::GradingInstrument;
use crate::validation::{SchemaName, validate_against_schema};

use cache::{
    definition_digest, has_cached_results, remove_stale_results, run_record_digest, setup_digest,
};

const DIAGNOSTIC_LIMIT: usize = 2 * 1024;

/// Environment variable carrying the absolute path of the cell's outputs
/// directory to every `command_check` command.
const OUTPUTS_DIR_VARIABLE: &str = "EVAL_MAGIC_OUTPUTS_DIR";

mod cache;

/// The schema-gated intermediate result persisted before finalize converts it
/// into a normal [`crate::core::AssertionResult`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandCheckResult {
    pub id: String,
    pub passed: bool,
    pub evidence: String,
    /// Set when the command established neither a pass nor a failure: it timed out, or it could
    /// not be run. `passed` is `false` whenever this is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unverifiable: Option<CheckUnverifiable>,
    pub expected_exit_code: i32,
    pub actual_exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cells: Option<Vec<CommandCheckCellResult>>,
    /// Digest of the `command_check` this result came from. Reuse requires it to
    /// match the current definition; an absent legacy value is never reusable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition_digest: Option<String>,
    /// Digest of the exact runner-owned `run.json` bytes this result graded.
    /// Absent in legacy results, which are never reusable as a cache entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_record_digest: Option<String>,
    /// Digest of the content of the resolved `setup_files`, so editing a
    /// held-out file invalidates the result. Absent in results written before
    /// it existed, which are never reusable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_digest: Option<String>,
}

/// The result of one environment-matrix cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandCheckCellResult {
    pub env: BTreeMap<String, String>,
    pub passed: bool,
    pub evidence: String,
    /// Set when this cell's command established neither a pass nor a failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unverifiable: Option<CheckUnverifiable>,
    pub actual_exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CommandCheckSummary {
    pub executed: usize,
    pub reused: usize,
    pub failed: usize,
    /// Executed checks that established neither a pass nor a failure; not counted in `failed`.
    pub unverifiable: usize,
    /// Tasks skipped because their runner-owned `run.json` is absent.
    pub skipped_incomplete: usize,
    /// Safety warnings returned rather than printed: the CLI handler owns how
    /// user-facing warnings read.
    pub warnings: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct DispatchFile {
    #[serde(default)]
    tasks: Vec<DispatchTask>,
}

#[derive(Debug, Deserialize)]
struct DispatchTask {
    eval_id: String,
    condition: String,
    #[serde(default)]
    run_index: Option<u32>,
    eval_root: Option<String>,
    /// Absolute path of the task's outputs directory, exported to every
    /// command as `EVAL_MAGIC_OUTPUTS_DIR`.
    outputs_dir: String,
    run_record_path: String,
}

/// For each matching task with a completed run record, inject held-out setup
/// files and execute all command checks in declaration order.
pub fn grade_command_checks(
    iteration_dir: &Path,
    instrument: &GradingInstrument,
    overwrite: bool,
) -> Result<CommandCheckSummary, PipelineError> {
    let evals = &instrument.evals;
    let has_command_checks = evals.evals.iter().any(|eval| {
        eval.assertions
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|assertion| matches!(assertion, Assertion::CommandCheck(_)))
    });
    if !has_command_checks {
        return Ok(CommandCheckSummary::default());
    }

    let dispatch_path = iteration_dir.join("dispatch.json");
    let dispatch: DispatchFile =
        serde_json::from_str(&fs::read_to_string(&dispatch_path).map_err(|error| {
            PipelineError::Message(format!(
                "could not read {} for command_check grading: {error}",
                dispatch_path.display()
            ))
        })?)?;
    let root_counts: HashMap<&str, usize> = dispatch
        .tasks
        .iter()
        .filter_map(|task| task.eval_root.as_deref())
        .fold(HashMap::new(), |mut counts, root| {
            *counts.entry(root).or_default() += 1;
            counts
        });
    let mut summary = CommandCheckSummary::default();

    for task in &dispatch.tasks {
        let Some(eval) = evals.evals.iter().find(|eval| eval.id == task.eval_id) else {
            continue;
        };
        let checks: Vec<&AssertionCommandCheck> = eval
            .assertions
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter_map(|assertion| match assertion {
                Assertion::CommandCheck(check) => Some(check),
                _ => None,
            })
            .collect();
        if checks.is_empty() {
            continue;
        }

        let run_record_path = Path::new(&task.run_record_path);
        let run_dir = run_record_path.parent().ok_or_else(|| {
            PipelineError::Message(format!(
                "command_check task '{}'/{} has no run directory in run_record_path",
                task.eval_id, task.condition
            ))
        })?;
        let results_dir = run_dir.join("command-checks");
        if !run_record_path.exists() {
            summary.skipped_incomplete += 1;
            if has_cached_results(&results_dir)? {
                summary.warnings.push(format!(
                    "command_check results already exist for {}, but run.json is missing. An older eval-magic version may have copied held-out setup files or executed commands in this task environment; it may already be contaminated and must not be resumed. Build a fresh iteration.",
                    task_label(task)
                ));
            }
            continue;
        }
        let run_record_digest = run_record_digest(run_record_path)?;

        let eval_root = task
            .eval_root
            .as_deref()
            .ok_or_else(|| isolation_error(task, "does not record an eval_root"))?;
        if root_counts.get(eval_root).copied().unwrap_or_default() != 1 {
            return Err(isolation_error(
                task,
                "shares eval_root with another dispatch task",
            ));
        }
        let eval_root = Path::new(eval_root);

        let live_ids: Vec<&str> = checks.iter().map(|check| check.id.as_str()).collect();
        remove_stale_results(&results_dir, &live_ids)?;

        for check in checks {
            validate_assertion_id(&check.id)?;
            let digest = definition_digest(check);
            let setup_root = instrument.setup_root_for(&task.eval_id);
            let setup_digest = setup_digest(check, setup_root)?;
            let result_path = results_dir.join(format!("{}.json", check.id));
            if result_path.exists() && !overwrite {
                let value = serde_json::from_str(&fs::read_to_string(&result_path)?)?;
                let reused = validate_against_schema::<CommandCheckResult>(
                    SchemaName::CommandCheck,
                    &value,
                    &result_path.to_string_lossy(),
                )?;
                if reused.definition_digest.as_deref() == Some(digest.as_str())
                    && reused.run_record_digest.as_deref() == Some(run_record_digest.as_str())
                    && reused.setup_digest.as_deref() == Some(setup_digest.as_str())
                {
                    summary.reused += 1;
                    continue;
                }
            }

            let mut injection = Injection::default();
            let executed = injection
                .inject(check, setup_root, eval_root)
                .and_then(|()| {
                    execute_command_check(check, eval_root, Path::new(&task.outputs_dir))
                });
            // Restore on every outcome, then report the check's own error first.
            let restored = injection.restore();
            let mut result = executed?;
            restored?;
            result.run_record_digest = Some(run_record_digest.clone());
            result.setup_digest = Some(setup_digest.clone());
            if result.unverifiable.is_some() {
                summary.unverifiable += 1;
            } else if !result.passed {
                summary.failed += 1;
            }
            fs::create_dir_all(&results_dir)?;
            validate_against_schema::<CommandCheckResult>(
                SchemaName::CommandCheck,
                &serde_json::to_value(&result)?,
                &result_path.to_string_lossy(),
            )?;
            write_json(&result_path, &result)?;
            summary.executed += 1;
        }
    }

    Ok(summary)
}

fn task_label(task: &DispatchTask) -> String {
    let run = task
        .run_index
        .map(|index| format!("/run-{index}"))
        .unwrap_or_default();
    format!("{}/{}{run}", task.eval_id, task.condition)
}

fn isolation_error(task: &DispatchTask, detail: &str) -> PipelineError {
    PipelineError::Message(format!(
        "command_check task '{}'/{} {detail}; command checks require task-scoped environments. Build and dispatch a fresh iteration with this evals.json before grading.",
        task.eval_id, task.condition
    ))
}

fn validate_assertion_id(id: &str) -> Result<(), PipelineError> {
    let components: Vec<_> = Path::new(id).components().collect();
    if !matches!(components.as_slice(), [Component::Normal(_)]) {
        return Err(PipelineError::Message(format!(
            "command_check assertion id must be one path-safe component: {id}"
        )));
    }
    Ok(())
}

/// Resolve one `setup_files` entry to its source under `<skill_dir>/evals`.
/// Injection and the cache digest share this, so they see the same files.
fn resolve_setup_source(relative: &str, skill_dir: &Path) -> Result<PathBuf, PipelineError> {
    validate_setup_relative(relative)?;
    let source = skill_dir.join("evals").join(relative);
    if !source.exists() {
        return Err(PipelineError::Message(format!(
            "command-check setup file not found during grading: {}",
            source.display()
        )));
    }
    Ok(source)
}

/// What injection changed in the task env, so [`Injection::restore`] can put
/// the env back exactly as the agent left it.
#[derive(Default)]
struct Injection {
    /// Directories injection created, in creation order (parents first).
    created_dirs: Vec<PathBuf>,
    /// Files injection created.
    created_files: Vec<PathBuf>,
    /// Files injection overwrote, with their previous bytes and permissions.
    overwritten: Vec<(PathBuf, Vec<u8>, fs::Permissions)>,
}

impl Injection {
    /// Copy every `setup_files` entry into `eval_root`, recording each change
    /// as it happens. On error the record still covers what was done.
    fn inject(
        &mut self,
        check: &AssertionCommandCheck,
        skill_dir: &Path,
        eval_root: &Path,
    ) -> Result<(), PipelineError> {
        for relative in check.setup_files.as_deref().unwrap_or(&[]) {
            let source = resolve_setup_source(relative, skill_dir)?;
            self.copy_entry(&source, &eval_root.join(relative))?;
        }
        Ok(())
    }

    fn copy_entry(&mut self, source: &Path, destination: &Path) -> Result<(), PipelineError> {
        // `metadata` follows links, so a symlinked directory recurses and a
        // symlinked file is copied as its content.
        if fs::metadata(source)?.is_dir() {
            self.create_dir(destination)?;
            for entry in fs::read_dir(source)? {
                let entry = entry?;
                self.copy_entry(&entry.path(), &destination.join(entry.file_name()))?;
            }
            return Ok(());
        }
        if let Some(parent) = destination.parent() {
            self.create_dir(parent)?;
        }
        match fs::read(destination) {
            Ok(previous) => {
                let permissions = fs::metadata(destination)?.permissions();
                self.overwritten
                    .push((destination.to_path_buf(), previous, permissions));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.created_files.push(destination.to_path_buf());
            }
            Err(error) => return Err(error.into()),
        }
        fs::copy(source, destination)?;
        Ok(())
    }

    /// `create_dir_all`, remembering each missing ancestor it creates.
    fn create_dir(&mut self, directory: &Path) -> Result<(), PipelineError> {
        let mut missing: Vec<&Path> = directory
            .ancestors()
            .take_while(|ancestor| !ancestor.exists())
            .collect();
        missing.reverse();
        for ancestor in missing {
            fs::create_dir(ancestor)?;
            self.created_dirs.push(ancestor.to_path_buf());
        }
        Ok(())
    }

    /// Remove what injection created and put overwritten files back. A
    /// directory is removed only if it is now empty, so anything the command
    /// itself left there survives.
    fn restore(self) -> Result<(), PipelineError> {
        let mut first_error = None;
        let mut note = |result: io::Result<()>| match result {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                first_error.get_or_insert(error);
            }
            _ => {}
        };
        for path in &self.created_files {
            note(fs::remove_file(path));
        }
        for (path, bytes, permissions) in self.overwritten {
            note(fs::write(&path, bytes));
            note(fs::set_permissions(&path, permissions));
        }
        for directory in self.created_dirs.iter().rev() {
            // A directory the command filled stays; only emptiness is checked.
            if fs::read_dir(directory).is_ok_and(|mut entries| entries.next().is_none()) {
                note(fs::remove_dir(directory));
            }
        }
        match first_error {
            Some(error) => Err(error.into()),
            None => Ok(()),
        }
    }
}

fn validate_setup_relative(relative: &str) -> Result<(), PipelineError> {
    let path = Path::new(relative);
    let unsafe_component = path.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    });
    if unsafe_component {
        return Err(PipelineError::Message(format!(
            "command_check setup path must be relative and stay within the task environment: {relative}"
        )));
    }
    if crate::core::git::is_root_git_metadata(path) {
        return Err(PipelineError::Message(format!(
            "command_check setup path uses reserved runner-owned Git metadata (.git) at task root: {relative}"
        )));
    }
    Ok(())
}

/// Execute one trusted command-check assertion through the POSIX shell `dispatch` uses, bounding
/// each command run by its `timeout_seconds`.
pub(super) fn execute_command_check(
    assertion: &AssertionCommandCheck,
    eval_root: &Path,
    outputs_dir: &Path,
) -> Result<CommandCheckResult, PipelineError> {
    validate_command_environment(assertion)?;

    let Some(matrix) = &assertion.matrix else {
        let env = assertion.env.clone().unwrap_or_default();
        let cell = execute_command_check_cell(assertion, eval_root, outputs_dir, env)?;
        return Ok(CommandCheckResult {
            id: assertion.id.clone(),
            passed: cell.passed,
            evidence: cell.evidence,
            unverifiable: cell.unverifiable,
            expected_exit_code: assertion.expect_exit_code,
            actual_exit_code: cell.actual_exit_code,
            stdout: cell.stdout,
            stderr: cell.stderr,
            cells: None,
            definition_digest: Some(definition_digest(assertion)),
            run_record_digest: None,
            setup_digest: None,
        });
    };

    let cells = matrix_environments(assertion)
        .into_iter()
        .map(|env| execute_command_check_cell(assertion, eval_root, outputs_dir, env))
        .collect::<Result<Vec<_>, _>>()?;
    let passed_count = cells.iter().filter(|cell| cell.passed).count();
    let passed = passed_count == cells.len();
    // The check is unverifiable only when no cell failed definitively: a cell that ran and did
    // not pass is a real failure, whatever the other cells could not do.
    let unverifiable = if passed
        || cells
            .iter()
            .any(|cell| !cell.passed && cell.unverifiable.is_none())
    {
        None
    } else {
        cells.iter().find_map(|cell| cell.unverifiable)
    };
    let mut evidence = format!("{passed_count}/{} matrix cells passed", cells.len());
    if !passed {
        let failed_cells = cells
            .iter()
            .filter(|cell| !cell.passed)
            .map(|cell| {
                let label = matrix
                    .keys()
                    .map(|name| format!("{name}={}", cell.env[name]))
                    .collect::<Vec<_>>()
                    .join(",");
                format!("{label} ({})", cell.evidence)
            })
            .collect::<Vec<_>>()
            .join("; ");
        evidence.push_str("; failed cells: ");
        evidence.push_str(&failed_cells);
    }

    Ok(CommandCheckResult {
        id: assertion.id.clone(),
        passed,
        evidence,
        unverifiable,
        expected_exit_code: assertion.expect_exit_code,
        actual_exit_code: None,
        stdout: String::new(),
        stderr: String::new(),
        cells: Some(cells),
        definition_digest: Some(definition_digest(assertion)),
        run_record_digest: None,
        setup_digest: None,
    })
}

fn validate_command_environment(assertion: &AssertionCommandCheck) -> Result<(), PipelineError> {
    for (name, value) in assertion.env.as_ref().into_iter().flatten() {
        validate_command_environment_name(&assertion.id, "env", name)?;
        validate_command_environment_value(&assertion.id, "env", name, value)?;
    }
    for (name, values) in assertion.matrix.as_ref().into_iter().flatten() {
        validate_command_environment_name(&assertion.id, "matrix", name)?;
        for value in values {
            validate_command_environment_value(&assertion.id, "matrix", name, value)?;
        }
    }
    Ok(())
}

fn validate_command_environment_name(
    assertion_id: &str,
    field: &str,
    name: &str,
) -> Result<(), PipelineError> {
    if name.is_empty() || name.contains('=') || name.contains('\0') {
        return Err(PipelineError::Message(format!(
            "command_check '{assertion_id}': {field} environment variable name must be non-empty and contain neither '=' nor NUL: {name:?}"
        )));
    }
    Ok(())
}

fn validate_command_environment_value(
    assertion_id: &str,
    field: &str,
    name: &str,
    value: &str,
) -> Result<(), PipelineError> {
    if value.contains('\0') {
        return Err(PipelineError::Message(format!(
            "command_check '{assertion_id}': {field} environment variable {name:?} value must not contain NUL"
        )));
    }
    Ok(())
}

fn matrix_environments(assertion: &AssertionCommandCheck) -> Vec<BTreeMap<String, String>> {
    let mut cells = vec![assertion.env.clone().unwrap_or_default()];
    for (name, values) in assertion.matrix.as_ref().into_iter().flatten() {
        let mut expanded = Vec::new();
        for cell in cells {
            for value in values {
                let mut env = cell.clone();
                env.insert(name.clone(), value.clone());
                expanded.push(env);
            }
        }
        cells = expanded;
    }
    cells
}

/// The seconds one command run may take: the authored `timeout_seconds`, else the default.
fn effective_timeout_seconds(assertion: &AssertionCommandCheck) -> u64 {
    assertion
        .timeout_seconds
        .unwrap_or(DEFAULT_CHECK_TIMEOUT_SECONDS)
}

/// Run one command (one matrix cell) and judge how it ended.
///
/// The order is fixed: a timeout, then an exit code that means the command could not run (see
/// [`classify_unverifiable`]), then the ordinary exit-code, signal and `expect_stdout` judgment.
fn execute_command_check_cell(
    assertion: &AssertionCommandCheck,
    eval_root: &Path,
    outputs_dir: &Path,
    env: BTreeMap<String, String>,
) -> Result<CommandCheckCellResult, PipelineError> {
    // The runner-supplied location of the captured artifacts, such as a plan-only run's
    // `plan.md`. Set before the author's overlay so a check may deliberately replace it.
    let mut command_env = BTreeMap::from([(
        OUTPUTS_DIR_VARIABLE.to_string(),
        outputs_dir.to_string_lossy().into_owned(),
    )]);
    command_env.extend(env.clone());
    // The task root defines repository discovery for runner-owned checks: the helper clears the
    // caller's git routing before the overlay above, so a check may intentionally restore a
    // routing variable when that is part of the test.
    let run = run_captured_in_posix_shell(
        &assertion.command,
        eval_root,
        &command_env,
        Some(Duration::from_secs(effective_timeout_seconds(assertion))),
    )
    .map_err(|error| {
        PipelineError::Message(format!(
            "could not launch the POSIX shell for command_check '{}': {error}",
            assertion.id
        ))
    })?;
    let complete_stdout = String::from_utf8_lossy(&run.stdout);
    let complete_stderr = String::from_utf8_lossy(&run.stderr);
    let actual_exit_code = match &run.outcome {
        ShellOutcome::Exited(status) => status.code(),
        ShellOutcome::TimedOut => None,
    };

    if let Some((kind, evidence)) = classify_unverifiable(assertion, &run.outcome) {
        return Ok(CommandCheckCellResult {
            env,
            passed: false,
            evidence,
            unverifiable: Some(kind),
            actual_exit_code,
            stdout: truncate_diagnostic(&complete_stdout),
            stderr: truncate_diagnostic(&complete_stderr),
        });
    }

    let mut failures = Vec::new();
    match &run.outcome {
        ShellOutcome::Exited(status) => match status.code() {
            Some(actual) if actual != assertion.expect_exit_code => failures.push(format!(
                "expected exit code {}, got {actual}",
                assertion.expect_exit_code
            )),
            Some(_) => {}
            None => failures.push(termination_evidence(status)),
        },
        // A timeout was classified above, which returned.
        ShellOutcome::TimedOut => {}
    }

    if let Some(pattern) = &assertion.expect_stdout {
        match Regex::new(pattern) {
            Ok(regex) if !regex.is_match(&complete_stdout) => {
                failures.push(format!(
                    "stdout did not match expect_stdout regex {pattern:?}"
                ));
            }
            Ok(_) => {}
            Err(error) => {
                failures.push(format!("invalid expect_stdout regex {pattern:?}: {error}"))
            }
        }
    }

    let passed = failures.is_empty();
    let evidence = if passed {
        match &assertion.expect_stdout {
            Some(pattern) => format!(
                "exit code matched {}; stdout matched regex {pattern:?}",
                assertion.expect_exit_code
            ),
            None => format!("exit code matched {}", assertion.expect_exit_code),
        }
    } else {
        failures.join("; ")
    };

    Ok(CommandCheckCellResult {
        env,
        passed,
        evidence,
        unverifiable: None,
        actual_exit_code,
        stdout: truncate_diagnostic(&complete_stdout),
        stderr: truncate_diagnostic(&complete_stderr),
    })
}

/// Why a command established neither a pass nor a failure, if it did not, with the evidence to
/// record. Checked in order:
///
/// 1. The run was killed at its timeout.
/// 2. Its exit code is the one the check expects: judged normally, even if it is 126 or 127.
/// 3. The shell's own "could not run" codes, 126 (found but not executable) and 127 (not found).
/// 4. The check's `unverifiable_exit_code`.
///
/// Anything else returns `None`: another exit code, a signal and an `expect_stdout` mismatch are
/// ordinary failures.
fn classify_unverifiable(
    assertion: &AssertionCommandCheck,
    outcome: &ShellOutcome,
) -> Option<(CheckUnverifiable, String)> {
    let ShellOutcome::Exited(status) = outcome else {
        return Some((
            CheckUnverifiable::TimedOut,
            format!(
                "command timed out after {}s",
                effective_timeout_seconds(assertion)
            ),
        ));
    };
    // A signal leaves no exit code to classify.
    let code = status.code()?;
    if code == assertion.expect_exit_code {
        return None;
    }
    if code == 126 || code == 127 {
        return Some((
            CheckUnverifiable::CouldNotRun,
            format!("command not found or not executable (exit {code})"),
        ));
    }
    (assertion.unverifiable_exit_code == Some(code)).then(|| {
        (
            CheckUnverifiable::CouldNotRun,
            format!("command exited {code}, which this check declares as \"could not run\""),
        )
    })
}

/// The evidence line for a child that ended without an exit code. Split from
/// [`termination_evidence`] so tests can pin the wording independently of
/// signal extraction.
fn termination_message(signal: Option<i32>) -> String {
    match signal {
        Some(signal) => format!("command terminated by signal {signal}"),
        None => "command terminated without an exit code".to_string(),
    }
}

fn termination_evidence(status: &ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    termination_message(status.signal())
}

fn truncate_diagnostic(value: &str) -> String {
    if value.len() <= DIAGNOSTIC_LIMIT {
        return value.to_string();
    }
    let mut end = DIAGNOSTIC_LIMIT;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

#[cfg(test)]
mod tests;
