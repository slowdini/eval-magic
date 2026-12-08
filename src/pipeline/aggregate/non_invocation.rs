//! Skill non-invocation on `skill_should_trigger: false` evals, rolled up by condition.
//!
//! These runs are measured on their own, not folded into `skill_invocation_rate`: there a used
//! skill is the good outcome, here it is the false trigger.

use std::collections::HashMap;

use serde::Serialize;

use super::round;
use crate::core::MetaResult;
use crate::pipeline::grade::{NonInvocationRun, classify_non_invocation_run};

/// A condition's `skill_non_invocation` in `benchmark.json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct NonInvocationSummary {
    /// Runs whose outcome was determined: confirmed unused, or used.
    n: usize,
    /// Share of those that did not use the skill; `null` when `n` is 0.
    rate: Option<f64>,
    /// Runs whose non-invocation could not be checked. Left out of `n` and `rate`.
    unverifiable: usize,
}

impl NonInvocationSummary {
    /// The validity warning for `condition`, or `None` when every negative run was determined.
    /// A run that used the skill is not a validity problem; it is the measurement.
    pub(super) fn validity_warning(&self, condition: &str) -> Option<String> {
        (self.unverifiable > 0).then(|| {
            format!(
                "condition '{condition}' had {} skill_should_trigger: false run(s) whose non-invocation could not be verified (incomplete transcript or no deterministic signal) — they are excluded from skill_non_invocation.rate.",
                self.unverifiable
            )
        })
    }
}

#[derive(Debug, Default)]
struct Runs {
    passed: usize,
    used: usize,
    unverifiable: usize,
}

#[derive(Debug, Default)]
pub(super) struct NonInvocationRollup {
    by_condition: HashMap<String, Runs>,
}

impl NonInvocationRollup {
    /// Count one run when its results include a `__skill_not_invoked` one, and say whether it
    /// did, so the caller can keep that run out of the positive invocation rollups.
    pub(super) fn record(&mut self, condition: &str, results: &[MetaResult]) -> bool {
        let Some(run) = classify_non_invocation_run(results) else {
            return false;
        };
        let runs = self.by_condition.entry(condition.to_string()).or_default();
        match run {
            NonInvocationRun::Passed => runs.passed += 1,
            NonInvocationRun::Used => runs.used += 1,
            NonInvocationRun::Unverifiable => runs.unverifiable += 1,
        }
        true
    }

    /// `condition`'s summary, or `None` when it graded no negative run.
    pub(super) fn summary(&self, condition: &str) -> Option<NonInvocationSummary> {
        let runs = self.by_condition.get(condition)?;
        let n = runs.passed + runs.used;
        Some(NonInvocationSummary {
            n,
            rate: (n > 0).then(|| round(runs.passed as f64 / n as f64, 3)),
            unverifiable: runs.unverifiable,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        CheckUnverifiable, Grader, SKILL_INVOKED_META_ID, SKILL_NOT_INVOKED_META_ID,
    };

    fn result(id: &str, passed: bool, unverifiable: Option<CheckUnverifiable>) -> MetaResult {
        MetaResult {
            id: id.to_string(),
            skill_name: None,
            passed,
            via: None,
            evidence: String::new(),
            confidence: Some(1.0),
            grader: Some(Grader::TranscriptCheck),
            unverifiable,
        }
    }

    fn run(passed: bool, unverifiable: Option<CheckUnverifiable>) -> Vec<MetaResult> {
        vec![result(SKILL_NOT_INVOKED_META_ID, passed, unverifiable)]
    }

    #[test]
    fn a_positive_run_is_not_counted_and_the_caller_is_told_so() {
        let mut rollup = NonInvocationRollup::default();
        assert!(!rollup.record("with_skill", &[result(SKILL_INVOKED_META_ID, true, None)]));
        assert_eq!(rollup.summary("with_skill"), None);
    }

    #[test]
    fn the_rate_is_the_unused_share_of_the_determined_runs() {
        let mut rollup = NonInvocationRollup::default();
        for results in [run(true, None), run(true, None), run(false, None)] {
            assert!(rollup.record("with_skill", &results));
        }
        assert_eq!(
            rollup.summary("with_skill"),
            Some(NonInvocationSummary {
                n: 3,
                rate: Some(0.667),
                unverifiable: 0
            })
        );
        assert_eq!(rollup.summary("without_skill"), None);
    }

    #[test]
    fn unverifiable_runs_stay_out_of_n_and_the_rate_and_a_lone_one_leaves_the_rate_null() {
        let mut rollup = NonInvocationRollup::default();
        rollup.record(
            "with_skill",
            &run(false, Some(CheckUnverifiable::EvidenceIncomplete)),
        );
        let summary = rollup.summary("with_skill").unwrap();
        assert_eq!(
            summary,
            NonInvocationSummary {
                n: 0,
                rate: None,
                unverifiable: 1
            }
        );
        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["rate"], serde_json::Value::Null, "null, not omitted");
    }

    #[test]
    fn only_unverifiable_runs_raise_the_validity_warning() {
        let mut rollup = NonInvocationRollup::default();
        rollup.record("with_skill", &run(false, None));
        assert_eq!(
            rollup
                .summary("with_skill")
                .unwrap()
                .validity_warning("with_skill"),
            None,
            "a used skill is the measurement, not a validity problem"
        );
        rollup.record(
            "with_skill",
            &run(false, Some(CheckUnverifiable::EvidenceIncomplete)),
        );
        assert_eq!(
            rollup.summary("with_skill").unwrap().validity_warning("with_skill"),
            Some(
                "condition 'with_skill' had 1 skill_should_trigger: false run(s) whose non-invocation could not be verified (incomplete transcript or no deterministic signal) — they are excluded from skill_non_invocation.rate."
                    .to_string()
            )
        );
    }
}
