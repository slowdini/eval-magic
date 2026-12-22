//! Stage 4 — `grade`.
//!
//! Decomposed into focused units:
//!
//! - [`transcript_check`] — grade a `transcript_check` assertion (regex over the
//!   run's tool invocations).
//! - [`judge_tasks`] — emit LLM judge tasks + the skill-invocation meta-check
//!   (`emit_judge_tasks`), the default mode.
//! - [`finalize`] — fold judge responses + transcript checks into `grading.json`
//!   (`--finalize` mode).
//! - `runner_checks` — the per-task loop `command_check` shares with the other
//!   runner-owned checks.
//!
//! Both modes operate over a shared [`GradeContext`] assembled by the CLI.

pub mod calibrate;
pub mod command_check;
pub mod diff_scope;
pub mod evidence;
pub mod finalize;
pub mod instrument;
pub mod judge_files;
pub mod judge_tasks;
pub mod mutation_check;
mod non_invocation_run;
mod planning_check;
mod result_tree;
mod rubric_verdict;
mod runner_checks;
pub mod stale_verdicts;
pub mod transcript_check;

use std::path::Path;

use crate::core::{AssertionSource, ConditionsRecord, EvalsConfig};

pub use calibrate::{
    CALIBRATION_CONDITION, CALIBRATION_FIXTURES_DIR, CalibrationInputs, CalibrationPlan,
    CalibrationReport, FixtureResult, FixtureStatus, PlannedFixture, ReportMeta, ReportSummary,
    RubricCoverage, plan_calibration, report_calibration,
};
pub use command_check::grade_command_checks;
pub use finalize::{FinalizeSummary, finalize};
pub use instrument::{GradingInstrument, resolve_grading_instrument};
pub use judge_tasks::{EmitSummary, check_skill_invoked_from_transcript, emit_judge_tasks};
pub use mutation_check::grade_mutation_checks;
pub use non_invocation_run::{NonInvocationRun, classify_non_invocation_run};
pub use runner_checks::CheckSummary;
pub use transcript_check::{
    ToolNaming, absence_unverifiable, grade_transcript_check, grade_transcript_check_with_context,
    unverifiable_absence,
};

/// The resolved inputs both grade modes read: the iteration directory, the
/// conditions manifest, and the validated evals config (its `skill_name` is the
/// one used in meta-check rubrics) — plus which `evals.json` supplied that
/// config's assertions, which `finalize` records in every `grading.json`.
pub struct GradeContext<'a> {
    pub iteration_dir: &'a Path,
    pub conditions: &'a ConditionsRecord,
    pub evals: &'a EvalsConfig,
    pub assertion_source: &'a AssertionSource,
}

/// Judge verdicts requested for one authored judge assertion: its own
/// `samples`, else the run-level default, else one. The run plan, judge-task
/// emission, and finalization all resolve the count here, so they agree on how
/// many verdicts an assertion has and what its response files are named.
pub fn judge_sample_count(assertion_samples: Option<u32>, run_default: Option<u32>) -> u32 {
    assertion_samples.or(run_default).unwrap_or(1)
}

pub(crate) fn has_planning_check(assertions: &[crate::core::Assertion]) -> bool {
    assertions
        .iter()
        .any(|assertion| matches!(assertion, crate::core::Assertion::PlanningCheck(_)))
}

#[cfg(test)]
mod tests {
    use super::judge_sample_count;

    #[test]
    fn judge_sample_count_prefers_the_assertion_then_the_run_default_then_one() {
        assert_eq!(judge_sample_count(Some(4), Some(2)), 4);
        assert_eq!(judge_sample_count(None, Some(2)), 2);
        assert_eq!(judge_sample_count(None, None), 1);
    }
}
