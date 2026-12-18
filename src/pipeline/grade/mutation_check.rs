//! Runner-owned mutation-check grading.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::core::runtime::{CapturedRun, ShellOutcome};
use crate::core::{
    Assertion, AssertionMutationCheck, CheckUnverifiable, DEFAULT_CHECK_TIMEOUT_SECONDS,
    IsolatedGit, MutationChange,
};
use crate::pipeline::error::PipelineError;
use crate::pipeline::grade::instrument::GradingInstrument;
use crate::validation::SchemaName;

use super::command_check::{
    Injection, termination_message, truncate_diagnostic, validate_setup_relative,
};
use super::runner_checks::{
    CheckKind, CheckLocation, CheckSummary, MUTATION_CHECK, ReadyTask, RunnerCheck, absorb_entry,
    grade_tasks, is_reusable, persist_result, run_check_command, validate_assertion_id,
};

/// What one stage's command wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutationStageRecord {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// The schema-gated result persisted before finalize converts it into an `AssertionResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutationCheckResult {
    pub id: String,
    pub passed: bool,
    pub evidence: String,
    /// Set when the check established neither a kill nor a survival. `passed` is `false`
    /// whenever this is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unverifiable: Option<CheckUnverifiable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<MutationStageRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutant: Option<MutationStageRecord>,
    /// Digest of the authored check, with `weight` left out.
    pub definition_digest: String,
    /// Digest of the exact runner-owned `run.json` bytes this result graded.
    pub run_record_digest: String,
    /// Digest of the content of the replacement files and patches the check used.
    pub sources_digest: String,
}

impl RunnerCheck for AssertionMutationCheck {
    const KIND: CheckKind = MUTATION_CHECK;

    fn from_assertion(assertion: &Assertion) -> Option<&Self> {
        match assertion {
            Assertion::MutationCheck(check) => Some(check),
            _ => None,
        }
    }

    fn id(&self) -> &str {
        &self.id
    }
}

/// For each matching task with a completed run record, plant each check's mutant and run its
/// command, in declaration order.
pub fn grade_mutation_checks(
    iteration_dir: &Path,
    instrument: &GradingInstrument,
    overwrite: bool,
) -> Result<CheckSummary, PipelineError> {
    grade_tasks::<AssertionMutationCheck, _>(iteration_dir, instrument, |ready, checks, summary| {
        for check in checks {
            grade_mutation_check(check, ready, instrument, overwrite, summary)?;
        }
        Ok(())
    })
}

/// Grade one check in a finished task: reuse its stored result while the digests still match,
/// else run the reference and the mutant, restore the environment, and persist the result.
fn grade_mutation_check(
    check: &AssertionMutationCheck,
    ready: &ReadyTask<'_>,
    instrument: &GradingInstrument,
    overwrite: bool,
    summary: &mut CheckSummary,
) -> Result<(), PipelineError> {
    validate_assertion_id(&MUTATION_CHECK, &check.id)?;
    let definition = definition_digest(check);
    let evals_dir = instrument.setup_root_for(&ready.task.eval_id);
    let sources = sources_digest(check, evals_dir)?;
    let result_path = ready.results_dir.join(format!("{}.json", check.id));
    if is_reusable::<MutationCheckResult>(
        &result_path,
        SchemaName::MutationCheck,
        overwrite,
        |reused| {
            reused.definition_digest == definition
                && reused.run_record_digest == ready.run_record_digest
                && reused.sources_digest == sources
        },
    )? {
        summary.reused += 1;
        return Ok(());
    }

    let verdict = execute_mutation_check(
        check,
        evals_dir,
        ready.eval_root,
        ready.outputs_dir,
        ready.diff_scope_path.as_deref(),
    )?;
    let result = MutationCheckResult {
        id: check.id.clone(),
        passed: verdict.passed,
        evidence: verdict.evidence,
        unverifiable: verdict.unverifiable,
        reference: verdict.reference,
        mutant: verdict.mutant,
        definition_digest: definition,
        run_record_digest: ready.run_record_digest.clone(),
        sources_digest: sources,
    };
    if result.unverifiable.is_some() {
        summary.unverifiable += 1;
    } else if !result.passed {
        summary.failed += 1;
    }
    persist_result(
        &ready.results_dir,
        &result_path,
        SchemaName::MutationCheck,
        &result,
    )?;
    summary.executed += 1;
    Ok(())
}

