//! Grading artifact types shared by finalization and aggregation.

use serde::{Deserialize, Serialize};

/// Why a runner-owned check established neither a pass nor a failure.
///
/// A result that carries one has `passed: false` and counts as failed, by its weight; the
/// marker only says why, so a run that lost checks is not read as one that failed them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckUnverifiable {
    /// The command outran its `timeout_seconds` and was killed.
    TimedOut,
    /// The command could not be run: the shell reported 126 or 127, or it exited with the check's
    /// `unverifiable_exit_code`.
    CouldNotRun,
    /// The check's own control run failed, or a signal ended a run, so its verdict proves
    /// nothing. Written by `mutation_check`.
    Inconclusive,
    /// A `transcript_check` absence check whose transcript is missing or cut short, or a skill
    /// non-invocation check whose run has no deterministic signal to look for.
    EvidenceIncomplete,
}

impl CheckUnverifiable {
    /// The serialized spelling, used in evidence and CLI text.
    pub fn as_str(self) -> &'static str {
        match self {
            CheckUnverifiable::TimedOut => "timed_out",
            CheckUnverifiable::CouldNotRun => "could_not_run",
            CheckUnverifiable::Inconclusive => "inconclusive",
            CheckUnverifiable::EvidenceIncomplete => "evidence_incomplete",
        }
    }
}

/// The result of grading one binary assertion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssertionResult {
    pub id: String,
    pub passed: bool,
    pub evidence: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grader: Option<Grader>,
    /// The authored weight, stamped by `finalize`; absent means 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
    /// Set when the check established neither a pass nor a failure. `passed` is `false` whenever
    /// this is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unverifiable: Option<CheckUnverifiable>,
}

/// How a code-checked skill-invocation result found the skill in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillUseVia {
    /// The harness's declared deterministic signal matched: a skill-tool call,
    /// or an exact-path read the descriptor names.
    Signature,
    /// No declared signal matched, but a best-effort scan found a read of the
    /// staged `SKILL.md`. Weaker than [`SkillUseVia::Signature`]: it shows the
    /// file was opened, not that a host reported the skill as invoked.
    StagedRead,
}

/// A framework-injected binary result. Multi-skill invocation checks name the
/// treatment member; scalar artifacts omit the field and retain their legacy
/// shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetaResult {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_name: Option<String>,
    pub passed: bool,
    /// How a code-checked check found the skill in use: set on a passing
    /// `__skill_invoked` result and on a failing `__skill_not_invoked` result. Absent
    /// everywhere else, including a behavioral-influence fallback result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<SkillUseVia>,
    pub evidence: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grader: Option<Grader>,
    /// Set when the check established neither a pass nor a failure. `passed` is `false` whenever
    /// this is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unverifiable: Option<CheckUnverifiable>,
}

/// One verdict inside a multi-sample LLM assertion result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JudgeSampleResult {
    pub sample_index: u32,
    pub passed: bool,
    pub evidence: String,
    pub confidence: f64,
}

/// Vote totals and derived consistency metrics for one sampled assertion.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct JudgeVotes {
    pub passed: u32,
    pub failed: u32,
    pub total: u32,
    pub proportion: f64,
    pub pass_power_k: f64,
}

/// A substantive LLM assertion represented by its independent judge verdicts,
/// without an ambiguous assertion-level boolean.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SampledAssertionResult {
    pub id: String,
    pub grader: Grader,
    pub votes: JudgeVotes,
    pub judge_samples: Vec<JudgeSampleResult>,
    /// The authored weight, stamped by `finalize`; absent means 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
}

/// Why a rubric verdict carries no score. Kept apart from every point value so
/// a judge that chose the lowest level is never confused with one whose
/// verdict is absent or unusable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnverifiableReason {
    /// No verdict file was written.
    Missing,
    /// The verdict file is not JSON of the requested shape.
    Malformed,
    /// The judge chose a point value that is not one of the authored levels.
    OffRubric,
    /// The judge reported that the evidence cannot answer the question.
    JudgeUnverifiable,
}

