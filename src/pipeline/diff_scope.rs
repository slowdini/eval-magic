//! Deterministic final-environment diff metrics, measured with Git.
//!
//! Every task environment is a Git repository marked with [`BASELINE_REF`] at
//! the state the agent started from, so the difference between that ref and the
//! finished working tree *is* the measurement. Nothing is copied and nothing is
//! walked: Git already knows what changed, and it knows it while honoring the
//! codebase's own `.gitignore` and the runner's exclusion of what the framework
//! itself owns (its outputs dir and the task-local scratch directory dispatch
//! prompts designate — see [`crate::sandbox::framework_owned_entries`]).
//!
//! Worktrees and branches the agent moved are not in that working tree; they are
//! measured as diffs of their own (see `other_diffs`).

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::core::fs::write_json;
use crate::core::{BASELINE_REF, IsolatedGit};
use crate::pipeline::error::PipelineError;

/// The diff-scope record's file name, in the cell directory beside the patches it names.
pub const RESULT_FILE: &str = "diff-scope.json";
/// The diff itself, beside the metrics that summarize it. Named in the record
/// rather than only known by convention, so a reader of `diff-scope.json` can
/// find it without knowing this constant.
pub const PATCH_FILE: &str = "diff.patch";
/// How much of a run's diff is captured. A safety valve against an agent that
/// rewrites a whole tree, not a judging budget — a realistic task diff is far
/// below it, and bounding evidence for a judge is a separate concern.
const PATCH_BYTE_LIMIT: usize = 1_048_576;
/// The largest modified file whose text is kept.
const FINAL_CONTENT_FILE_BYTE_LIMIT: u64 = 16 * 1024;
/// How many modified files one run keeps the text of, over all its diffs.
const FINAL_CONTENT_MAX_FILES: usize = 64;
/// How many bytes of modified-file text one run keeps, over all its diffs.
const FINAL_CONTENT_RUN_BYTE_LIMIT: u64 = 96 * 1024;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffScopeMetrics {
    pub files_touched: u64,
    pub lines_added: u64,
    pub lines_removed: u64,
    pub hunks: u64,
}

/// One run's complete diff evidence: the totals, and one entry per diff.
///
/// Written as `diff-scope.json`. The counters stay flattened at the top level —
/// they are what `benchmark.json` aggregates and what a `diff_scope` assertion
/// grades, and a reader that wants only those can still deserialize
/// [`DiffScopeMetrics`] straight from this artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffScopeRecord {
    /// Totals over [`diffs`](Self::diffs).
    #[serde(flatten)]
    pub metrics: DiffScopeMetrics,
    /// One entry per diff. The first is the environment's.
    pub diffs: Vec<DiffRecord>,
    /// Worktrees (by path) and branches (by full ref name) that moved but were
    /// left unmeasured because the run exceeded the cap on other diffs, in diff
    /// order. Absent when nothing was left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<String>,
    /// Sources hidden by diff accounting that can still have distinct commits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_results: Vec<ResultCandidate>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub extra_results_truncated: bool,
}

/// A checkout or branch as it stood when its diff was measured. Names are
/// labels only. The objects live in the task repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultCandidate {
    pub kind: DiffKind,
    pub name: String,
    pub head: String,
    pub tree: String,
    pub changed: bool,
}

impl From<&DiffRecord> for ResultCandidate {
    fn from(diff: &DiffRecord) -> Self {
        Self {
            kind: diff.kind,
            name: diff.name.clone(),
            head: diff.head.clone(),
            tree: diff.tree.clone(),
            changed: !diff.files.is_empty(),
        }
    }
}

impl DiffScopeRecord {
    /// A record whose totals are the saturating sums of the diffs' counters and
    /// which omits nothing.
    pub fn from_diffs(diffs: Vec<DiffRecord>) -> Self {
        let metrics = diffs
            .iter()
            .fold(DiffScopeMetrics::default(), |total, diff| {
                DiffScopeMetrics {
                    files_touched: total
                        .files_touched
                        .saturating_add(diff.metrics.files_touched),
                    lines_added: total.lines_added.saturating_add(diff.metrics.lines_added),
                    lines_removed: total
                        .lines_removed
                        .saturating_add(diff.metrics.lines_removed),
                    hunks: total.hunks.saturating_add(diff.metrics.hunks),
                }
            });
        Self {
            metrics,
            diffs,
            omitted: Vec::new(),
            extra_results: Vec::new(),
            extra_results_truncated: false,
        }
    }
}

