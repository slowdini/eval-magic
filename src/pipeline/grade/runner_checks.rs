//! What the runner-owned check graders share.
//!
//! `command_check` and `mutation_check` both run a trusted command inside a finished task's own
//! environment. Both read `dispatch.json`, touch only tasks whose runner-owned `run.json` exists,
//! refuse an environment two tasks share, keep one result file per check under the run directory,
//! and reuse a result only while its digests still match. That per-task preamble and the cache
//! plumbing live here; what a check does to the environment stays with its grader.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::core::Assertion;
use crate::core::capture_attempt::CaptureTask;
use crate::core::fs::write_json;
use crate::core::runtime::{CapturedRun, run_captured_in_posix_shell};
use crate::pipeline::error::PipelineError;
use crate::pipeline::grade::instrument::GradingInstrument;
use crate::pipeline::grade::judge_files::DIFF_SCOPE_FILE;
use crate::pipeline::record_runs::partial::{current_run_file, has_partial_planning_capture};
use crate::validation::{SchemaName, validate_against_schema};

/// Environment variable carrying the absolute path of the cell's outputs
/// directory to every runner-owned check command.
pub(super) const OUTPUTS_DIR_VARIABLE: &str = "EVAL_MAGIC_OUTPUTS_DIR";
/// Exported to every command when the run has a `diff-scope.json`: its absolute path.
pub(super) const DIFF_SCOPE_VARIABLE: &str = "EVAL_MAGIC_DIFF_SCOPE";

/// What one grading pass did across the tasks of an iteration, for any runner-owned check kind.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CheckSummary {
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

/// Names one kind of runner-owned check in messages and on disk.
#[derive(Debug, Clone, Copy)]
pub(super) struct CheckKind {
    /// The assertion type as authored: `command_check`.
    pub label: &'static str,
    /// The plural as prose: `command checks`.
    pub plural: &'static str,
    /// The directory under a run directory holding one `<id>.json` per check: `command-checks`.
    pub results_dir: &'static str,
    /// Completes the warning for an unfinished task that already has results: what an earlier
    /// version of the runner may have done to its environment.
    pub earlier_effect: &'static str,
}

pub(super) const COMMAND_CHECK: CheckKind = CheckKind {
    label: "command_check",
    plural: "command checks",
    results_dir: "command-checks",
    earlier_effect: "An older eval-magic version may have copied held-out setup files or executed commands in this task environment",
};

pub(super) const MUTATION_CHECK: CheckKind = CheckKind {
    label: "mutation_check",
    plural: "mutation checks",
    results_dir: "mutation-checks",
    earlier_effect: "A mutation_check may have changed files in this task environment",
};

/// An authored assertion a runner-owned grader executes.
pub(super) trait RunnerCheck: Sized {
    const KIND: CheckKind;
    /// The check an assertion carries, when it is of this kind.
    fn from_assertion(assertion: &Assertion) -> Option<&Self>;
    /// The assertion id, which also names the result file.
    fn id(&self) -> &str;
}

#[derive(Debug, Deserialize)]
pub(super) struct DispatchFile {
    #[serde(default)]
    pub tasks: Vec<DispatchTask>,
}

#[derive(Debug, Deserialize)]
pub(super) struct DispatchTask {
    pub eval_id: String,
    pub condition: String,
    #[serde(default)]
    pub run_index: Option<u32>,
    pub eval_root: Option<String>,
    /// Absolute path of the task's outputs directory, exported to every
    /// command as `EVAL_MAGIC_OUTPUTS_DIR`.
    pub outputs_dir: String,
    pub run_record_path: String,
}

/// A dispatched task that has finished and is safe to run checks in.
pub(super) struct ReadyTask<'a> {
    pub task: &'a DispatchTask,
    pub eval_root: &'a Path,
    pub outputs_dir: &'a Path,
    /// `<run dir>/diff-scope.json` when `grade` measured one, exported to every command as
    /// `EVAL_MAGIC_DIFF_SCOPE`.
    pub diff_scope_path: Option<PathBuf>,
    /// `<run dir>/<kind.results_dir>`: one `<id>.json` per check.
    pub results_dir: PathBuf,
    /// Digest of the exact `run.json` bytes the results grade.
    pub run_record_digest: String,
}