/// One verdict inside a rubric-scored assertion result. `points` is `None`
/// exactly when `unverifiable` names why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RubricSampleResult {
    pub sample_index: u32,
    pub points: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unverifiable: Option<UnverifiableReason>,
    pub evidence: String,
    pub confidence: f64,
}

/// The score of one rubric assertion across its verified verdicts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RubricScore {
    /// Mean points over verified verdicts; `None` when none verified.
    pub points: Option<f64>,
    /// `points` rescaled so the lowest level is 0 and the highest is 1.
    pub normalized: Option<f64>,
    pub verified: u32,
    pub unverifiable: u32,
    pub total: u32,
}

/// A `rubric_judge` result: the levels' range, the score, and every verdict.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoredAssertionResult {
    pub id: String,
    pub grader: Grader,
    pub min_points: u32,
    pub max_points: u32,
    pub score: RubricScore,
    pub judge_samples: Vec<RubricSampleResult>,
}

impl ScoredAssertionResult {
    /// Build the result from its verdicts, deriving the score from those that
    /// verified.
    pub fn from_samples(
        id: String,
        min_points: u32,
        max_points: u32,
        judge_samples: Vec<RubricSampleResult>,
    ) -> Self {
        let verified: Vec<f64> = judge_samples
            .iter()
            .filter_map(|sample| sample.points.map(f64::from))
            .collect();
        let total = judge_samples.len() as u32;
        let points =
            (!verified.is_empty()).then(|| verified.iter().sum::<f64>() / verified.len() as f64);
        let span = f64::from(max_points) - f64::from(min_points);
        let normalized = points.map(|points| {
            if span > 0.0 {
                (points - f64::from(min_points)) / span
            } else {
                0.0
            }
        });
        Self {
            id,
            grader: Grader::RubricJudge,
            min_points,
            max_points,
            score: RubricScore {
                points,
                normalized,
                verified: verified.len() as u32,
                unverifiable: total - verified.len() as u32,
                total,
            },
            judge_samples,
        }
    }
}

/// A substantive assertion result. The untagged variants preserve the exact
/// legacy boolean shape while admitting sampled LLM and rubric-scored results.
/// `Scored` is tried first: only it carries `score`, so it never captures the
/// other shapes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GradedAssertionResult {
    Scored(ScoredAssertionResult),
    Sampled(SampledAssertionResult),
    Binary(AssertionResult),
}

impl From<AssertionResult> for GradedAssertionResult {
    fn from(result: AssertionResult) -> Self {
        Self::Binary(result)
    }
}

impl GradedAssertionResult {
    pub fn id(&self) -> &str {
        match self {
            Self::Scored(result) => &result.id,
            Self::Sampled(result) => &result.id,
            Self::Binary(result) => &result.id,
        }
    }

    /// Whether this result is a pass/fail endpoint. Rubric scores are reported
    /// in their own summary and never enter pass rates.
    pub fn is_pass_fail(&self) -> bool {
        !matches!(self, Self::Scored(_))
    }

