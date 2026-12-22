//! Per-assertion counts for `benchmark.json`.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value, json};

use crate::core::{GradedAssertionResult, Grader, SampledAssertionResult, ScoredAssertionResult};
use crate::pipeline::error::PipelineError;

#[derive(Debug)]
enum AssertionCount {
    Binary {
        planning: bool,
        passed: u32,
        n: u32,
        /// How many of the `n` results carry an `unverifiable` marker, whatever their weight.
        unverifiable: u32,
    },
    Sampled {
        passed: u32,
        total: u32,
        samples_per_run: u32,
        run_count: u32,
    },
    Scored(ScoredCount),
}

/// One rubric assertion's cell: per-run scores over the runs that verified,
/// plus every verified verdict's level so the ordinal distribution survives.
#[derive(Debug)]
struct ScoredCount {
    min_points: u32,
    max_points: u32,
    run_count: u32,
    run_points: Vec<f64>,
    run_normalized: Vec<f64>,
    unverifiable_runs: u32,
    unverifiable_samples: u32,
    distribution: BTreeMap<u32, u32>,
}

type Counts = HashMap<String, HashMap<String, HashMap<String, AssertionCount>>>;

#[derive(Debug, Default)]
pub(super) struct AssertionRollup {
    counts: Counts,
}

impl AssertionRollup {
    pub(super) fn record(
        &mut self,
        eval_id: &str,
        condition: &str,
        results: &[GradedAssertionResult],
    ) -> Result<(), PipelineError> {
        let eval_counts = self.counts.entry(eval_id.to_string()).or_default();
        for result in results {
            let condition_counts = eval_counts
                .entry(result.id().to_string())
                .or_default()
                .entry(condition.to_string());
            match result {
                GradedAssertionResult::Binary(result) => {
                    let planning_result = result.grader == Some(Grader::PlanningCheck);
                    let count = condition_counts.or_insert(AssertionCount::Binary {
                        planning: planning_result,
                        passed: 0,
                        n: 0,
                        unverifiable: 0,
                    });
                    let AssertionCount::Binary {
                        planning,
                        passed,
                        n,
                        unverifiable,
                    } = count
                    else {
                        return Err(inconsistent_shape(eval_id, result.id.as_str(), condition));
                    };
                    if *planning != planning_result {
                        return Err(inconsistent_shape(eval_id, &result.id, condition));
                    }
                    *n += 1;
                    if result.passed {
                        *passed += 1;
                    }
                    if result.unverifiable.is_some() {
                        *unverifiable += 1;
                    }
                }
                GradedAssertionResult::Scored(scored) => {
                    let count = condition_counts.or_insert_with(|| {
                        AssertionCount::Scored(ScoredCount {
                            min_points: scored.min_points,
                            max_points: scored.max_points,
                            run_count: 0,
                            run_points: Vec::new(),
                            run_normalized: Vec::new(),
                            unverifiable_runs: 0,
                            unverifiable_samples: 0,
                            distribution: BTreeMap::new(),
                        })
                    });
                    let AssertionCount::Scored(cell) = count else {
                        return Err(inconsistent_shape(eval_id, scored.id.as_str(), condition));
                    };
                    cell.record(eval_id, condition, scored)?;
                }
                GradedAssertionResult::Sampled(SampledAssertionResult { votes, .. }) => {
                    let count = condition_counts.or_insert(AssertionCount::Sampled {
                        passed: 0,
                        total: 0,
                        samples_per_run: votes.total,
                        run_count: 0,
                    });
                    let AssertionCount::Sampled {
                        passed,
                        total,
                        samples_per_run,
                        run_count,
                    } = count
                    else {
                        return Err(inconsistent_shape(eval_id, result.id(), condition));
                    };
                    if *samples_per_run != votes.total {
                        return Err(PipelineError::Message(format!(
                            "inconsistent judge sample counts for {eval_id}/{}/{condition}: expected {samples_per_run}, found {}",
                            result.id(),
                            votes.total
                        )));
                    }
                    *passed += votes.passed;
                    *total += votes.total;
                    *run_count += 1;
                }
            }
        }
        Ok(())
    }

    /// Render stable eval/assertion ordering while preserving the declared
    /// condition order from `conditions.json`.
    pub(super) fn into_value(self, eval_dirs: &[String], condition_names: &[String]) -> Value {
        let mut by_eval = Map::new();
        for eval_dir in eval_dirs {
            let eval_id = eval_dir.strip_prefix("eval-").unwrap_or(eval_dir);
            let Some(eval_counts) = self.counts.get(eval_id) else {
                continue;
            };
            let mut assertion_ids: Vec<&String> = eval_counts.keys().collect();
            assertion_ids.sort();

            let mut by_assertion = Map::new();
            for assertion_id in assertion_ids {
                let mut by_condition = Map::new();
                for condition in condition_names {
                    if let Some(count) = eval_counts[assertion_id].get(condition) {
                        by_condition.insert(condition.clone(), count.to_value());
                    }
                }
                by_assertion.insert(assertion_id.clone(), Value::Object(by_condition));
            }
            by_eval.insert(eval_id.to_string(), Value::Object(by_assertion));
        }
        Value::Object(by_eval)
    }
}