pub(super) fn task_label(task: &DispatchTask) -> String {
    let run = task
        .run_index
        .map(|index| format!("/run-{index}"))
        .unwrap_or_default();
    format!("{}/{}{run}", task.eval_id, task.condition)
}

pub(super) fn isolation_error(
    kind: &CheckKind,
    task: &DispatchTask,
    detail: &str,
) -> PipelineError {
    PipelineError::Message(format!(
        "{} task '{}'/{} {detail}; {} require task-scoped environments. Build and dispatch a fresh iteration with this evals.json before grading.",
        kind.label, task.eval_id, task.condition, kind.plural
    ))
}

pub(super) fn validate_assertion_id(kind: &CheckKind, id: &str) -> Result<(), PipelineError> {
    let components: Vec<_> = Path::new(id).components().collect();
    if !matches!(components.as_slice(), [Component::Normal(_)]) {
        return Err(PipelineError::Message(format!(
            "{} assertion id must be one path-safe component: {id}",
            kind.label
        )));
    }
    Ok(())
}

pub(super) fn read_dispatch(
    iteration_dir: &Path,
    kind: &CheckKind,
) -> Result<DispatchFile, PipelineError> {
    let dispatch_path = iteration_dir.join("dispatch.json");
    let text = fs::read_to_string(&dispatch_path).map_err(|error| {
        PipelineError::Message(format!(
            "could not read {} for {} grading: {error}",
            dispatch_path.display(),
            kind.label
        ))
    })?;
    Ok(serde_json::from_str(&text)?)
}

pub(super) fn incomplete_results_warning(kind: &CheckKind, task: &DispatchTask) -> String {
    format!(
        "{} results already exist for {}, but run.json is missing. {}; it may already be contaminated and must not be resumed. Build a fresh iteration.",
        kind.label,
        task_label(task),
        kind.earlier_effect
    )
}

/// Visit every finished task that has checks of kind `C`, in dispatch order.
///
/// A suite that authors no check of kind `C` returns an empty summary without reading
/// `dispatch.json`. A task whose `run.json` is absent is counted in `skipped_incomplete` and not
/// visited. A finished task that records no `eval_root`, or shares one with another task, fails
/// the whole pass. Result files for ids the eval no longer names are deleted before `grade_task`
/// runs, which receives the task, its checks in declaration order, and the running summary.
pub(super) fn grade_tasks<'e, C, F>(
    iteration_dir: &Path,
    instrument: &'e GradingInstrument,
    mut grade_task: F,
) -> Result<CheckSummary, PipelineError>
where
    C: RunnerCheck + 'e,
    F: FnMut(&ReadyTask<'_>, &[&'e C], &mut CheckSummary) -> Result<(), PipelineError>,
{
    let authored = instrument.evals.evals.iter().any(|eval| {
        eval.assertions
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|assertion| C::from_assertion(assertion).is_some())
    });
    if !authored {
        return Ok(CheckSummary::default());
    }

    let dispatch = read_dispatch(iteration_dir, &C::KIND)?;
    let root_counts: HashMap<&str, usize> = dispatch
        .tasks
        .iter()
        .filter_map(|task| task.eval_root.as_deref())
        .fold(HashMap::new(), |mut counts, root| {
            *counts.entry(root).or_default() += 1;
            counts
        });
    let mut summary = CheckSummary::default();

    for task in &dispatch.tasks {
        let Some(eval) = instrument
            .evals
            .evals
            .iter()
            .find(|eval| eval.id == task.eval_id)
        else {
            continue;
        };
        let checks: Vec<&'e C> = eval
            .assertions
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .filter_map(C::from_assertion)
            .collect();
        if checks.is_empty() {
            continue;
        }

        let run_record_path = Path::new(&task.run_record_path);
        let run_dir = run_record_path.parent().ok_or_else(|| {
            PipelineError::Message(format!(
                "{} task '{}'/{} has no run directory in run_record_path",
                C::KIND.label,
                task.eval_id,
                task.condition
            ))
        })?;
        let results_dir = run_dir.join(C::KIND.results_dir);
        if !run_record_path.exists() || !current_run_file(run_dir, run_record_path)? {
            summary.skipped_incomplete += 1;
            if super::has_planning_check(eval.assertions.as_deref().unwrap_or_default())
                && has_partial_planning_capture(
                    run_dir,
                    run_record_path,
                    &CaptureTask::new(&task.eval_id, &task.condition, task.run_index),
                )?
            {
                continue;
            }
            if has_cached_results(&results_dir)? {
                summary
                    .warnings
                    .push(incomplete_results_warning(&C::KIND, task));
            }
            continue;
        }
        let run_record_digest = run_record_digest(run_record_path)?;

        let eval_root = task
            .eval_root
            .as_deref()
            .ok_or_else(|| isolation_error(&C::KIND, task, "does not record an eval_root"))?;
        if root_counts.get(eval_root).copied().unwrap_or_default() != 1 {
            return Err(isolation_error(
                &C::KIND,
                task,
                "shares eval_root with another dispatch task",
            ));
        }

        let live_ids: Vec<&str> = checks.iter().map(|check| check.id()).collect();
        remove_stale_results(&results_dir, &live_ids)?;

        let ready = ReadyTask {
            task,
            eval_root: Path::new(eval_root),
            outputs_dir: Path::new(&task.outputs_dir),
            diff_scope_path: Some(run_dir.join(DIFF_SCOPE_FILE)).filter(|path| path.is_file()),
            results_dir,
            run_record_digest,
        };
        grade_task(&ready, &checks, &mut summary)?;
    }

    Ok(summary)
}