/// Where a diff's source lives, in result selection order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    /// The task environment's working tree.
    Environment,
    /// A linked worktree other than the environment root.
    Worktree,
    /// A local branch or `refs/stash` that moved past the baseline and is
    /// checked out nowhere.
    Ref,
}

impl DiffKind {
    /// The kind as it is spelled in `diff-scope.json` and in patch file names.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            DiffKind::Environment => "environment",
            DiffKind::Worktree => "worktree",
            DiffKind::Ref => "ref",
        }
    }
}

/// One tree measured against a base commit.
///
/// `git diff <base> <tree>`, run inside the environment, reproduces
/// [`patch`](Self::patch).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffRecord {
    pub kind: DiffKind,
    /// `.` for the environment; for a worktree, its path relative to the environment
    /// root (absolute when it lies outside); for a ref, its full ref name.
    pub name: String,
    /// Short branch name the diff's source was on; absent when detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Commit the diff is measured from.
    pub base: String,
    /// Commit the diff's source sat on.
    pub head: String,
    /// Tree measured.
    pub tree: String,
    #[serde(flatten)]
    pub metrics: DiffScopeMetrics,
    /// Every changed file, ordered by path as Git reports them.
    pub files: Vec<ChangedFile>,
    pub patch: PatchRecord,
}

impl DiffRecord {
    /// How a diff is named where a reader must tell it from the environment's:
    /// `None` for the environment, ``worktree <name>`` or ``ref <name>``
    /// otherwise.
    pub fn source_label(&self) -> Option<String> {
        match self.kind {
            DiffKind::Environment => None,
            DiffKind::Worktree => Some(format!("worktree {}", self.name)),
            DiffKind::Ref => Some(format!("ref {}", self.name)),
        }
    }
}

#[cfg(test)]
impl DiffRecord {
    /// A diff with placeholder ids (forty zeros), an empty `diff.patch`, and
    /// counters summed from `files`; hunks stay zero.
    pub(crate) fn fixture(kind: DiffKind, name: &str, files: Vec<ChangedFile>) -> Self {
        let zero = "0".repeat(40);
        Self {
            kind,
            name: name.to_string(),
            branch: None,
            base: zero.clone(),
            head: zero.clone(),
            tree: zero,
            metrics: DiffScopeMetrics {
                files_touched: files.len() as u64,
                lines_added: files.iter().map(|file| file.lines_added).sum(),
                lines_removed: files.iter().map(|file| file.lines_removed).sum(),
                hunks: 0,
            },
            files,
            patch: PatchRecord {
                path: PATCH_FILE.to_string(),
                bytes: 0,
                truncated: false,
            },
        }
    }
}

/// One file the task changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    /// Path relative to the diff's own root, spelled with forward slashes as Git
    /// spells it.
    pub path: String,
    pub status: ChangeStatus,
    pub lines_added: u64,
    pub lines_removed: u64,
    /// The file's final text, captured with the diff. Present only for a modified
    /// regular file (new mode `100644` or `100755`): an added file's text is in
    /// the patch, and a deleted file, symlink or gitlink has no text to keep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_content: Option<FinalContent>,
}

/// The final text of one modified file, or why it was not kept.
///
/// Captured when the diff is measured, because the environment can be gone
/// when a judge reads the evidence, and held-out setup files have been injected
/// into it by then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FinalContent {
    /// The whole file, as valid UTF-8 without a NUL byte. `bytes` is its size.
    Text { bytes: u64, text: String },
    /// The text was not kept. `bytes` is the blob's size.
    Omitted {
        bytes: u64,
        omitted: ContentOmission,
    },
}

/// Why a modified file's text was not kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentOmission {
    /// The file is over [`FINAL_CONTENT_FILE_BYTE_LIMIT`].
    TooLarge,
    /// The file is not valid UTF-8, or it contains a NUL byte.
    NotText,
    /// The run had already kept [`FINAL_CONTENT_MAX_FILES`] files or
    /// [`FINAL_CONTENT_RUN_BYTE_LIMIT`] bytes, so the file was not examined.
    RunCap,
}