    /// Pass proportion of a pass/fail result. A rubric score has none and
    /// reads as 0; callers filter with [`Self::is_pass_fail`] first.
    pub fn vote_proportion(&self) -> f64 {
        match self {
            Self::Scored(_) => 0.0,
            Self::Sampled(result) => result.votes.proportion,
            Self::Binary(result) => {
                if result.passed {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }

    pub fn pass_power_k(&self) -> f64 {
        match self {
            Self::Scored(_) => 0.0,
            Self::Sampled(result) => result.votes.pass_power_k,
            Self::Binary(result) => {
                if result.passed {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }

    /// The weight this result carries in `pass_rate`: its authored weight, else 1. A rubric
    /// score has none and reads as 0; callers filter with `counts_toward_pass_rate` first.
    pub fn weight(&self) -> f64 {
        match self {
            Self::Scored(_) => 0.0,
            Self::Sampled(result) => result.weight.unwrap_or(1.0),
            Self::Binary(result) => result.weight.unwrap_or(1.0),
        }
    }

    /// Stamp the authored weight. A rubric score takes none, so this leaves it alone.
    pub fn set_weight(&mut self, weight: Option<f64>) {
        match self {
            Self::Scored(_) => {}
            Self::Sampled(result) => result.weight = weight,
            Self::Binary(result) => result.weight = weight,
        }
    }

    /// Whether this result enters the run's pass/fail summary: a pass/fail result with weight
    /// above 0.
    pub fn counts_toward_pass_rate(&self) -> bool {
        self.is_pass_fail() && self.weight() > 0.0
    }

    /// The marker saying why a check established neither a pass nor a failure. Only a binary
    /// result can carry one; sampled and rubric results read `None`.
    pub fn unverifiable(&self) -> Option<CheckUnverifiable> {
        match self {
            Self::Binary(result) => result.unverifiable,
            Self::Scored(_) | Self::Sampled(_) => None,
        }
    }
}

/// Which grader produced an assertion result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grader {
    TranscriptCheck,
    PlanningCheck,
    LlmJudge,
    RubricJudge,
    CommandCheck,
    DiffScope,
    MutationCheck,
}

/// Which `evals.json` supplied the assertions a grading measured against.
///
/// The treatment stays frozen at what ran, but assertions are the measuring
/// instrument and are authored after the dispatch they grade, so the file they
/// came from is recorded rather than assumed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssertionSource {
    /// The `evals.json` the graded assertions came from.
    pub path: String,
    /// Digest over every graded eval's grading fields, so two gradings can be
    /// compared without diffing the file they were read from.
    pub digest: String,
    /// True when the live file replaced the assertions the run froze.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refreshed: bool,
}

/// The full grading output for one run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GradingResult {
    pub assertion_results: Vec<GradedAssertionResult>,
    // Substantive results + summary first, then the optional meta block —
    // grading.json reads as "the verdict, then the validity check on it".
    pub summary: GradingSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_results: Option<Vec<MetaResult>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_summary: Option<MetaSummary>,
    /// Which `evals.json` supplied the assertions above. Absent in gradings
    /// written before the source was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assertion_source: Option<AssertionSource>,
    /// Rubric-score rollup, present only when the run graded at least one
    /// `rubric_judge` assertion. Appended last so gradings without one keep
    /// their exact shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score_summary: Option<ScoreSummary>,
}

/// Per-run rollup of the `rubric_judge` assertions. Assertions with no
/// verified verdict are counted as unverifiable and excluded from every score,
/// so a 0 here always means a judge chose a level worth 0.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScoreSummary {
    /// Rubric assertions in this run.
    pub total: u32,
    /// Rubric assertions with at least one verified verdict.
    pub scored: u32,
    /// Rubric assertions with no verified verdict.
    pub unverifiable: u32,
    /// Verdicts, across every rubric assertion, that carry no score.
    pub unverifiable_samples: u32,
    /// Sum of the scored assertions' mean points.
    pub points: f64,
    /// Sum of the scored assertions' highest level.
    pub max_points: u32,
    /// Equal-weight mean of the scored assertions' normalized scores; `None`
    /// when no assertion scored. The run-level rubric endpoint.
    pub normalized: Option<f64>,
}

impl ScoreSummary {
    /// Roll up the rubric results among `results`; `None` when there are none.
    pub fn from_results(results: &[GradedAssertionResult]) -> Option<Self> {
        let scored: Vec<&ScoredAssertionResult> = results
            .iter()
            .filter_map(|result| match result {
                GradedAssertionResult::Scored(scored) => Some(scored),
                _ => None,
            })
            .collect();
        if scored.is_empty() {
            return None;
        }
        let verified: Vec<&ScoredAssertionResult> = scored
            .iter()
            .copied()
            .filter(|result| result.score.points.is_some())
            .collect();
        let normalized: Vec<f64> = verified
            .iter()
            .filter_map(|result| result.score.normalized)
            .collect();
        Some(Self {
            total: scored.len() as u32,
            scored: verified.len() as u32,
            unverifiable: (scored.len() - verified.len()) as u32,
            unverifiable_samples: scored.iter().map(|result| result.score.unverifiable).sum(),
            points: verified
                .iter()
                .filter_map(|result| result.score.points)
                .sum(),
            max_points: verified.iter().map(|result| result.max_points).sum(),
            normalized: (!normalized.is_empty())
                .then(|| normalized.iter().sum::<f64>() / normalized.len() as f64),
        })
    }
}

/// Legacy pass/fail tallies for an entirely binary grading.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BinaryGradingSummary {
    pub passed: u32,
    pub failed: u32,
    pub total: u32,
    pub pass_rate: f64,
    /// Counted results that carry an `unverifiable` marker; each is also in `failed`.
    #[serde(default, skip_serializing_if = "is_zero_count")]
    pub unverifiable: u32,
}

/// Weighted-mean endpoints for a grading containing sampled judges.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SampledGradingSummary {
    pub total: u32,
    /// Compatibility alias for `vote_proportion`.
    pub pass_rate: f64,
    pub vote_proportion: f64,
    pub pass_power_k: f64,
    /// Counted results that carry an `unverifiable` marker; each also weighs 0 in
    /// `vote_proportion`.
    #[serde(default, skip_serializing_if = "is_zero_count")]
    pub unverifiable: u32,
}