/// Digest of a check's authored definition, so reuse never crosses an edit. The weight is
/// applied when results are folded into `grading.json`; it does not change what the check does.
fn definition_digest(check: &AssertionMutationCheck) -> String {
    let mut hashed = check.clone();
    hashed.weight = None;
    crate::core::fs::fnv1a_hex(
        serde_json::to_string(&hashed)
            .expect("an authored mutation_check serializes")
            .as_bytes(),
    )
}

/// What the check established, before the digests are attached.
#[derive(Debug)]
struct MutationVerdict {
    passed: bool,
    evidence: String,
    unverifiable: Option<CheckUnverifiable>,
    reference: Option<MutationStageRecord>,
    mutant: Option<MutationStageRecord>,
}

/// Which of a check's two runs a command belongs to.
#[derive(Clone, Copy)]
enum Stage {
    Reference,
    Mutant,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Stage::Reference => "reference",
            Stage::Mutant => "mutant",
        }
    }

    /// Ends an evidence sentence about this stage's run.
    fn phrase(self) -> &'static str {
        match self {
            Stage::Reference => "on the reference implementation",
            Stage::Mutant => "with the mutant applied",
        }
    }
}

/// How a stage's command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StageEnd {
    TimedOut,
    Exited(i32),
    Signaled(Option<i32>),
}

/// The verdict a finished stage supports.
#[derive(Debug, PartialEq, Eq)]
enum StageVerdict {
    Zero,
    NonZero(i32),
    Unverifiable(CheckUnverifiable, String),
}

fn stage_end(outcome: &ShellOutcome) -> StageEnd {
    match outcome {
        ShellOutcome::TimedOut => StageEnd::TimedOut,
        ShellOutcome::Exited(status) => match status.code() {
            Some(code) => StageEnd::Exited(code),
            None => StageEnd::Signaled(status.signal()),
        },
    }
}

/// What a finished stage supports, for the cases that do not depend on which stage it was. A
/// timeout, the shell's "could not run" codes (126 and 127) and a signal each leave the check
/// unverifiable: none of them is evidence that a test noticed a bug.
fn judge_stage(stage: Stage, end: StageEnd, timeout_seconds: u64) -> StageVerdict {
    let phrase = stage.phrase();
    match end {
        StageEnd::TimedOut => StageVerdict::Unverifiable(
            CheckUnverifiable::TimedOut,
            format!("command timed out after {timeout_seconds}s {phrase}"),
        ),
        StageEnd::Exited(code @ (126 | 127)) => StageVerdict::Unverifiable(
            CheckUnverifiable::CouldNotRun,
            format!("command not found or not executable (exit {code}) {phrase}"),
        ),
        StageEnd::Exited(0) => StageVerdict::Zero,
        StageEnd::Exited(code) => StageVerdict::NonZero(code),
        StageEnd::Signaled(signal) => StageVerdict::Unverifiable(
            CheckUnverifiable::Inconclusive,
            format!(
                "inconclusive: {} {phrase}, so its result proves nothing",
                termination_message(signal)
            ),
        ),
    }
}

/// The outcome of trying to put a change into the environment.
enum Application {
    Applied(Applied),
    /// The environment cannot take the change, through no fault of the check's author. Nothing
    /// was written.
    NotApplied(String),
}

/// A change applied to the environment, held so it can be taken back.
enum Applied {
    Replace(Injection),
    /// A patch applied with `git apply` and reversed with the same patch, through the same
    /// isolated Git configuration.
    Patch {
        eval_root: PathBuf,
        patch: PathBuf,
        git: IsolatedGit,
    },
}