/// What happened to a changed file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
}

/// Where a run's patch is and whether it is the whole diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchRecord {
    /// Name of the patch file beside this record.
    pub path: String,
    pub bytes: u64,
    /// True when the diff exceeded the cap and the file carries a marker in
    /// place of the rest. A grader reading a truncated patch is reading part of
    /// the story, and has to be able to tell.
    pub truncated: bool,
}

impl DiffScopeMetrics {
    pub fn lines_changed(self) -> u64 {
        self.lines_added.saturating_add(self.lines_removed)
    }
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
    run_record_path: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DiffScopeSummary {
    pub measured: usize,
    pub reused: usize,
    pub missing_baseline: usize,
    pub shared_environment: usize,
    /// Per-task detail behind the counters above (which task lacked an
    /// `eval_root`, a baseline, or had a shared environment). Collected here
    /// rather than printed so the stage stays silent and the CLI owns every
    /// user-facing line.
    pub warnings: Vec<String>,
}

pub fn measure_iteration_diff_scopes(
    iteration_dir: &Path,
) -> Result<DiffScopeSummary, PipelineError> {
    measure_diff_scopes(iteration_dir, |_| false)
}

pub(crate) fn measure_grade_diff_scopes(
    iteration_dir: &Path,
    evals: &crate::core::EvalsConfig,
) -> Result<DiffScopeSummary, PipelineError> {
    measure_diff_scopes(iteration_dir, |eval_id| {
        evals.evals.iter().any(|eval| {
            eval.id == eval_id
                && super::grade::has_planning_check(eval.assertions.as_deref().unwrap_or_default())
        })
    })
}

fn measure_diff_scopes(
    iteration_dir: &Path,
    planning_eval: impl Fn(&str) -> bool,
) -> Result<DiffScopeSummary, PipelineError> {
    let dispatch_path = iteration_dir.join("dispatch.json");
    // Legacy and hand-authored iterations may contain run records without a
    // dispatch manifest. They remain gradeable; only an explicit diff_scope
    // assertion makes the missing measurement a finalize-time error.
    if !dispatch_path.exists() {
        return Ok(DiffScopeSummary::default());
    }
    let dispatch: DispatchFile = serde_json::from_str(&fs::read_to_string(&dispatch_path)?)?;
    let root_counts: HashMap<String, usize> = dispatch
        .tasks
        .iter()
        .filter_map(|task| task.eval_root.as_deref())
        .fold(HashMap::new(), |mut counts, root| {
            *counts.entry(root.to_string()).or_default() += 1;
            counts
        });
    let mut summary = DiffScopeSummary::default();

    for task in dispatch.tasks {
        let run_record_path = Path::new(&task.run_record_path);
        let run_dir = run_record_path.parent().ok_or_else(|| {
            PipelineError::Message(format!(
                "diff-scope task has no run directory in run_record_path: {}",
                task.run_record_path
            ))
        })?;
        if !run_record_path.exists() {
            continue;
        }
        if planning_eval(&task.eval_id)
            && super::record_runs::partial::has_partial_planning_capture(
                run_dir,
                run_record_path,
                &crate::core::capture_attempt::CaptureTask::new(
                    &task.eval_id,
                    &task.condition,
                    task.run_index,
                ),
            )?
        {
            continue;
        }
        let result_path = run_dir.join(RESULT_FILE);
        if result_path.exists() {
            let value = serde_json::from_str(&fs::read_to_string(&result_path)?)?;
            crate::validation::validate_against_schema::<DiffScopeMetrics>(
                crate::validation::SchemaName::DiffScope,
                &value,
                &result_path.to_string_lossy(),
            )?;
            summary.reused += 1;
            continue;
        }
        let run_label = task
            .run_index
            .map(|run| format!("/run-{run}"))
            .unwrap_or_default();
        let Some(eval_root) = task.eval_root.as_deref() else {
            summary.warnings.push(format!(
                "{}/{}{run_label} has no eval_root — diff-scope unavailable; rebuild the iteration to capture metrics",
                task.eval_id, task.condition
            ));
            summary.missing_baseline += 1;
            continue;
        };
        if root_counts.get(eval_root).copied().unwrap_or_default() != 1 {
            summary.warnings.push(format!(
                "{}/{}{run_label} shares eval_root with another task — diff-scope unavailable; rebuild the iteration for task-scoped environments",
                task.eval_id, task.condition
            ));
            summary.shared_environment += 1;
            continue;
        }
        if !has_baseline(Path::new(eval_root))? {
            summary.warnings.push(format!(
                "{}/{}{run_label} has no {BASELINE_REF} in its environment — diff-scope unavailable; the environment was removed, or the iteration predates the baseline ref and needs rebuilding",
                task.eval_id, task.condition
            ));
            summary.missing_baseline += 1;
            continue;
        }
        if run_dir.join("command-checks").exists() {
            return Err(PipelineError::Message(format!(
                "cannot capture diff scope for {}/{}{run_label} after command checks have run; rebuild the iteration",
                task.eval_id, task.condition
            )));
        }
        if run_dir.join("mutation-checks").exists() {
            return Err(PipelineError::Message(format!(
                "cannot capture diff scope for {}/{}{run_label} after mutation checks have run; rebuild the iteration",
                task.eval_id, task.condition
            )));
        }

        let record = measure_task_diff(Path::new(eval_root), run_dir)?;
        if !record.omitted.is_empty() {
            summary.warnings.push(format!(
                "{}/{}{run_label} left more than {} other worktrees and branches — {} not diffed and named under omitted in {RESULT_FILE}",
                task.eval_id,
                task.condition,
                other_diffs::MAX_OTHER_DIFFS,
                record.omitted.len()
            ));
        }
        crate::validation::validate_against_schema::<DiffScopeRecord>(
            crate::validation::SchemaName::DiffScope,
            &serde_json::to_value(&record)?,
            &result_path.to_string_lossy(),
        )?;
        write_json(&result_path, &record)?;
        summary.measured += 1;
    }
    Ok(summary)
}

/// Whether `eval_root` still carries the ref a measurement is taken against.
///
/// False for a torn-down environment, a root that is not a repository, and an
/// iteration built before the baseline ref existed — all reported gaps rather
/// than failures, so one unmeasurable task does not stop the stage. A host that
/// cannot give git an isolated configuration is a different thing entirely, and
/// errors rather than being reported as one more missing baseline.
fn has_baseline(eval_root: &Path) -> Result<bool, PipelineError> {
    let git = IsolatedGit::new().map_err(PipelineError::Message)?;
    Ok(git
        .run(
            eval_root,
            &["rev-parse", "--verify", "--quiet", BASELINE_REF],
            &[],
        )
        .status
        == Some(0))
}

/// What one diff is measuring and where git runs for it.
struct DiffTarget<'a> {
    kind: DiffKind,
    name: &'a str,
    branch: Option<&'a str>,
    /// Directory git runs in: the working tree being measured, or the
    /// environment root for a diff of a commit.
    cwd: &'a Path,
    /// Commit the diff is measured from.
    base: &'a str,
    /// Commit the diff's source sits on.
    head: &'a str,
    /// `:(exclude,literal)` pathspecs for the linked worktrees nested below
    /// `cwd`, so each is measured as its own diff and not as a file of this one.
    exclude: &'a [String],
}