fn is_zero_count(count: &u32) -> bool {
    *count == 0
}

/// Per-run grading summary, preserving the exact legacy shape until an
/// assertion requests more than one judge verdict.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GradingSummary {
    Sampled(SampledGradingSummary),
    Binary(BinaryGradingSummary),
}

impl GradingSummary {
    /// The run's pass/fail summary over the results that count toward it (see
    /// `counts_toward_pass_rate`). Counts are unweighted; the rates are weighted means.
    pub fn from_results(results: &[GradedAssertionResult]) -> Self {
        let scored: Vec<&GradedAssertionResult> = results
            .iter()
            .filter(|result| result.counts_toward_pass_rate())
            .collect();
        let total = scored.len() as u32;
        let unverifiable = scored
            .iter()
            .filter(|result| result.unverifiable().is_some())
            .count() as u32;
        let mean = |value: fn(&GradedAssertionResult) -> f64| {
            weighted_mean(scored.iter().map(|result| (result.weight(), value(result))))
        };
        if scored
            .iter()
            .any(|result| matches!(result, GradedAssertionResult::Sampled(_)))
        {
            let vote_proportion = mean(GradedAssertionResult::vote_proportion);
            Self::Sampled(SampledGradingSummary {
                total,
                pass_rate: vote_proportion,
                vote_proportion,
                pass_power_k: mean(GradedAssertionResult::pass_power_k),
                unverifiable,
            })
        } else {
            let passed = scored
                .iter()
                .filter(|result| result.vote_proportion() == 1.0)
                .count() as u32;
            Self::Binary(BinaryGradingSummary {
                passed,
                failed: total - passed,
                total,
                pass_rate: mean(GradedAssertionResult::vote_proportion),
                unverifiable,
            })
        }
    }

    /// Pass/fail assertions this summary covers.
    pub fn total(self) -> u32 {
        match self {
            Self::Sampled(summary) => summary.total,
            Self::Binary(summary) => summary.total,
        }
    }

    pub fn pass_rate(self) -> f64 {
        match self {
            Self::Sampled(summary) => summary.pass_rate,
            Self::Binary(summary) => summary.pass_rate,
        }
    }