impl Applied {
    fn undo(self) -> Result<(), PipelineError> {
        match self {
            Applied::Replace(injection) => injection.restore(),
            Applied::Patch {
                eval_root,
                patch,
                git,
            } => {
                let patch = patch.to_string_lossy().into_owned();
                let output = git.run(
                    &eval_root,
                    &["apply", "--reverse", "--whitespace=nowarn", "--", &patch],
                    &[],
                );
                match output.status {
                    Some(0) => Ok(()),
                    _ => Err(PipelineError::Message(first_line(&output.stderr))),
                }
            }
        }
    }
}

/// Put `change` into the environment. A change the author wrote wrongly is an error; one the
/// environment cannot take is [`Application::NotApplied`].
fn apply_change(
    change: &MutationChange,
    id: &str,
    evals_dir: &Path,
    eval_root: &Path,
) -> Result<Application, PipelineError> {
    match change {
        MutationChange::Replace { replace } => apply_replace(replace, evals_dir, eval_root),
        MutationChange::Patch { patch } => apply_patch(patch, id, evals_dir, eval_root),
    }
}

/// Apply a patch at the environment root. `git apply` writes nothing unless every hunk fits, so
/// a refused `--check` leaves the environment as it was and is the environment's doing: the agent
/// changed the code the patch is anchored on. Git also refuses, in that check, a path that leaves
/// the environment, reaches `.git`, or lies beyond a symbolic link.
fn apply_patch(
    patch: &str,
    id: &str,
    evals_dir: &Path,
    eval_root: &Path,
) -> Result<Application, PipelineError> {
    let patch_path = resolve_mutation_source(patch, evals_dir)?;
    let git = IsolatedGit::new().map_err(PipelineError::Message)?;
    let patch_arg = patch_path.to_string_lossy().into_owned();
    let git_apply = |extra: &[&str]| {
        let mut args = vec!["apply"];
        args.extend_from_slice(extra);
        args.extend(["--whitespace=nowarn", "--", patch_arg.as_str()]);
        git.run(eval_root, &args, &[])
    };
    let git_unavailable = |stderr: &[u8]| {
        PipelineError::Message(format!(
            "could not run git apply for mutation_check '{id}': {}",
            String::from_utf8_lossy(stderr).trim()
        ))
    };

    let checked = git_apply(&["--check"]);
    match checked.status {
        Some(0) => {}
        Some(_) => return Ok(Application::NotApplied(first_line(&checked.stderr))),
        None => return Err(git_unavailable(&checked.stderr)),
    }
    let applied = git_apply(&[]);
    match applied.status {
        Some(0) => {}
        Some(_) => {
            return Err(PipelineError::Message(format!(
                "git apply failed after a successful check of {}: {}",
                patch_path.display(),
                first_line(&applied.stderr)
            )));
        }
        None => return Err(git_unavailable(&applied.stderr)),
    }
    Ok(Application::Applied(Applied::Patch {
        eval_root: eval_root.to_path_buf(),
        patch: patch_path,
        git,
    }))
}

/// The first line of git's stderr that says anything, cut to 300 characters.
fn first_line(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(300).collect())
        .unwrap_or_else(|| "git apply refused the patch".to_string())
}

/// Overwrite each destination with its source. Every destination is checked before any is
/// written, so a refused change leaves the environment as it was.
fn apply_replace(
    replace: &BTreeMap<String, String>,
    evals_dir: &Path,
    eval_root: &Path,
) -> Result<Application, PipelineError> {
    let mut pairs = Vec::with_capacity(replace.len());
    for (destination, source) in replace {
        validate_setup_relative("mutation_check destination path", destination)?;
        let source = resolve_mutation_source(source, evals_dir)?;
        if let Some(reason) = unusable_destination(eval_root, destination) {
            return Ok(Application::NotApplied(reason));
        }
        pairs.push((source, eval_root.join(destination)));
    }
    let mut injection = Injection::default();
    for (source, destination) in &pairs {
        if let Err(copy_error) = injection.copy_entry(source, destination) {
            return Err(match injection.restore() {
                Ok(()) => copy_error,
                Err(restore_error) => PipelineError::Message(format!(
                    "{copy_error}; and the task environment could not be restored: {restore_error}"
                )),
            });
        }
    }
    Ok(Application::Applied(Applied::Replace(injection)))
}

