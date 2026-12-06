//! Grading artifact types shared by finalization and aggregation.

use serde::{Deserialize, Serialize};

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
    pub evidence: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grader: Option<Grader>,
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

impl UnverifiableReason {
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Malformed => "malformed",
            Self::OffRubric => "off_rubric",
            Self::JudgeUnverifiable => "judge_unverifiable",
        }
    }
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
}

/// Which grader produced an assertion result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grader {
    TranscriptCheck,
    LlmJudge,
    RubricJudge,
    CommandCheck,
    DiffScope,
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
}

/// Equal-assertion-weight endpoints for a grading containing sampled judges.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SampledGradingSummary {
    pub total: u32,
    /// Compatibility alias for `vote_proportion`.
    pub pass_rate: f64,
    pub vote_proportion: f64,
    pub pass_power_k: f64,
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

/// Tallies for the meta-assertions, plus the skill-invocation determination.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MetaSummary {
    pub passed: u32,
    pub failed: u32,
    pub total: u32,
    /// `None` (serialized `null`) when invocation could not be determined.
    pub skill_invoked: Option<bool>,
}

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
            GradedAssertionResult::Binary(AssertionResult {
                id: "compiles".to_string(),
                passed: true,
                evidence: String::new(),
                confidence: None,
                grader: None,
            }),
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
}