    pub fn vote_proportion(self) -> Option<f64> {
        match self {
            Self::Sampled(summary) => Some(summary.vote_proportion),
            Self::Binary(_) => None,
        }
    }

    pub fn pass_power_k(self) -> Option<f64> {
        match self {
            Self::Sampled(summary) => Some(summary.pass_power_k),
            Self::Binary(_) => None,
        }
    }
}

/// `sum(weight * value) / sum(weight)` over `(weight, value)` pairs; 0 for none. With every
/// weight 1 this is the plain mean, bit for bit: `1.0 * x == x` and the sums run in order.
fn weighted_mean(pairs: impl Iterator<Item = (f64, f64)>) -> f64 {
    let (mut weighted, mut weights) = (0.0, 0.0);
    for (weight, value) in pairs {
        weighted += weight * value;
        weights += weight;
    }
    if weights == 0.0 {
        0.0
    } else {
        weighted / weights
    }
}

/// Tallies for the meta-assertions, plus the skill-invocation determination.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MetaSummary {
    pub passed: u32,
    pub failed: u32,
    pub total: u32,
    /// Whether the skill was observed in use: for a `__skill_invoked` run, when any
    /// treatment member's check passed; for a `__skill_not_invoked` run, when any member's
    /// check found it used. `None` (serialized `null`) when the run could not settle it: a
    /// negative run with an unverifiable member and no observed use.
    pub skill_invoked: Option<bool>,
    /// Meta results that carry an `unverifiable` marker. Each is also in `failed`.
    #[serde(default, skip_serializing_if = "is_zero_count")]
    pub unverifiable: u32,
}