/// What Git reports about one diff, before it is written anywhere.
struct DiffOutput {
    files: Vec<ChangedFile>,
    /// The modified regular files of `files` whose text may be kept.
    candidates: Vec<CaptureCandidate>,
    metrics: DiffScopeMetrics,
    patch: Vec<u8>,
}

/// A modified regular file whose final text may be kept.
struct CaptureCandidate {
    /// Position in the diff's `files`.
    index: usize,
    /// The file's blob in the measured tree.
    oid: String,
}

/// What one run has left to spend on final file text, over all its diffs.
struct ContentBudget {
    files_left: usize,
    bytes_left: u64,
}

impl ContentBudget {
    fn new() -> Self {
        Self {
            files_left: FINAL_CONTENT_MAX_FILES,
            bytes_left: FINAL_CONTENT_RUN_BYTE_LIMIT,
        }
    }
}

/// One measured tree and what differs between it and the base.
struct Measured {
    tree: String,
    output: DiffOutput,
}

/// Measure the final environment against the state the agent started from, and
/// every worktree and branch the agent moved.
///
/// The environment is measured from the commit [`BASELINE_REF`] names and from
/// the commit `HEAD` sits on, which differ when the agent committed. Git
/// supplies the metrics through [`measure_working_tree`]. Linked worktrees
/// nested below the environment root are left out of its `git add` and measured
/// on their own by [`other_diffs::measure_other_diffs`], so a worktree never
/// shows up as one touched file.
fn measure_task_diff(eval_root: &Path, run_dir: &Path) -> Result<DiffScopeRecord, PipelineError> {
    let git = IsolatedGit::new().map_err(PipelineError::Message)?;
    let base = resolve_commit(&git, eval_root, BASELINE_REF)?;
    // `HEAD` is unborn after `git checkout --orphan`: there is no commit to
    // name, so the diff's source is taken to sit on the baseline.
    let head = resolve_commit(&git, eval_root, "HEAD").unwrap_or_else(|_| base.clone());
    let branch = current_branch(&git, eval_root);
    // Git prints canonical paths, which differ from the caller's spelling of
    // the root when it sits behind a symlink (macOS temp directories do), so
    // every comparison between the two uses the canonical form.
    let canonical_root = fs::canonicalize(eval_root)?;
    let listing = other_diffs::list_worktrees(&git, eval_root)?;
    let exclude = other_diffs::nested_excludes(&canonical_root, &listing.linked);
    let target = DiffTarget {
        kind: DiffKind::Environment,
        name: ".",
        branch: branch.as_deref(),
        cwd: eval_root,
        base: &base,
        head: &head,
        exclude: &exclude,
    };
    let measured = measure_working_tree(&git, &target)?;
    let environment_tree = measured.tree.clone();
    // One budget for the whole run: the environment spends first, then each
    // worktree and ref in diff order.
    let mut budget = ContentBudget::new();
    let environment = finish_diff(&git, run_dir, &target, PATCH_FILE, measured, &mut budget)?;

    let others = other_diffs::measure_other_diffs(
        &git,
        &other_diffs::OtherDiffContext {
            eval_root,
            canonical_root: &canonical_root,
            run_dir,
            baseline: &base,
            environment_tree: &environment_tree,
            listing: &listing,
        },
        &mut budget,
    )?;
    let mut diffs = vec![environment];
    diffs.extend(others.diffs);
    let mut record = DiffScopeRecord::from_diffs(diffs);
    record.omitted = others.omitted;
    record.extra_results = others.extra_results;
    record.extra_results_truncated = others.extra_results_truncated;
    Ok(record)
}