/// Why `destination` cannot be overwritten, when it cannot. The destination must be an existing
/// regular file that stays inside the environment: a `replace` never creates a file and never
/// writes through a link.
fn unusable_destination(eval_root: &Path, destination: &str) -> Option<String> {
    let path = eval_root.join(destination);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Some(format!(
                "{destination} does not exist in the task environment"
            ));
        }
        Err(error) => return Some(format!("{destination} could not be read: {error}")),
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Some(format!("{destination} is not a regular file"));
        }
        Ok(_) => {}
    }
    let inside = match (fs::canonicalize(&path), fs::canonicalize(eval_root)) {
        (Ok(path), Ok(root)) => path.starts_with(root),
        _ => false,
    };
    (!inside).then(|| format!("{destination} resolves outside the task environment"))
}

/// Resolve one `replace` source or `patch` file to its file under the suite directory
/// `evals_dir`. Digesting and applying share this, so they see the same file.
fn resolve_mutation_source(relative: &str, evals_dir: &Path) -> Result<PathBuf, PipelineError> {
    validate_setup_relative("mutation_check source path", relative)?;
    let source = evals_dir.join(relative);
    if !source.exists() {
        return Err(PipelineError::Message(format!(
            "mutation_check source not found during grading: {}",
            source.display()
        )));
    }
    if !source.is_file() {
        return Err(PipelineError::Message(format!(
            "mutation_check source is not a file: {}",
            source.display()
        )));
    }
    Ok(source)
}

/// Digest the content of every replacement file and patch the check uses, reference first, so
/// editing one re-runs the check. A missing source is the same error applying it would raise.
fn sources_digest(
    check: &AssertionMutationCheck,
    evals_dir: &Path,
) -> Result<String, PipelineError> {
    let mut buffer = Vec::new();
    for change in check.reference.iter().chain([&check.mutant]) {
        match change {
            MutationChange::Replace { replace } => {
                for source in replace.values() {
                    let path = resolve_mutation_source(source, evals_dir)?;
                    absorb_entry(&mut buffer, source, &path)?;
                }
            }
            MutationChange::Patch { patch } => {
                let path = resolve_mutation_source(patch, evals_dir)?;
                absorb_entry(&mut buffer, patch, &path)?;
            }
        }
    }
    Ok(crate::core::fs::fnv1a_hex(&buffer))
}

/// What one stage did.
enum StageRun {
    NotApplied(String),
    Ran {
        record: MutationStageRecord,
        end: StageEnd,
    },
}

/// Apply `change`, run the check's command, and take the change back on every outcome.
fn run_stage(
    stage: Stage,
    change: &MutationChange,
    check: &AssertionMutationCheck,
    evals_dir: &Path,
    location: CheckLocation<'_>,
    timeout_seconds: u64,
) -> Result<StageRun, PipelineError> {
    let applied = match apply_change(change, &check.id, evals_dir, location.eval_root)? {
        Application::NotApplied(reason) => return Ok(StageRun::NotApplied(reason)),
        Application::Applied(applied) => applied,
    };
    let ran = run_check_command(
        &MUTATION_CHECK,
        &check.id,
        &check.command,
        location,
        &BTreeMap::new(),
        Duration::from_secs(timeout_seconds),
    );
    // Undo on every outcome, then report the command's own error first.
    let undone = applied.undo();
    let run = settle_stage(&check.id, stage, location.eval_root, ran, undone)?;
    let end = stage_end(&run.outcome);
    let record = MutationStageRecord {
        exit_code: match end {
            StageEnd::Exited(code) => Some(code),
            _ => None,
        },
        stdout: truncate_diagnostic(&String::from_utf8_lossy(&run.stdout)),
        stderr: truncate_diagnostic(&String::from_utf8_lossy(&run.stderr)),
    };
    Ok(StageRun::Ran { record, end })
}