#[cfg(test)]
#[path = "grading_meta_tests.rs"]
mod meta_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// One rubric assertion result on a `min..=max` scale; `None` is a verdict
    /// that never arrived.
    fn rubric_result(
        id: &str,
        min: u32,
        max: u32,
        verdicts: &[Option<u32>],
    ) -> GradedAssertionResult {
        let samples = verdicts
            .iter()
            .zip(1..)
            .map(|(&points, sample_index)| RubricSampleResult {
                sample_index,
                points,
                unverifiable: points.is_none().then_some(UnverifiableReason::Missing),
                evidence: String::new(),
                confidence: 0.0,
            })
            .collect();
        GradedAssertionResult::Scored(ScoredAssertionResult::from_samples(
            id.to_string(),
            min,
            max,
            samples,
        ))
    }

    /// A binary result that passed or failed, with an authored weight.
    fn binary(id: &str, passed: bool, weight: Option<f64>) -> GradedAssertionResult {
        GradedAssertionResult::Binary(AssertionResult {
            id: id.to_string(),
            passed,
            evidence: String::new(),
            confidence: None,
            grader: None,
            weight,
            unverifiable: None,
        })
    }

    /// A sampled result with `passed_votes` of `total` verdicts passing.
    fn sampled(
        id: &str,
        passed_votes: u32,
        total: u32,
        weight: Option<f64>,
    ) -> GradedAssertionResult {
        let proportion = f64::from(passed_votes) / f64::from(total);
        GradedAssertionResult::Sampled(SampledAssertionResult {
            id: id.to_string(),
            grader: Grader::LlmJudge,
            votes: JudgeVotes {
                passed: passed_votes,
                failed: total - passed_votes,
                total,
                proportion,
                pass_power_k: proportion.powf(f64::from(total)),
            },
            judge_samples: Vec::new(),
            weight,
        })
    }

    fn score(result: &GradedAssertionResult) -> RubricScore {
        let GradedAssertionResult::Scored(scored) = result else {
            panic!("expected a rubric-scored result");
        };
        scored.score
    }

    #[test]
    fn assertion_score_is_the_mean_of_its_verified_verdicts() {
        let result = rubric_result("defect", 0, 2, &[Some(2), Some(0), None, Some(1)]);
        assert_eq!(
            score(&result),
            RubricScore {
                points: Some(1.0),
                normalized: Some(0.5),
                verified: 3,
                unverifiable: 1,
                total: 4,
            }
        );
    }

    #[test]
    fn normalized_score_counts_from_the_lowest_level() {
        // On a 1-5 scale a 2 is a quarter of the way up, not two fifths.
        let result = rubric_result("clarity", 1, 5, &[Some(2)]);
        assert_eq!(score(&result).points, Some(2.0));
        assert_eq!(score(&result).normalized, Some(0.25));
    }

    #[test]
    fn run_score_is_the_equal_weight_mean_of_the_scored_assertions() {
        let results = [
            rubric_result("defect", 0, 2, &[Some(2)]),
            rubric_result("clarity", 1, 5, &[Some(2), None]),
            rubric_result("tone", 0, 2, &[None, None]),
            binary("compiles", true, None),
        ];
        assert_eq!(
            ScoreSummary::from_results(&results),
            Some(ScoreSummary {
                total: 3,
                scored: 2,
                unverifiable: 1,
                unverifiable_samples: 3,
                points: 4.0,
                max_points: 7,
                // (1.0 + 0.25) / 2: the unscored assertion carries no weight.
                normalized: Some(0.625),
            })
        );
    }

    fn binary_summary(passed: u32, failed: u32, total: u32, pass_rate: f64) -> GradingSummary {
        GradingSummary::Binary(BinaryGradingSummary {
            passed,
            failed,
            total,
            pass_rate,
            unverifiable: 0,
        })
    }

    #[test]
    fn equal_weights_give_the_plain_counts_and_rate() {
        let results = [
            binary("a", true, None),
            binary("b", true, None),
            binary("c", false, None),
        ];
        assert_eq!(
            GradingSummary::from_results(&results),
            binary_summary(2, 1, 3, 2.0 / 3.0)
        );
    }

    #[test]
    fn weighted_rate_counts_unweighted_but_rates_weighted() {
        let results = [
            binary("gate-1", true, None),
            binary("gate-2", true, None),
            binary("cheap-1", true, Some(0.25)),
            binary("cheap-2", false, Some(0.25)),
            binary("cheap-3", false, Some(0.25)),
            binary("cheap-4", false, Some(0.25)),
        ];
        // (2 * 1 + 1 * 0.25) / (2 * 1 + 4 * 0.25) = 2.25 / 3
        assert_eq!(
            GradingSummary::from_results(&results),
            binary_summary(3, 3, 6, 0.75)
        );
    }

    #[test]
    fn a_zero_weight_result_is_not_scored() {
        let results = [
            binary("gate", true, None),
            binary("trivia", false, Some(0.0)),
        ];
        assert_eq!(
            GradingSummary::from_results(&results),
            binary_summary(1, 0, 1, 1.0)
        );
    }

    #[test]
    fn a_run_whose_results_all_have_zero_weight_has_an_empty_binary_summary() {
        let results = [binary("a", true, Some(0.0)), binary("b", false, Some(0.0))];
        assert_eq!(
            GradingSummary::from_results(&results),
            binary_summary(0, 0, 0, 0.0)
        );
    }

    #[test]
    fn the_sampled_summary_weights_vote_proportion_and_pass_power_k() {
        // One of two votes: proportion 0.5, pass^k 0.25.
        let results = [
            sampled("judge", 1, 2, None),
            binary("gate", true, Some(3.0)),
        ];
        assert_eq!(
            GradingSummary::from_results(&results),
            GradingSummary::Sampled(SampledGradingSummary {
                total: 2,
                pass_rate: 0.875,
                vote_proportion: 0.875,
                // (1 * 0.25 + 3 * 1) / 4
                pass_power_k: 0.8125,
                unverifiable: 0,
            })
        );
    }

    #[test]
    fn a_zero_weight_sampled_result_does_not_make_the_summary_sampled() {
        let results = [
            sampled("judge", 1, 2, Some(0.0)),
            binary("gate", true, None),
        ];
        assert_eq!(
            GradingSummary::from_results(&results),
            binary_summary(1, 0, 1, 1.0)
        );
    }

    #[test]
    fn rubric_results_never_count_toward_the_summary_and_take_no_weight() {
        let mut rubric = rubric_result("defect", 0, 2, &[Some(2)]);
        let results = [
            rubric.clone(),
            binary("gate", true, None),
            binary("other", false, None),
        ];
        assert_eq!(
            GradingSummary::from_results(&results),
            binary_summary(1, 1, 2, 0.5)
        );

        rubric.set_weight(Some(2.0));
        assert_eq!(rubric.weight(), 0.0);
        assert!(!rubric.counts_toward_pass_rate());
        assert_eq!(rubric, rubric_result("defect", 0, 2, &[Some(2)]));
    }

    #[test]
    fn a_result_serializes_its_weight_only_when_authored() {
        let unweighted = serde_json::to_value(binary("a", true, None)).unwrap();
        assert!(unweighted.get("weight").is_none());

        let informational = serde_json::to_value(binary("a", true, Some(0.0))).unwrap();
        assert_eq!(informational["weight"], serde_json::json!(0.0));

        for result in [binary("a", true, Some(0.5)), sampled("b", 1, 2, Some(0.5))] {
            let round_trip: GradedAssertionResult =
                serde_json::from_value(serde_json::to_value(&result).unwrap()).unwrap();
            assert_eq!(round_trip, result);
            assert_eq!(round_trip.weight(), 0.5);
        }
    }

    /// A failed binary result carrying `marker`, with an authored weight.
    fn with_marker(
        id: &str,
        marker: CheckUnverifiable,
        weight: Option<f64>,
    ) -> GradedAssertionResult {
        let GradedAssertionResult::Binary(mut result) = binary(id, false, weight) else {
            unreachable!("binary builds a binary result");
        };
        result.unverifiable = Some(marker);
        GradedAssertionResult::Binary(result)
    }

    #[test]
    fn an_unverifiable_result_is_a_failure_and_is_tallied_separately() {
        let results = [
            binary("pass", true, None),
            binary("fail", false, None),
            with_marker("hung", CheckUnverifiable::TimedOut, None),
        ];
        assert_eq!(
            GradingSummary::from_results(&results),
            GradingSummary::Binary(BinaryGradingSummary {
                passed: 1,
                failed: 2,
                total: 3,
                pass_rate: 1.0 / 3.0,
                unverifiable: 1,
            })
        );
    }

    #[test]
    fn a_zero_weight_unverifiable_result_is_not_tallied() {
        let results = [
            binary("pass", true, None),
            with_marker("hung", CheckUnverifiable::TimedOut, Some(0.0)),
        ];
        assert_eq!(
            GradingSummary::from_results(&results),
            binary_summary(1, 0, 1, 1.0)
        );
    }

    #[test]
    fn the_unverifiable_tally_is_omitted_from_a_serialized_summary_when_zero_and_present_otherwise()
    {
        let none = GradingSummary::from_results(&[binary("a", true, None)]);
        let value = serde_json::to_value(none).unwrap();
        assert!(value.get("unverifiable").is_none(), "{value}");

        let some =
            GradingSummary::from_results(&[with_marker("a", CheckUnverifiable::CouldNotRun, None)]);
        let value = serde_json::to_value(some).unwrap();
        assert_eq!(value["unverifiable"], serde_json::json!(1));
        assert_eq!(value["failed"], serde_json::json!(1));

        // The sampled summary carries the same tally; it too counts results with a marker.
        let sampled_some = GradingSummary::from_results(&[
            sampled("judge", 1, 2, None),
            with_marker("hung", CheckUnverifiable::TimedOut, None),
        ]);
        let value = serde_json::to_value(sampled_some).unwrap();
        assert_eq!(value["unverifiable"], serde_json::json!(1));
        let sampled_none = GradingSummary::from_results(&[sampled("judge", 1, 2, None)]);
        let value = serde_json::to_value(sampled_none).unwrap();
        assert!(value.get("unverifiable").is_none(), "{value}");

        // A summary written before the field existed still reads, as no unverifiable results.
        let legacy: GradingSummary = serde_json::from_value(
            serde_json::json!({"passed": 1, "failed": 0, "total": 1, "pass_rate": 1.0}),
        )
        .unwrap();
        assert_eq!(legacy, binary_summary(1, 0, 1, 1.0));
    }

    #[test]
    fn check_unverifiable_labels_match_their_serialized_form() {
        let labels = [
            (CheckUnverifiable::TimedOut, "timed_out"),
            (CheckUnverifiable::CouldNotRun, "could_not_run"),
            (CheckUnverifiable::Inconclusive, "inconclusive"),
            (CheckUnverifiable::EvidenceIncomplete, "evidence_incomplete"),
        ];
        for (kind, label) in labels {
            assert_eq!(kind.as_str(), label);
            assert_eq!(
                serde_json::to_value(kind).unwrap(),
                serde_json::json!(label)
            );
        }
    }

    #[test]
    fn a_marker_round_trips_on_a_binary_result_and_on_a_meta_result() {
        let result = with_marker("hung", CheckUnverifiable::TimedOut, None);
        assert_eq!(result.unverifiable(), Some(CheckUnverifiable::TimedOut));
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(value["unverifiable"], serde_json::json!("timed_out"));
        let round_trip: GradedAssertionResult = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, result);

        let meta = MetaResult {
            id: "skill-invoked".to_string(),
            skill_name: None,
            passed: false,
            via: None,
            evidence: "no transcript".to_string(),
            confidence: None,
            grader: None,
            unverifiable: Some(CheckUnverifiable::EvidenceIncomplete),
        };
        let value = serde_json::to_value(&meta).unwrap();
        assert_eq!(
            value["unverifiable"],
            serde_json::json!("evidence_incomplete")
        );
        assert_eq!(serde_json::from_value::<MetaResult>(value).unwrap(), meta);
        let unmarked = MetaResult {
            unverifiable: None,
            ..meta
        };
        let value = serde_json::to_value(&unmarked).unwrap();
        assert!(value.get("unverifiable").is_none(), "{value}");

        // Results without the marker carry none, and a sampled or rubric result cannot have one.
        assert_eq!(binary("a", false, None).unverifiable(), None);
        assert_eq!(sampled("b", 1, 2, None).unverifiable(), None);
        assert_eq!(rubric_result("c", 0, 2, &[Some(1)]).unverifiable(), None);
    }

    #[test]
    fn a_via_label_round_trips_on_a_meta_result_and_is_absent_when_unset() {
        let meta = MetaResult {
            id: "__skill_invoked".to_string(),
            skill_name: None,
            passed: true,
            via: Some(SkillUseVia::StagedRead),
            evidence: "read".to_string(),
            confidence: Some(1.0),
            grader: Some(Grader::TranscriptCheck),
            unverifiable: None,
        };
        let value = serde_json::to_value(&meta).unwrap();
        assert_eq!(value["via"], serde_json::json!("staged_read"));
        assert_eq!(serde_json::from_value::<MetaResult>(value).unwrap(), meta);
        let signature = serde_json::to_value(SkillUseVia::Signature).unwrap();
        assert_eq!(signature, serde_json::json!("signature"));

        let unlabelled = MetaResult { via: None, ..meta };
        let value = serde_json::to_value(&unlabelled).unwrap();
        assert!(value.get("via").is_none(), "{value}");
    }
}
