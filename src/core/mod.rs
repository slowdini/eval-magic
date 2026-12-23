//! Shared kernel used by nearly every other module.
//!
//! - [`types`]        — domain types (`Eval`, `RunRecord`, `Assertion`, …)
//! - [`grading`]      — binary and sampled grading artifact types
//! - [`context`]      — `RunContext` detection from parsed flags / environment
//! - [`capabilities`] — per-harness run-option capabilities
//! - [`git`]          — git spawned with the operator's configuration held off
//! - [`layout`]       — every on-disk name derived from a skill, an iteration or a condition
//! - `process_group`  — child processes that stop as a whole, at a deadline or on an interrupt
//! - [`runtime`]      — runtime helpers (plain git spawning, POSIX shell discovery)
//! - [`timing`]       — run timing measurements and per-metric provenance
//! - [`usage`]        — token and cost figures a dispatch reported
//!
//! The submodules are re-exported flat here so downstream code writes
//! `crate::core::Eval` rather than `crate::core::types::Eval`.

pub mod capabilities;
pub(crate) mod capture_attempt;
pub mod context;
pub mod fs;
pub mod git;
pub mod grading;
pub mod layout;
pub mod observations;
pub mod path_globs;
mod process_group;
pub mod runtime;
pub mod timing;
pub mod tree_profiles;
pub mod types;
pub mod usage;
pub(crate) mod verdict;

pub use capabilities::HarnessRunCapabilities;
pub use capture_attempt::CaptureTask;
pub use context::{ContextError, DetectInput, Harness, RunContext, detect_run_context};
pub use git::BASELINE_REF;
pub(crate) use git::IsolatedGit;
pub use observations::*;
pub(crate) use process_group::STOP_GRACE;
pub(crate) use runtime::{
    CapturedRun, POSIX_TOOLING_REQUIREMENT, ShellOutcome, posix_shell, run_captured_in_posix_shell,
    run_in_posix_shell, validate_agent_environment_entry,
};
pub use runtime::{GIT_ROUTING_ENV_VARS, clear_git_environment};
pub use runtime::{GitOutput, run_git};
pub use types::*;
pub use usage::UsageTotals;