/// Measure the working tree at `target.cwd` against `target.base`.
///
/// A scratch index seeded from the base commit, brought up to the working tree,
/// is exactly "everything the agent changed". Creations, modifications, and
/// deletions all fall out of one `git add`, and untracked creations are not
/// missed.
///
/// The scratch index lives outside the repository so the environment's own index
/// and `HEAD` are untouched — an eval may legitimately have run `git` itself. The
/// blobs `git add` writes do land in the environment's object store; measurement
/// runs post-dispatch against a disposable artifact, and re-running it over the
/// same working tree yields the same tree, so that is harmless.
fn measure_working_tree(
    git: &IsolatedGit,
    target: &DiffTarget<'_>,
) -> Result<Measured, PipelineError> {
    let scratch = tempfile::TempDir::new()?;
    let index = scratch.path().join("index").to_string_lossy().into_owned();
    let env = [("GIT_INDEX_FILE", index.as_str())];

    // The commit id, not a ref name, so what is measured is what is recorded
    // even if the ref moves afterwards.
    git_checked(git, target.cwd, &["read-tree", target.base], &env)?;
    // Unforced, so the codebase's own `.gitignore` and the `.git/info/exclude`
    // entries for the framework-owned paths all hold — the same rules the
    // baseline commit was built under. A path the runner force-added despite
    // those rules is already tracked by `read-tree`, and stays measured.
    let mut add = vec!["add", "--all", "--", "."];
    add.extend(target.exclude.iter().map(String::as_str));
    git_checked(git, target.cwd, &add, &env)?;
    let tree = git_checked(git, target.cwd, &["write-tree"], &env)?;
    let tree = String::from_utf8_lossy(&tree).trim().to_string();

    let output = diff_output(git, target.cwd, target.base, &tree, &env)?;
    Ok(Measured { tree, output })
}

