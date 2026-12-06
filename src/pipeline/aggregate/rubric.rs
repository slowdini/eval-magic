//! Rubric-score accumulation for `benchmark.json`.
//!
//! Each graded run with `rubric_judge` assertions contributes one normalized
//! score. The rollup keeps those scores twice: per condition, for the summary
//! statistics and their delta, and per eval, as the strata of the rank test.

use std::collections::HashMap;

use serde::Serialize;

use super::rank_test::{RankTest, Stratum, stratified_mann_whitney};
use crate::core::ScoreSummary;

/// Rubric verdicts that carried no score, by how much they cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(super) struct RubricUnverifiable {
    /// Assertion results with no verified verdict at all.
    assertions: u32,
    /// Individual verdicts that were missing, malformed, off-rubric, or
    /// reported unverifiable by the judge.
    samples: u32,
}

/// The rank test of `rubric_score`, labeled with the direction it compares.
#[derive(Debug, Clone, Serialize)]
pub(super) struct RubricTest {
    endpoint: &'static str,
    direction: String,
    #[serde(flatten)]
    test: RankTest,
}

#[derive(Debug, Default)]
struct ConditionRubric {
    scores: Vec<f64>,
    unverifiable: RubricUnverifiable,
}

/// The rubric endpoint of a campaign, built one graded run at a time.
#[derive(Debug, Default)]
pub(super) struct RubricRollup {
    has_gradings: bool,
    by_condition: HashMap<String, ConditionRubric>,
    /// Per eval, each condition's per-run scores, in first-recorded order.
    strata: Vec<(String, HashMap<String, Vec<f64>>)>,
}

impl RubricRollup {
    /// Add one run's rubric rollup. A run with no verified verdict adds to the
    /// unverifiable counts and to no score.
    pub(super) fn record(&mut self, eval_id: &str, condition: &str, summary: &ScoreSummary) {
        self.has_gradings = true;
        let cell = self.by_condition.entry(condition.to_string()).or_default();
        cell.unverifiable.assertions += summary.unverifiable;
        cell.unverifiable.samples += summary.unverifiable_samples;
        let Some(normalized) = summary.normalized else {
            return;
        };
        cell.scores.push(normalized);
        let index = self
            .strata
            .iter()
            .position(|(id, _)| id == eval_id)
            .unwrap_or_else(|| {
                self.strata.push((eval_id.to_string(), HashMap::new()));
                self.strata.len() - 1
            });
        self.strata[index]
            .1
            .entry(condition.to_string())
            .or_default()
            .push(normalized);
    }

    /// Whether any graded run carried rubric assertions, scored or not.
    pub(super) fn has_gradings(&self) -> bool {
        self.has_gradings
    }

    /// The condition's per-run scores, in recorded order.
    pub(super) fn scores(&self, condition: &str) -> &[f64] {
        self.by_condition
            .get(condition)
            .map_or(&[], |cell| cell.scores.as_slice())
    }

    pub(super) fn unverifiable(&self, condition: &str) -> RubricUnverifiable {
        self.by_condition
            .get(condition)
            .map(|cell| cell.unverifiable)
            .unwrap_or_default()
    }

    /// The warning owed to a condition that lost rubric verdicts, since the
    /// runs left in its score are then a subset of the runs it was given.
    pub(super) fn validity_warning(&self, condition: &str) -> Option<String> {
        let unverifiable = self.unverifiable(condition);
        (unverifiable.samples > 0).then(|| {
            format!(
                "condition '{condition}' had {} unverifiable rubric verdict(s), leaving {} rubric \
                 assertion result(s) with no score — they are excluded from rubric_score rather \
                 than counted as 0, so a condition that loses more verdicts is compared on fewer, \
                 possibly easier, results. Inspect the judge responses and re-dispatch judges to \
                 fill them.",
                unverifiable.samples, unverifiable.assertions
            )
        })
    }

