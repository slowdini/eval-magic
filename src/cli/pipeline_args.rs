//! Arguments and help text for dispatch, ingest, record-runs and grade.

use clap::Args;

use super::args::CommonArgs;

/// `record-runs`: the shared target flags plus `--overwrite`.
#[derive(Debug, Args)]
pub struct RecordRunsArgs {
    #[command(flatten)]
    pub common: CommonArgs,
    /// Regenerate run.json and timing.json for every task, replacing existing ones.
    ///
    /// Without it, an existing `run.json` is kept and `timing.json` is only backfilled
    /// where missing. Regenerating refreshes observation evidence and the effective
    /// reader digest. Use this to reingest old records after parser changes or
    /// a completed new dispatch attempt. A partial is reused only for its attempt.
    #[arg(long)]
    pub overwrite: bool,
}

/// `grade` adds a finalize flag and `--overwrite` on top of the common set.
#[derive(Debug, Args)]
pub struct GradeArgs {
    #[command(flatten)]
    pub common: CommonArgs,
    /// Run every command check and mutation check again, even one whose cached result still
    /// matches. Checks with `result` reuse captured Git objects even if the original
    /// branch or working directory has changed. This does not recapture diff scope.
    ///
    /// Judge verdicts are not affected (re-judge with `dispatch --judges --overwrite`);
    /// not accepted with --finalize.
    #[arg(long, conflicts_with = "finalize")]
    pub overwrite: bool,
    /// Merge judge responses instead of emitting judge tasks.
    #[arg(long)]
    pub finalize: bool,
}

#[derive(Debug, Args)]
pub struct DispatchArgs {
    #[command(flatten)]
    pub common: CommonArgs,
    /// Dispatch only these zero-based `tasks[]` indices; repeatable. Every task
    /// in the plan by default.
    #[arg(long = "task-index")]
    pub task_index: Vec<usize>,
    /// Stop a task that runs longer than this many seconds and record it as
    /// timed out, so one hung dispatch cannot stall the campaign. The harness and
    /// the processes it started get SIGTERM, then SIGKILL if any are left after 5
    /// seconds. `0` disables the deadline entirely.
    #[arg(long, default_value_t = 1800, value_name = "SECONDS")]
    pub timeout: u64,
    /// How many tasks to dispatch at once. Each task owns a private environment,
    /// so they are independent.
    #[arg(long, default_value_t = 4, value_parser = clap::value_parser!(u32).range(1..))]
    pub jobs: u32,
    /// Dispatch a task again even though it has a completion artifact; with --judges, judge an
    /// assertion again even though it has a verdict.
    ///
    /// The existing completion artifact is deleted before the task reruns; a
    /// cached judge verdict is replaced.
    #[arg(long)]
    pub overwrite: bool,
    /// Dispatch the judge tasks `ingest` emitted instead of the eval tasks.
    /// Each judge runs the harness's `judge_exec_template` when it declares one,
    /// else its `exec_template`, from its own scratch directory under
    /// `<workspace>/.judges/` that holds copies of only that task's files and
    /// prompt. The judge writes `verdict.json` there; the runner copies it to the
    /// response path and removes the directory. Skips existing nonempty
    /// responses, prints `N/M verdicts present`, and exits nonzero while any are
    /// missing; rerun to fill the gaps. See `eval-magic docs byoh`. No judge runs
    /// under the write guard; `eval-magic docs judging` lists what judges on each
    /// harness can write and reach.
    #[arg(long)]
    pub judges: bool,
    /// Accept a deliberate edit to the harness descriptor since `run`.
    ///
    /// The general descriptor drift warning appears when the descriptor this
    /// invocation resolves differs from the one run recorded in conditions.json.
    /// Use this flag to acknowledge the current digest and silence that warning
    /// for later dispatch and ingest invocations that resolve it. A further edit
    /// can trigger the warning again. The flag does nothing when there is no
    /// drift and fails when conditions.json cannot be read.
    ///
    /// Dispatch uses the preparation-time templates in dispatch.json, including
    /// with --overwrite. Launch template differences are reported even after
    /// acknowledgment. Prepare a fresh iteration to use changed templates.
    /// See eval-magic docs byoh.
    #[arg(long)]
    pub accept_harness_drift: bool,
}

/// `ingest`: the shared target flags plus `--overwrite` and `--accept-harness-drift`.
#[derive(Debug, Args)]
pub struct IngestArgs {
    #[command(flatten)]
    pub common: CommonArgs,
    /// Regenerate run.json and timing.json for every task, replacing existing ones.
    ///
    /// The flag is forwarded to the record-runs step only; command and mutation
    /// checks are not rerun (use `grade --overwrite`).
    #[arg(long)]
    pub overwrite: bool,
    /// Accept a deliberate edit to the harness descriptor since `run`.
    ///
    /// The general descriptor drift warning appears when the descriptor this
    /// invocation resolves differs from the one run recorded in conditions.json.
    /// Use this flag to acknowledge the current digest and silence that warning
    /// for later dispatch and ingest invocations that resolve it. A further edit
    /// can trigger the warning again. The flag does nothing when there is no
    /// drift and fails when conditions.json cannot be read.
    ///
    /// Ingest uses the current descriptor for transcript parsing and runs no
    /// harness process. Judge dispatch uses preparation-time templates.
    /// See eval-magic docs byoh.
    #[arg(long)]
    pub accept_harness_drift: bool,
}