/// Measure the tree of the commit `target.head` names against `target.base`.
///
/// For work that exists only as commits — a branch or stash checked out
/// nowhere — there is no working tree to index, so the commit's own tree is the
/// measured one and no scratch index is needed.
fn measure_commit(git: &IsolatedGit, target: &DiffTarget<'_>) -> Result<Measured, PipelineError> {
    let peeled = format!("{}^{{tree}}", target.head);
    let tree = git_checked(git, target.cwd, &["rev-parse", "--verify", &peeled], &[])?;
    let tree = String::from_utf8_lossy(&tree).trim().to_string();
    let output = diff_output(git, target.cwd, target.base, &tree, &[])?;
    Ok(Measured { tree, output })
}

/// Everything Git says about the difference between two trees: the changed
/// files and their counters, and the patch.
fn diff_output(
    git: &IsolatedGit,
    cwd: &Path,
    base: &str,
    to: &str,
    env: &[(&str, &str)],
) -> Result<DiffOutput, PipelineError> {
    let numstat = git_checked(git, cwd, &diff_args(&["--numstat", "-z"], base, to), env)?;
    let raw = git_checked(
        git,
        cwd,
        &diff_args(&["--raw", "-z", "--no-abbrev"], base, to),
        env,
    )?;
    let zero_context = git_checked(git, cwd, &diff_args(&["--unified=0"], base, to), env)?;
    let (files, candidates) = changed_files(&numstat, &raw)?;
    let metrics = DiffScopeMetrics {
        files_touched: files.len() as u64,
        lines_added: files.iter().map(|file| file.lines_added).sum(),
        lines_removed: files.iter().map(|file| file.lines_removed).sum(),
        hunks: count_hunks(&zero_context),
    };
    let patch = git_checked(git, cwd, &diff_args(&["--unified=3"], base, to), env)?;
    Ok(DiffOutput {
        files,
        candidates,
        metrics,
        patch,
    })
}

/// Cap and write the patch as `run_dir/patch_name`, keep the final text of the
/// modified files within `budget`, and assemble the record that points at them.
///
/// Called only for a diff the run keeps, so a dropped diff spends none of the
/// budget.
fn finish_diff(
    git: &IsolatedGit,
    run_dir: &Path,
    target: &DiffTarget<'_>,
    patch_name: &str,
    measured: Measured,
    budget: &mut ContentBudget,
) -> Result<DiffRecord, PipelineError> {
    let Measured { tree, mut output } = measured;
    capture_final_content(
        git,
        target.cwd,
        &mut output.files,
        &output.candidates,
        budget,
    )?;
    let (captured, truncated) = truncate_patch(&output.patch, PATCH_BYTE_LIMIT);
    fs::write(run_dir.join(patch_name), &captured)?;
    Ok(DiffRecord {
        kind: target.kind,
        name: target.name.to_string(),
        branch: target.branch.map(str::to_string),
        base: target.base.to_string(),
        head: target.head.to_string(),
        tree,
        metrics: output.metrics,
        files: output.files,
        patch: PatchRecord {
            path: patch_name.to_string(),
            bytes: captured.len() as u64,
            truncated,
        },
    })
}

/// The commit `revision` names in the repository at `cwd`, as a full object id.
fn resolve_commit(git: &IsolatedGit, cwd: &Path, revision: &str) -> Result<String, PipelineError> {
    let peeled = format!("{revision}^{{commit}}");
    let id = git_checked(
        git,
        cwd,
        &["rev-parse", "--verify", "--quiet", &peeled],
        &[],
    )?;
    Ok(String::from_utf8_lossy(&id).trim().to_string())
}