    /// Compare condition `a`'s scores with `b`'s, eval by eval. `None` when no
    /// eval has a scored run in both.
    pub(super) fn rank_test(&self, a: &str, b: &str) -> Option<RubricTest> {
        let scores = |by_condition: &HashMap<String, Vec<f64>>, condition: &str| {
            by_condition.get(condition).cloned().unwrap_or_default()
        };
        let strata: Vec<Stratum> = self
            .strata
            .iter()
            .map(|(_, by_condition)| Stratum {
                a: scores(by_condition, a),
                b: scores(by_condition, b),
            })
            .collect();
        stratified_mann_whitney(&strata).map(|test| RubricTest {
            endpoint: "rubric_score",
            direction: format!("{a} vs {b}"),
            test,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run whose rubric assertions averaged `normalized`.
    fn scored(normalized: f64) -> ScoreSummary {
        ScoreSummary {
            total: 1,
            scored: 1,
            unverifiable: 0,
            unverifiable_samples: 0,
            points: normalized,
            max_points: 1,
            normalized: Some(normalized),
        }
    }

    /// A run whose one rubric assertion lost every one of its `samples` verdicts.
    fn unscored(samples: u32) -> ScoreSummary {
        ScoreSummary {
            total: 1,
            scored: 0,
            unverifiable: 1,
            unverifiable_samples: samples,
            points: 0.0,
            max_points: 0,
            normalized: None,
        }
    }

    #[test]
    fn a_campaign_with_no_rubric_grading_has_nothing_to_report() {
        let rollup = RubricRollup::default();
        assert!(!rollup.has_gradings());
        assert!(rollup.rank_test("with_skill", "without_skill").is_none());
    }

    #[test]
    fn scores_collect_per_condition_and_unscored_runs_only_count_as_unverifiable() {
        let mut rollup = RubricRollup::default();
        rollup.record("e1", "with_skill", &scored(1.0));
        rollup.record("e1", "with_skill", &unscored(2));
        rollup.record("e1", "without_skill", &scored(0.5));
        rollup.record("e2", "with_skill", &scored(0.25));

        assert!(rollup.has_gradings());
        assert_eq!(rollup.scores("with_skill"), [1.0, 0.25]);
        assert_eq!(rollup.scores("without_skill"), [0.5]);
        assert_eq!(
            rollup.unverifiable("with_skill"),
            RubricUnverifiable {
                assertions: 1,
                samples: 2
            }
        );
        assert_eq!(
            rollup.unverifiable("without_skill"),
            RubricUnverifiable::default()
        );
    }

    #[test]
    fn a_campaign_whose_rubric_verdicts_were_all_lost_still_counts_as_a_rubric_campaign() {
        let mut rollup = RubricRollup::default();
        rollup.record("e1", "with_skill", &unscored(1));
        assert!(rollup.has_gradings());
        assert!(rollup.scores("with_skill").is_empty());
        assert!(rollup.rank_test("with_skill", "without_skill").is_none());
    }

    #[test]
    fn rank_test_compares_the_first_named_condition_against_the_second() {
        let mut rollup = RubricRollup::default();
        for score in [1.0, 0.75] {
            rollup.record("e1", "with_skill", &scored(score));
        }
        for score in [0.0, 0.5] {
            rollup.record("e1", "without_skill", &scored(score));
        }

        let forward = rollup.rank_test("with_skill", "without_skill").unwrap();
        assert_eq!(forward.endpoint, "rubric_score");
        assert_eq!(forward.direction, "with_skill vs without_skill");
        assert_eq!(forward.test.u, 4.0);
        assert_eq!(forward.test.probability_of_superiority, 1.0);

        let reverse = rollup.rank_test("without_skill", "with_skill").unwrap();
        assert_eq!(reverse.direction, "without_skill vs with_skill");
        assert_eq!(reverse.test.u, 0.0);
    }

    #[test]
    fn an_eval_is_one_stratum_however_its_runs_are_interleaved_with_other_evals() {
        let mut rollup = RubricRollup::default();
        rollup.record("e1", "with_skill", &scored(1.0));
        rollup.record("e2", "with_skill", &scored(1.0));
        rollup.record("e1", "without_skill", &scored(0.0));
        rollup.record("e2", "without_skill", &scored(0.0));

        let test = rollup
            .rank_test("with_skill", "without_skill")
            .unwrap()
            .test;
        assert_eq!(test.strata, 2);
        assert_eq!((test.n_a, test.n_b), (2, 2));
    }

    #[test]
    fn validity_warning_names_only_a_condition_that_lost_verdicts() {
        let mut rollup = RubricRollup::default();
        rollup.record("e1", "with_skill", &unscored(2));
        rollup.record("e1", "without_skill", &scored(0.5));

        let warning = rollup.validity_warning("with_skill").unwrap();
        assert!(
            warning.starts_with(
                "condition 'with_skill' had 2 unverifiable rubric verdict(s), leaving 1 rubric \
                 assertion result(s) with no score"
            ),
            "{warning}"
        );
        assert_eq!(rollup.validity_warning("without_skill"), None);
    }
}