/// True when `result_path` holds a result for exactly this grading, so the check need not run
/// again. False for no file, for `overwrite`, and for a file `current` rejects. A file that
/// cannot be read or fails `schema` is an error.
pub(super) fn is_reusable<R: DeserializeOwned>(
    result_path: &Path,
    schema: SchemaName,
    overwrite: bool,
    current: impl FnOnce(&R) -> bool,
) -> Result<bool, PipelineError> {
    if !result_path.exists() || overwrite {
        return Ok(false);
    }
    let value: serde_json::Value = serde_json::from_str(&fs::read_to_string(result_path)?)?;
    let reused = validate_against_schema::<R>(schema, &value, &result_path.to_string_lossy())?;
    Ok(current(&reused))
}

/// Validate `result` against `schema`, then write it to `result_path`, creating `results_dir`.
pub(super) fn persist_result<R: Serialize + DeserializeOwned>(
    results_dir: &Path,
    result_path: &Path,
    schema: SchemaName,
    result: &R,
) -> Result<(), PipelineError> {
    fs::create_dir_all(results_dir)?;
    validate_against_schema::<R>(
        schema,
        &serde_json::to_value(result)?,
        &result_path.to_string_lossy(),
    )?;
    write_json(result_path, result)?;
    Ok(())
}

/// Where a check command runs and what it is told about the run.
#[derive(Clone, Copy)]
pub(super) struct CheckLocation<'a> {
    /// The working directory, either the task environment or a disposable checkout.
    pub eval_root: &'a Path,
    /// Original environment, only when the command runs in a disposable checkout.
    pub task_root: Option<&'a Path>,
    /// Exported as `EVAL_MAGIC_OUTPUTS_DIR`.
    pub outputs_dir: &'a Path,
    /// Exported as `EVAL_MAGIC_DIFF_SCOPE` when present.
    pub diff_scope_path: Option<&'a Path>,
}