/// The short name of the branch `HEAD` is on, or `None` when it is detached.
///
/// Run unchecked: `git symbolic-ref` exits 1 for a detached `HEAD`, which is a
/// normal state rather than a failure.
fn current_branch(git: &IsolatedGit, cwd: &Path) -> Option<String> {
    let output = git.run(cwd, &["symbolic-ref", "--quiet", "--short", "HEAD"], &[]);
    if output.status != Some(0) {
        return None;
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// `patch` capped at `limit`, cut on a line boundary so the last diff line kept
/// is whole, with a marker in place of the rest.
///
/// The marker is unconditional once the cap is crossed: a patch that stops
/// early and does not say so reads as a complete, smaller diff, and a grader
/// would draw the wrong conclusion from it. A single line longer than the whole
/// cap has no boundary to cut on, so it is cut at the cap — an uncapped
/// artifact is the thing being prevented.
fn truncate_patch(patch: &[u8], limit: usize) -> (Vec<u8>, bool) {
    if patch.len() <= limit {
        return (patch.to_vec(), false);
    }
    let head = &patch[..limit];
    let end = match head.iter().rposition(|byte| *byte == b'\n') {
        Some(newline) => newline + 1,
        None => limit,
    };
    let mut captured = patch[..end].to_vec();
    captured.extend_from_slice(
        format!(
            "[eval-magic] patch truncated at {limit} bytes of {}; the remainder is not captured\n",
            patch.len()
        )
        .as_bytes(),
    );
    (captured, true)
}

/// A diff of `base` against `to`, with every configurable influence on the
/// numbers pinned.
///
/// `--no-renames` because `diff.renames` defaults on: a detected rename reports
/// one entry with no line changes, where a rename is two touched files — one
/// created and one deleted. `--no-ext-diff` and `--no-textconv` keep a sourced
/// codebase's `.gitattributes` from deciding what a measurement sees.
fn diff_args<'a>(format: &[&'a str], base: &'a str, to: &'a str) -> Vec<&'a str> {
    let mut args = vec!["diff", "--no-renames", "--no-ext-diff", "--no-textconv"];
    args.extend_from_slice(format);
    args.push(base);
    args.push(to);
    args
}

/// Keep the final text of each candidate that fits what is left of `budget`.
///
/// The decision runs from cheap to costly. The blob's size comes first, so a
/// file over the limit, or one past the run's cap, is never read; an agent can
/// modify a file of any size. A blob that is read and is not text spends
/// nothing. A file past the run's cap is recorded without being examined, so a
/// binary one reads as `run_cap` rather than `not_text`.
///
/// `cwd` is the directory the diff was measured in. A repository's worktrees
/// share one object database, so it holds every blob the diff names.
fn capture_final_content(
    git: &IsolatedGit,
    cwd: &Path,
    files: &mut [ChangedFile],
    candidates: &[CaptureCandidate],
    budget: &mut ContentBudget,
) -> Result<(), PipelineError> {
    for candidate in candidates {
        let size = git_checked(git, cwd, &["cat-file", "-s", &candidate.oid], &[])?;
        let bytes: u64 = String::from_utf8_lossy(&size).trim().parse().map_err(|_| {
            PipelineError::Message(format!("could not read the size of blob {}", candidate.oid))
        })?;
        let omitted = |omitted| FinalContent::Omitted { bytes, omitted };
        let content = if bytes > FINAL_CONTENT_FILE_BYTE_LIMIT {
            omitted(ContentOmission::TooLarge)
        } else if budget.files_left == 0 || bytes > budget.bytes_left {
            omitted(ContentOmission::RunCap)
        } else {
            let blob = git_checked(git, cwd, &["cat-file", "blob", &candidate.oid], &[])?;
            match String::from_utf8(blob) {
                Ok(text) if !text.contains('\0') => {
                    budget.files_left -= 1;
                    budget.bytes_left -= bytes;
                    FinalContent::Text { bytes, text }
                }
                _ => omitted(ContentOmission::NotText),
            }
        };
        files[candidate.index].final_content = Some(content);
    }
    Ok(())
}

