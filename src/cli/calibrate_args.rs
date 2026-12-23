//! Arguments and help text for rubric calibration.

use clap::Args;

use super::args::CommonArgs;

pub(super) const ABOUT: &str = "Check a rubric's lower levels against hand-written outputs.";

pub(super) const LONG_ABOUT: &str = "Check a rubric's lower levels against hand-written outputs.

Judge a supplied record against the level you expect for it, so a rubric's lower levels can be tested without waiting for a real run to land on them. Each fixture is a JSON file in `<skill>/evals/calibration/` (or `<evals-dir>/calibration/`) naming an eval, one of its `rubric_judge` assertions, the points the judge should award, and the final message (optionally the tool calls and a patch file) to judge. `calibrate` builds the judge prompt `grade` would build for a run with that record, dispatches it through the harness, judge model and sample count the iteration was prepared with, and compares every verdict with the expected points.

Requires a prepared iteration: run `eval-magic run` first; `--iteration` defaults to the latest. Dispatch, ingest and grading are not required. Assertions and the task prompt are read from the live `evals.json`, so an edited rubric is judged as edited.

A fixture matches when every sample's verdict is verified and equals the expected points. It mismatches when any verified verdict differs, and is unverifiable otherwise: a missing, malformed or off-rubric verdict, or a judge that answered `points: null`. The command prints one line per fixture, the levels of each rubric that no fixture covers, and the rubrics with no fixture at all, and exits nonzero unless every fixture matched. A verdict already on disk is reused when its prompt is unchanged; `--overwrite` rejudges every fixture. `--only` and `--skip` select among the evals that have fixtures. `--mode` is accepted and ignored.

`--dry-run` writes the prompts and `judge-tasks.json`, prints the plan, and stops before any judge runs. It removes no verdict that is still valid, also with `--overwrite`. Every verdict is a judge call and is billed like one.

Results live only in `iteration-N/calibration/`; `calibration.json` is the report. Nothing is written to the iteration's `eval-*` directories, `judge-tasks.json`, `grading.json` or `benchmark.json`, and `promote-baseline` never copies it. `teardown` deletes it. A fixture is judged as a one-round run: the eval's turns, responder and plan are not replayed, and there are no file contents beyond what `diff.patch` shows. See `eval-magic docs calibration` for the fixture format and the comparison rule.";

/// `calibrate` adds a plan-only mode and the judge-dispatch limits to the shared workspace
/// coordinates.
#[derive(Debug, Args)]
pub(crate) struct CalibrateArgs {
    #[command(flatten)]
    pub common: CommonArgs,
    /// Write the judge prompts and `judge-tasks.json` under `iteration-N/calibration/`, print the
    /// plan, and stop before any judge runs. A previous `calibration.json` is left in place, and so
    /// is every verdict that is still valid, also with `--overwrite`.
    #[arg(long)]
    pub dry_run: bool,
    /// Judge every fixture again, even one whose verdict is still valid.
    ///
    /// With `--dry-run`, no valid verdict is removed and none is counted as reused.
    #[arg(long)]
    pub overwrite: bool,
    /// Stop a judge call that runs longer than this many seconds and count its verdict as
    /// missing, so one hung judge cannot stall the batch. `0` disables the deadline entirely.
    #[arg(long, default_value_t = 1800, value_name = "SECONDS")]
    pub timeout: u64,
    /// How many judge calls to run at once. Each call writes its own verdict file, so they are
    /// independent.
    #[arg(long, default_value_t = 4, value_parser = clap::value_parser!(u32).range(1..))]
    pub jobs: u32,
}
