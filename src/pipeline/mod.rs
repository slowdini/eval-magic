//! The post-dispatch processing chain: stateless JSON-in/JSON-out stages.
//!
//! Chain order:
//! `record-runs` → `detect-stray-writes` → `grade` → `aggregate`. Each stage
//! reads JSON/JSONL artifacts from an iteration directory
//! and writes JSON back; no stage pipes to another in-memory, so any stage can
//! be run (and re-run) standalone.

pub mod aggregate;
pub mod compare;
pub mod detect_stray_writes;
pub mod diff_scope;
pub mod error;
mod git_isolation;
pub mod grade;
pub(crate) mod guard_denials;
pub mod io;
pub(crate) mod permission_denials;
pub mod record_runs;
pub(crate) mod session_surface;
pub(crate) mod shadow_verification;
pub mod slots;
pub mod usage;

pub use aggregate::{Benchmark, aggregate};
pub use compare::{CompareResult, compare};
pub use detect_stray_writes::{
    StrayFinding, StrayWritesReport, detect_live_source_reads, detect_stray_writes,
    detect_stray_writes_report,
};
pub use diff_scope::{
    ContentOmission, DiffKind, DiffRecord, DiffScopeMetrics, DiffScopeRecord, DiffScopeSummary,
    FinalContent, PatchRecord, diff_scope_from_patch, measure_iteration_diff_scopes,
};
pub use error::PipelineError;
pub use grade::{
    CALIBRATION_CONDITION, CALIBRATION_FIXTURES_DIR, CalibrationInputs, CalibrationPlan,
    CalibrationReport, FixtureResult, FixtureStatus, GradeContext, GradingInstrument,
    PlannedFixture, ReportMeta, ReportSummary, RubricCoverage, emit_judge_tasks, finalize,
    grade_command_checks, grade_mutation_checks, plan_calibration, report_calibration,
    resolve_grading_instrument,
};
pub use record_runs::{RecordRunsResult, record_runs};
pub use slots::{RunSlot, run_slots};
pub use usage::{ConditionUsage, RoleUsage, RunUsage, collect_run_usage};