impl ScoredCount {
    fn record(
        &mut self,
        eval_id: &str,
        condition: &str,
        result: &ScoredAssertionResult,
    ) -> Result<(), PipelineError> {
        if (self.min_points, self.max_points) != (result.min_points, result.max_points) {
            return Err(PipelineError::Message(format!(
                "inconsistent rubric levels for {eval_id}/{}/{condition}: one grading spans {}-{} points, another {}-{}; re-grade the iteration so every run uses the same rubric",
                result.id, self.min_points, self.max_points, result.min_points, result.max_points
            )));
        }
        self.run_count += 1;
        self.unverifiable_samples += result.score.unverifiable;
        match (result.score.points, result.score.normalized) {
            (Some(points), Some(normalized)) => {
                self.run_points.push(points);
                self.run_normalized.push(normalized);
            }
            _ => self.unverifiable_runs += 1,
        }
        for points in result
            .judge_samples
            .iter()
            .filter_map(|sample| sample.points)
        {
            *self.distribution.entry(points).or_default() += 1;
        }
        Ok(())
    }

    fn to_value(&self) -> Value {
        let mean = |values: &[f64]| {
            (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
        };
        let distribution: Map<String, Value> = self
            .distribution
            .iter()
            .map(|(points, count)| (points.to_string(), json!(count)))
            .collect();
        json!({
            "min_points": self.min_points,
            "max_points": self.max_points,
            "mean_points": mean(&self.run_points),
            "normalized": mean(&self.run_normalized),
            "scored_runs": self.run_points.len(),
            "unverifiable_runs": self.unverifiable_runs,
            "run_count": self.run_count,
            "unverifiable_samples": self.unverifiable_samples,
            "distribution": distribution
        })
    }
}

impl AssertionCount {
    fn to_value(&self) -> Value {
        match self {
            Self::Scored(cell) => cell.to_value(),
            Self::Binary {
                planning,
                passed,
                n,
                unverifiable,
            } => {
                let mut cell = json!({ "passed": passed, "n": n });
                if *planning {
                    cell["verified"] = json!(n - unverifiable);
                }
                if *planning || *unverifiable > 0 {
                    cell["unverifiable"] = json!(unverifiable);
                }
                cell
            }
            Self::Sampled {
                passed,
                total,
                samples_per_run,
                run_count,
            } => {
                let proportion = f64::from(*passed) / f64::from(*total);
                json!({
                    "votes": {
                        "passed": passed,
                        "failed": total - passed,
                        "total": total,
                        "proportion": proportion
                    },
                    "samples_per_run": samples_per_run,
                    "run_count": run_count,
                    "pass_power_k": proportion.powf(f64::from(*samples_per_run))
                })
            }
        }
    }
}

fn inconsistent_shape(eval_id: &str, assertion_id: &str, condition: &str) -> PipelineError {
    PipelineError::Message(format!(
        "inconsistent grading shapes for {eval_id}/{assertion_id}/{condition}: cannot combine planning, ordinary binary, sampled, and rubric-scored assertion results"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{AssertionResult, RubricSampleResult};

    /// A `defect` rubric result on a `0..=max_points` scale.
    fn rubric_result(max_points: u32) -> GradedAssertionResult {
        GradedAssertionResult::Scored(ScoredAssertionResult::from_samples(
            "defect".to_string(),
            0,
            max_points,
            vec![RubricSampleResult {
                sample_index: 1,
                points: Some(0),
                unverifiable: None,
                evidence: String::new(),
                confidence: 1.0,
            }],
        ))
    }

    #[test]
    fn rubric_results_spanning_different_levels_cannot_be_combined() {
        let mut rollup = AssertionRollup::default();
        rollup
            .record("e1", "with_skill", &[rubric_result(2)])
            .unwrap();
        let error = rollup
            .record("e1", "with_skill", &[rubric_result(3)])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(
                "inconsistent rubric levels for e1/defect/with_skill: one grading spans 0-2 \
                 points, another 0-3"
            ),
            "{error}"
        );
    }

    #[test]
    fn a_rubric_result_cannot_join_a_pass_fail_result_of_the_same_assertion() {
        let pass_fail = GradedAssertionResult::Binary(AssertionResult {
            id: "defect".to_string(),
            passed: true,
            evidence: String::new(),
            confidence: None,
            grader: None,
            weight: None,
            unverifiable: None,
        });
        let mut rollup = AssertionRollup::default();
        rollup.record("e1", "with_skill", &[pass_fail]).unwrap();
        let error = rollup
            .record("e1", "with_skill", &[rubric_result(2)])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("inconsistent grading shapes for e1/defect/with_skill"),
            "{error}"
        );
    }
}