/// Run a trusted check command in `location.eval_root` the way every runner-owned check does: the Git
/// routing variables are cleared by the shell helper. Apply the runner's output, diff-scope
/// and task paths before authored overrides, so an author may replace any of them.
/// The command is killed with everything it started after
/// `timeout`.
pub(super) fn run_check_command(
    kind: &CheckKind,
    id: &str,
    command: &str,
    location: CheckLocation<'_>,
    env: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<CapturedRun, PipelineError> {
    let mut command_env = BTreeMap::from([(
        OUTPUTS_DIR_VARIABLE.to_string(),
        location.outputs_dir.to_string_lossy().into_owned(),
    )]);
    if let Some(path) = location.diff_scope_path {
        command_env.insert(
            DIFF_SCOPE_VARIABLE.to_string(),
            path.to_string_lossy().into_owned(),
        );
    }
    if let Some(path) = location.task_root {
        command_env.insert(
            "EVAL_MAGIC_TASK_ROOT".into(),
            path.to_string_lossy().into_owned(),
        );
    }
    command_env.extend(env.clone());
    run_captured_in_posix_shell(command, location.eval_root, &command_env, Some(timeout)).map_err(
        |error| {
            PipelineError::Message(format!(
                "could not launch the POSIX shell for {} '{id}': {error}",
                kind.label
            ))
        },
    )
}

/// Digest the exact runner-owned record bytes that a result grades.
pub(super) fn run_record_digest(path: &Path) -> Result<String, PipelineError> {
    Ok(crate::core::fs::fnv1a_hex(&fs::read(path)?))
}

/// Append `name` and the content under `path`. Lengths prefix every variable
/// part, so no two different trees produce the same byte stream.
pub(super) fn absorb_entry(
    buffer: &mut Vec<u8>,
    name: &str,
    path: &Path,
) -> Result<(), PipelineError> {
    buffer.extend((name.len() as u64).to_le_bytes());
    buffer.extend(name.as_bytes());
    // `metadata` follows links, matching how injection copies them.
    if fs::metadata(path)?.is_dir() {
        buffer.push(b'd');
        let mut children = fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<Result<Vec<_>, _>>()?;
        children.sort();
        buffer.extend((children.len() as u64).to_le_bytes());
        for child in children {
            absorb_entry(buffer, &child.to_string_lossy(), &path.join(&child))?;
        }
    } else {
        let bytes = fs::read(path)?;
        buffer.push(b'f');
        buffer.extend((bytes.len() as u64).to_le_bytes());
        buffer.extend(bytes);
    }
    Ok(())
}

/// True when an incomplete task already carries a result left by an older
/// grader. Presence alone is enough for the safety warning: a malformed legacy
/// result still means held-out setup or its command may have touched the env.
pub(super) fn has_cached_results(results_dir: &Path) -> Result<bool, PipelineError> {
    if !results_dir.exists() {
        return Ok(false);
    }
    for entry in fs::read_dir(results_dir)? {
        if entry?
            .path()
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Delete `*.json` result files directly in `results_dir` whose id no
/// `command_check` of the eval names any more, left behind when an assertion is
/// renamed or removed. Anything else in the directory is left alone.
pub(super) fn remove_stale_results(
    results_dir: &Path,
    live_ids: &[&str],
) -> Result<(), PipelineError> {
    if !results_dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(results_dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
            continue;
        };
        if !live_ids.contains(&id) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::grade::command_check::CommandCheckResult;
    use serde_json::json;

    fn result(id: &str) -> CommandCheckResult {
        CommandCheckResult {
            id: id.into(),
            passed: true,
            evidence: "exit code matched 0".into(),
            unverifiable: None,
            expected_exit_code: 0,
            actual_exit_code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            cells: None,
            definition_digest: None,
            run_record_digest: None,
            setup_digest: None,
            diff_scope_digest: None,
        }
    }

    fn task(run_index: Option<u32>) -> DispatchTask {
        serde_json::from_value(json!({
            "eval_id": "e1",
            "condition": "with_skill",
            "run_index": run_index,
            "outputs_dir": "/outputs",
            "run_record_path": "/run/run.json"
        }))
        .unwrap()
    }

    fn mutation_check_kind() -> CheckKind {
        CheckKind {
            label: "mutation_check",
            plural: "mutation checks",
            results_dir: "mutation-checks",
            earlier_effect: "A mutation_check may have changed files in this task environment",
        }
    }

    #[test]
    fn a_missing_result_file_is_not_reusable() {
        let root = tempfile::TempDir::new().unwrap();

        let reusable = is_reusable::<CommandCheckResult>(
            &root.path().join("missing.json"),
            SchemaName::CommandCheck,
            false,
            |_| panic!("there is no result to compare"),
        )
        .unwrap();

        assert!(!reusable);
    }

    #[test]
    fn overwrite_makes_an_exact_match_not_reusable() {
        let root = tempfile::TempDir::new().unwrap();
        let path = root.path().join("x.json");
        write_json(&path, &result("x")).unwrap();

        let reusable =
            is_reusable::<CommandCheckResult>(&path, SchemaName::CommandCheck, true, |_| true)
                .unwrap();

        assert!(!reusable);
    }

    #[test]
    fn a_result_the_closure_accepts_is_reusable_and_one_it_rejects_is_not() {
        let root = tempfile::TempDir::new().unwrap();
        let path = root.path().join("x.json");
        write_json(&path, &result("x")).unwrap();

        let accepted =
            is_reusable::<CommandCheckResult>(&path, SchemaName::CommandCheck, false, |reused| {
                reused.id == "x"
            })
            .unwrap();
        let rejected =
            is_reusable::<CommandCheckResult>(&path, SchemaName::CommandCheck, false, |_| false)
                .unwrap();

        assert!(accepted);
        assert!(!rejected);
    }

    #[test]
    fn a_result_file_that_fails_its_schema_is_an_error_naming_the_file() {
        let root = tempfile::TempDir::new().unwrap();
        let path = root.path().join("x.json");
        fs::write(&path, r#"{"id":"x"}"#).unwrap();

        let error =
            is_reusable::<CommandCheckResult>(&path, SchemaName::CommandCheck, false, |_| true)
                .unwrap_err()
                .to_string();

        assert!(
            error.contains(&path.to_string_lossy().into_owned()),
            "{error}"
        );
    }

    #[test]
    fn persist_result_creates_the_directory_and_writes_a_valid_result() {
        let root = tempfile::TempDir::new().unwrap();
        let results_dir = root.path().join("command-checks");
        let path = results_dir.join("x.json");

        persist_result(&results_dir, &path, SchemaName::CommandCheck, &result("x")).unwrap();

        let written: CommandCheckResult =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written, result("x"));
    }

    #[test]
    fn persist_result_refuses_a_result_that_fails_its_schema_and_writes_nothing() {
        #[derive(Serialize, Deserialize)]
        struct Bad {
            id: String,
        }
        let root = tempfile::TempDir::new().unwrap();
        let results_dir = root.path().join("command-checks");
        let path = results_dir.join("x.json");

        let outcome = persist_result(
            &results_dir,
            &path,
            SchemaName::CommandCheck,
            &Bad { id: "x".into() },
        );

        assert!(outcome.is_err());
        assert!(!path.exists());
    }

    #[test]
    fn an_assertion_id_must_be_one_path_component() {
        let kind = mutation_check_kind();

        assert!(validate_assertion_id(&kind, "plain-id").is_ok());
        for bad in ["a/b", "..", "/abs", ""] {
            let error = validate_assertion_id(&kind, bad).unwrap_err().to_string();
            assert_eq!(
                error,
                format!("mutation_check assertion id must be one path-safe component: {bad}")
            );
        }
    }

    #[test]
    fn isolation_and_warning_texts_carry_the_kind_they_are_given() {
        let kind = mutation_check_kind();
        let task = task(None);

        assert_eq!(
            isolation_error(&kind, &task, "shares eval_root with another dispatch task")
                .to_string(),
            "mutation_check task 'e1'/with_skill shares eval_root with another dispatch task; \
             mutation checks require task-scoped environments. Build and dispatch a fresh \
             iteration with this evals.json before grading."
        );
        assert_eq!(
            incomplete_results_warning(&kind, &task),
            "mutation_check results already exist for e1/with_skill, but run.json is missing. \
             A mutation_check may have changed files in this task environment; it may already \
             be contaminated and must not be resumed. Build a fresh iteration."
        );
    }

    #[test]
    fn the_command_check_kind_reproduces_the_messages_it_had_before_the_refactor() {
        let task = task(None);

        assert_eq!(
            isolation_error(&COMMAND_CHECK, &task, "does not record an eval_root").to_string(),
            "command_check task 'e1'/with_skill does not record an eval_root; command checks \
             require task-scoped environments. Build and dispatch a fresh iteration with this \
             evals.json before grading."
        );
        assert_eq!(
            incomplete_results_warning(&COMMAND_CHECK, &task),
            "command_check results already exist for e1/with_skill, but run.json is missing. \
             An older eval-magic version may have copied held-out setup files or executed \
             commands in this task environment; it may already be contaminated and must not be \
             resumed. Build a fresh iteration."
        );
        assert_eq!(
            validate_assertion_id(&COMMAND_CHECK, "a/b")
                .unwrap_err()
                .to_string(),
            "command_check assertion id must be one path-safe component: a/b"
        );
    }

    #[test]
    fn a_run_with_a_task_label_for_a_multi_run_task_names_the_run() {
        assert_eq!(task_label(&task(Some(2))), "e1/with_skill/run-2");
        assert_eq!(task_label(&task(None)), "e1/with_skill");
    }
}
