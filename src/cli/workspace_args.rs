//! Arguments and help text for snapshot, promote-baseline and teardown.

use clap::Args;

use super::args::CommonArgs;

/// `snapshot` adds a label and an optional git ref on top of the common set.
#[derive(Debug, Args)]
pub struct SnapshotArgs {
    #[command(flatten)]
    pub common: CommonArgs,
    /// Label for the snapshot (its directory name under `snapshots/`).
    #[arg(long)]
    pub label: Option<String>,
    /// Snapshot the skill as it existed at this git ref instead of the working
    /// tree. (`ref` is a Rust keyword, so the field is `reference`.)
    ///
    /// Reads the SKILL.md + sibling assets (excluding `evals/`) straight from git
    /// without touching the working tree — the edit-first Mode B order: edit, then
    /// `snapshot --ref HEAD`. Without `--ref`, snapshot reads the working tree.
    #[arg(long = "ref")]
    pub reference: Option<String>,
}

/// `promote-baseline` adds provenance flags (label + operator-declared models)
/// on top of the common set.
#[derive(Debug, Args)]
pub struct PromoteBaselineArgs {
    #[command(flatten)]
    pub common: CommonArgs,
    /// Provenance label recorded in `BASELINE.md`.
    ///
    /// Overrides a `label` recorded in the iteration's `conditions.json` (set via
    /// `run --label`); when both are absent, `BASELINE.md` shows `(none)`.
    #[arg(long)]
    pub label: Option<String>,
    /// Operator-declared agent model, recorded in `BASELINE.md`.
    ///
    /// Overrides an `agent_model` recorded in the iteration's `conditions.json`
    /// (set via `run --agent-model`); when both are absent, `BASELINE.md` shows
    /// `unspecified`.
    #[arg(long)]
    pub agent_model: Option<String>,
    /// Operator-declared judge model, recorded in `BASELINE.md`.
    ///
    /// Overrides a `judge_model` recorded in the iteration's `conditions.json`
    /// (set via `run --judge-model`); when both are absent, `BASELINE.md` shows
    /// `unspecified`.
    #[arg(long)]
    pub judge_model: Option<String>,
    /// Operator-declared responder model, recorded in `BASELINE.md`.
    ///
    /// Overrides a `responder_model` recorded in the iteration's
    /// `conditions.json` (set via `run --responder-model`); when both are
    /// absent, `BASELINE.md` shows `unspecified`.
    #[arg(long)]
    pub responder_model: Option<String>,
}

/// `teardown`: the shared target flags plus `--discard`.
#[derive(Debug, Args)]
pub struct TeardownArgs {
    #[command(flatten)]
    pub common: CommonArgs,
    /// Also delete the iteration named by `--iteration`, even though it holds
    /// results that were never promoted.
    ///
    /// The deletion is permanent: nothing moves to a trash, and the results are
    /// gone unless `promote-baseline` already copied them to `evals/baseline/`.
    /// Requires `--iteration`, so the iteration to lose is always named, never
    /// "the latest". Every other iteration follows the normal rules. The command
    /// fails before deleting anything when the named iteration does not exist.
    #[arg(long, requires = "iteration")]
    pub discard: bool,
}
