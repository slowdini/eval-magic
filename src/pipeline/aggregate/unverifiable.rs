//! Unverifiable check results, rolled up by condition for the validity warning.

use std::collections::{BTreeMap, HashMap};

use crate::core::{CheckUnverifiable, GradedAssertionResult};

#[derive(Debug, Default)]
pub(super) struct UnverifiableRollup {
    by_condition: HashMap<String, BTreeMap<CheckUnverifiable, u32>>,
}

impl UnverifiableRollup {
    /// Count the results of one run that carry the marker and count toward `pass_rate`. A result
    /// with weight 0 does not touch the rate, so it is neither counted nor warned about here.
    pub(super) fn record(&mut self, condition: &str, results: &[GradedAssertionResult]) {
        for kind in results
            .iter()
            .filter(|result| result.counts_toward_pass_rate())
            .filter_map(GradedAssertionResult::unverifiable)
        {
            *self
                .by_condition
                .entry(condition.to_string())
                .or_default()
                .entry(kind)
                .or_default() += 1;
        }
    }

    /// The validity warning for `condition`, or `None` when it lost no scored check. Each such
    /// result is a failure in `pass_rate`, so a condition that loses more of them than the other
    /// is not compared like for like.
    pub(super) fn validity_warning(&self, condition: &str) -> Option<String> {
        let kinds = self.by_condition.get(condition)?;
        let total: u32 = kinds.values().sum();
        let breakdown = kinds
            .iter()
            .map(|(kind, count)| format!("{}: {count}", kind.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "condition '{condition}' had {total} unverifiable check result(s) ({breakdown}) — each counts as a failure in pass_rate, so a condition that loses more checks than the other is not compared like for like. See `eval-magic docs assertions` for what each kind means and how to retry."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::AssertionResult;

    fn marked(kind: Option<CheckUnverifiable>, weight: Option<f64>) -> GradedAssertionResult {
        GradedAssertionResult::Binary(AssertionResult {
            id: "check".to_string(),
            passed: false,
            evidence: String::new(),
            confidence: None,
            grader: None,
            weight,
            unverifiable: kind,
        })
    }

    #[test]
    fn a_condition_that_lost_no_scored_check_has_no_warning() {
        let mut rollup = UnverifiableRollup::default();
        rollup.record(
            "with_skill",
            &[
                marked(None, None),
                marked(Some(CheckUnverifiable::TimedOut), Some(0.0)),
            ],
        );
        assert_eq!(rollup.validity_warning("with_skill"), None);
        assert_eq!(rollup.validity_warning("without_skill"), None);
    }

    #[test]
    fn the_warning_lists_each_non_zero_kind_in_enum_order() {
        let mut rollup = UnverifiableRollup::default();
        // Recorded out of enum order, across two runs.
        rollup.record(
            "with_skill",
            &[
                marked(Some(CheckUnverifiable::CouldNotRun), None),
                marked(Some(CheckUnverifiable::CouldNotRun), Some(0.5)),
            ],
        );
        rollup.record(
            "with_skill",
            &[marked(Some(CheckUnverifiable::TimedOut), None)],
        );

        let warning = rollup.validity_warning("with_skill").unwrap();
        assert!(
            warning.starts_with(
                "condition 'with_skill' had 3 unverifiable check result(s) \
                 (timed_out: 1, could_not_run: 2) — each counts as a failure in pass_rate"
            ),
            "{warning}"
        );
        assert!(
            warning.ends_with(
                "See `eval-magic docs assertions` for what each kind means and how to retry."
            ),
            "{warning}"
        );
        assert_eq!(rollup.validity_warning("without_skill"), None);
    }
}