/// Every changed file, from the two views Git offers of one diff, and the ones
/// whose text may be kept.
///
/// `--numstat -z` carries the line counts as `added\tremoved\tpath` per record;
/// `--raw -z --no-abbrev` carries `:old-mode new-mode old-id new-id status`
/// and the path as a pair of fields. Neither format offers both, and no single
/// `git diff` invocation emits both, so they are joined by path here. A
/// candidate is a modified file (status `M`) whose new mode is a regular file;
/// a type change, a symlink and a gitlink have no text to keep.
fn changed_files(
    numstat: &[u8],
    raw: &[u8],
) -> Result<(Vec<ChangedFile>, Vec<CaptureCandidate>), PipelineError> {
    // Keyed by the same lossy conversion the numstat side uses. A path Git spells
    // in bytes that are not UTF-8 has to reach both sides identically, or it
    // joins against nothing and loses its status.
    let mut entries: HashMap<String, (ChangeStatus, Option<String>)> = HashMap::new();
    let mut fields = raw
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty());
    while let (Some(meta), Some(path)) = (fields.next(), fields.next()) {
        let text = String::from_utf8_lossy(meta);
        let columns: Vec<&str> = text
            .strip_prefix(':')
            .map(|rest| rest.split(' ').collect())
            .unwrap_or_default();
        let [_, new_mode, _, new_id, status] = columns[..] else {
            return Err(PipelineError::Message(format!(
                "could not read a diff-scope raw record: {text:?}"
            )));
        };
        let regular = matches!(new_mode, "100644" | "100755");
        entries.insert(
            String::from_utf8_lossy(path).into_owned(),
            (
                change_status(status.as_bytes()),
                (status == "M" && regular).then(|| new_id.to_string()),
            ),
        );
    }

    let mut files = Vec::new();
    let mut candidates = Vec::new();
    for record in numstat.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(record);
        let mut columns = text.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) =
            (columns.next(), columns.next(), columns.next())
        else {
            return Err(PipelineError::Message(format!(
                "could not read a diff-scope numstat record: {text:?}"
            )));
        };
        let entry = entries.get(path);
        if let Some((_, Some(new_id))) = entry {
            candidates.push(CaptureCandidate {
                index: files.len(),
                oid: new_id.clone(),
            });
        }
        files.push(ChangedFile {
            path: path.to_string(),
            status: entry.map_or(ChangeStatus::Modified, |(status, _)| *status),
            lines_added: parse_count(added, &text)?,
            lines_removed: parse_count(removed, &text)?,
            final_content: None,
        });
    }
    Ok((files, candidates))
}

/// Git's status letter for a path. Renames and copies are off, and a tree diff
/// has no unmerged entries, so what remains beyond added and deleted is a change
/// to a path that existed before — a content edit, a mode change, or a swap
/// between a file and a symlink.
fn change_status(letter: &[u8]) -> ChangeStatus {
    match letter.first() {
        Some(b'A') => ChangeStatus::Added,
        Some(b'D') => ChangeStatus::Deleted,
        _ => ChangeStatus::Modified,
    }
}

fn parse_count(field: &str, record: &str) -> Result<u64, PipelineError> {
    if field == "-" {
        return Ok(0);
    }
    field.parse().map_err(|_| {
        PipelineError::Message(format!(
            "could not read a diff-scope line count from {record:?}"
        ))
    })
}

/// Contiguous non-equal groups, with zero context: at `--unified=0` every `@@`
/// header is one such group. No content line can be mistaken for one — a diff
/// prefixes those with `+`, `-`, or a space.
fn count_hunks(patch: &[u8]) -> u64 {
    patch
        .split(|byte| *byte == b'\n')
        .filter(|line| line.starts_with(b"@@"))
        .count() as u64
}

pub(super) fn git_checked(
    git: &IsolatedGit,
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<Vec<u8>, PipelineError> {
    let output = git.run(cwd, args, env);
    if output.status == Some(0) {
        return Ok(output.stdout);
    }
    Err(PipelineError::Message(format!(
        "git {} failed in {}: {}",
        args.join(" "),
        cwd.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

mod other_diffs;
mod patch_record;

pub use patch_record::diff_scope_from_patch;

#[cfg(test)]
mod other_diff_tests;
#[cfg(test)]
mod patch_record_tests;
#[cfg(test)]
pub(crate) mod tests;