/// Combine what the command did with whether the change could be taken back. The command's own
/// error comes first; a failed restore is reported after it, never dropped, because the
/// environment is contaminated whichever way the command ended.
fn settle_stage(
    check_id: &str,
    stage: Stage,
    eval_root: &Path,
    ran: Result<CapturedRun, PipelineError>,
    undone: Result<(), PipelineError>,
) -> Result<CapturedRun, PipelineError> {
    let contamination = |error: PipelineError| {
        format!(
            "mutation_check '{check_id}' could not restore the task environment {} after its {} run: {error}; the environment is contaminated and must not be graded further",
            eval_root.display(),
            stage.name()
        )
    };
    match (ran, undone) {
        (Ok(run), Ok(())) => Ok(run),
        (Err(command_error), Ok(())) => Err(command_error),
        (Ok(_), Err(error)) => Err(PipelineError::Message(contamination(error))),
        (Err(command_error), Err(error)) => Err(PipelineError::Message(format!(
            "{command_error}; and {}",
            contamination(error)
        ))),
    }
}

/// A verdict that is neither a kill nor a survival.
fn unverifiable(
    kind: CheckUnverifiable,
    evidence: String,
    reference: Option<MutationStageRecord>,
    mutant: Option<MutationStageRecord>,
) -> MutationVerdict {
    MutationVerdict {
        passed: false,
        evidence,
        unverifiable: Some(kind),
        reference,
        mutant,
    }
}

/// Run the optional reference, then the mutant, in one task environment. The environment is
/// back as the agent left it before each stage and before this returns.
fn execute_mutation_check(
    check: &AssertionMutationCheck,
    evals_dir: &Path,
    eval_root: &Path,
    outputs_dir: &Path,
    diff_scope_path: Option<&Path>,
) -> Result<MutationVerdict, PipelineError> {
    let timeout = check
        .timeout_seconds
        .unwrap_or(DEFAULT_CHECK_TIMEOUT_SECONDS);
    let location = CheckLocation {
        eval_root,
        task_root: None,
        outputs_dir,
        diff_scope_path,
    };
    let run = |stage, change| run_stage(stage, change, check, evals_dir, location, timeout);

    let mut reference_record = None;
    if let Some(reference) = &check.reference {
        let (record, end) = match run(Stage::Reference, reference)? {
            StageRun::NotApplied(reason) => {
                return Ok(unverifiable(
                    CheckUnverifiable::CouldNotRun,
                    format!("reference does not apply: {reason}"),
                    None,
                    None,
                ));
            }
            StageRun::Ran { record, end } => (record, end),
        };
        match judge_stage(Stage::Reference, end, timeout) {
            StageVerdict::Unverifiable(kind, evidence) => {
                return Ok(unverifiable(kind, evidence, Some(record), None));
            }
            StageVerdict::NonZero(code) => {
                return Ok(unverifiable(
                    CheckUnverifiable::Inconclusive,
                    format!(
                        "inconclusive: the command exited {code} on the reference implementation, so its failure on the mutant proves nothing"
                    ),
                    Some(record),
                    None,
                ));
            }
            StageVerdict::Zero => reference_record = Some(record),
        }
    }

    let (record, end) = match run(Stage::Mutant, &check.mutant)? {
        StageRun::NotApplied(reason) => {
            return Ok(unverifiable(
                CheckUnverifiable::CouldNotRun,
                format!("mutant does not apply: {reason}"),
                reference_record,
                None,
            ));
        }
        StageRun::Ran { record, end } => (record, end),
    };
    Ok(match judge_stage(Stage::Mutant, end, timeout) {
        StageVerdict::Unverifiable(kind, evidence) => {
            unverifiable(kind, evidence, reference_record, Some(record))
        }
        StageVerdict::Zero => MutationVerdict {
            passed: false,
            evidence: "mutant survived: the command exited 0 with the mutant applied".to_string(),
            unverifiable: None,
            reference: reference_record,
            mutant: Some(record),
        },
        StageVerdict::NonZero(code) => MutationVerdict {
            passed: true,
            evidence: format!("mutant killed: the command exited {code} with the mutant applied"),
            unverifiable: None,
            reference: reference_record,
            mutant: Some(record),
        },
    })
}

#[cfg(test)]
mod tests;
