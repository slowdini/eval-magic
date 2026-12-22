//! Reading `rubric_judge` verdict files.
//!
//! A pass/fail verdict that is missing or sloppy degrades to FAIL, which is
//! indistinguishable from a judge that failed the run. A rubric score cannot
//! afford that: 0 is a level a judge can choose. So every way a verdict can
//! fail to name an authored level becomes an explicit
//! [`UnverifiableReason`], and only a verdict naming one counts toward the
//! score.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::core::{
    AssertionRubricJudge, RubricSampleResult, ScoredAssertionResult, UnverifiableReason,
};
use crate::pipeline::error::PipelineError;

use super::judge_tasks::judge_response_stem;

/// Read every requested verdict for one rubric assertion and score it.
/// Unverifiable verdicts are kept beside the verified ones; each produces one
/// operator warning naming its file.
pub(super) fn grade_rubric_judge(
    rubric: &AssertionRubricJudge,
    sample_count: u32,
    judge_responses_dir: &Path,
    read_responses: bool,
    warnings: &mut Vec<String>,
) -> Result<ScoredAssertionResult, PipelineError> {
    let mut samples = Vec::with_capacity(sample_count as usize);
    for index in 1..=sample_count {
        let stem = judge_response_stem(&rubric.id, (sample_count > 1).then_some(index));
        let path = judge_responses_dir.join(format!("{stem}.json"));
        let sample = if read_responses && path.exists() {
            parse_rubric_verdict(rubric, index, &fs::read_to_string(&path)?)
        } else {
            RubricSampleResult {
                sample_index: index,
                points: None,
                unverifiable: Some(UnverifiableReason::Missing),
                evidence: format!("judge response missing at {}", path.display()),
                confidence: 0.0,
            }
        };
        // Only a response file the operator can inspect or re-dispatch is
        // warned about. A judge that answered `points: null` did its job.
        let fault = match sample.unverifiable {
            Some(UnverifiableReason::Missing) => Some("missing"),
            Some(UnverifiableReason::Malformed) => Some("malformed"),
            Some(UnverifiableReason::OffRubric) => Some("off-rubric"),
            Some(UnverifiableReason::JudgeUnverifiable) | None => None,
        };
        if let Some(fault) = fault {
            warnings.push(format!(
                "{fault} rubric judge response: {} (verdict will be unverifiable)",
                path.display()
            ));
        }
        samples.push(sample);
    }
    let (min_points, max_points) = rubric.point_range();
    Ok(ScoredAssertionResult::from_samples(
        rubric.id.clone(),
        min_points,
        max_points,
        samples,
    ))
}

/// Interpret one verdict file's contents. Never fails: an unusable verdict is
/// an unverifiable sample, with the reason and whatever evidence it carried.
pub(super) fn parse_rubric_verdict(
    rubric: &AssertionRubricJudge,
    sample_index: u32,
    raw: &str,
) -> RubricSampleResult {
    let unverifiable = |reason, evidence: String, confidence| RubricSampleResult {
        sample_index,
        points: None,
        unverifiable: Some(reason),
        evidence,
        confidence,
    };
    let Ok(Value::Object(verdict)) = serde_json::from_str::<Value>(raw) else {
        return unverifiable(
            UnverifiableReason::Malformed,
            "judge response is not a JSON object".to_string(),
            0.0,
        );
    };
    let evidence = verdict
        .get("evidence")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let confidence = verdict
        .get("confidence")
        .and_then(Value::as_f64)
        .map_or(0.0, |confidence| confidence.clamp(0.0, 1.0));
    match verdict.get("points") {
        None => unverifiable(
            UnverifiableReason::Malformed,
            with_reason("judge response has no `points` key", &evidence),
            confidence,
        ),
        Some(Value::Null) => {
            unverifiable(UnverifiableReason::JudgeUnverifiable, evidence, confidence)
        }
        Some(value) => match whole_points(value) {
            Some(points) if rubric.has_level(points) => RubricSampleResult {
                sample_index,
                points: Some(points),
                unverifiable: None,
                evidence,
                confidence,
            },
            Some(points) => unverifiable(
                UnverifiableReason::OffRubric,
                with_reason(
                    &format!("judge chose {points} points, which is not an authored level"),
                    &evidence,
                ),
                confidence,
            ),
            None => unverifiable(
                UnverifiableReason::Malformed,
                with_reason(
                    &format!("judge `points` is {value}, not a whole number"),
                    &evidence,
                ),
                confidence,
            ),
        },
    }
}

/// A JSON number that is a non-negative whole value (`3` or `3.0`).
fn whole_points(value: &Value) -> Option<u32> {
    if let Some(points) = value.as_u64() {
        return u32::try_from(points).ok();
    }
    let points = value.as_f64()?;
    (points >= 0.0 && points.fract() == 0.0 && points <= f64::from(u32::MAX))
        .then_some(points as u32)
}

fn with_reason(reason: &str, evidence: &str) -> String {
    if evidence.is_empty() {
        reason.to_string()
    } else {
        format!("{reason}; judge evidence: {evidence}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::RubricLevel;

    fn rubric() -> AssertionRubricJudge {
        AssertionRubricJudge {
            id: "tested".to_string(),
            question: "How well tested?".to_string(),
            levels: [0, 1, 2]
                .map(|points| RubricLevel {
                    points,
                    criteria: format!("level {points}"),
                })
                .to_vec(),
            model: None,
            samples: None,
        }
    }

    #[test]
    fn an_authored_level_verifies_including_zero() {
        for points in [0, 2] {
            let sample = parse_rubric_verdict(
                &rubric(),
                1,
                &format!(r#"{{"points": {points}, "evidence": "quote", "confidence": 0.8}}"#),
            );
            assert_eq!(sample.points, Some(points));
            assert_eq!(sample.unverifiable, None);
            assert_eq!(sample.evidence, "quote");
            assert_eq!(sample.confidence, 0.8);
        }
    }

    #[test]
    fn a_whole_float_counts_as_its_level() {
        let sample = parse_rubric_verdict(&rubric(), 1, r#"{"points": 1.0}"#);
        assert_eq!(sample.points, Some(1));
    }

    #[test]
    fn null_points_is_the_judge_reporting_unverifiable() {
        let sample = parse_rubric_verdict(
            &rubric(),
            1,
            r#"{"points": null, "evidence": "no tool list", "confidence": 1.0}"#,
        );
        assert_eq!(sample.points, None);
        assert_eq!(
            sample.unverifiable,
            Some(UnverifiableReason::JudgeUnverifiable)
        );
        assert_eq!(sample.evidence, "no tool list");
    }

    #[test]
    fn off_rubric_and_malformed_verdicts_are_unverifiable_with_a_reason() {
        let cases = [
            (
                r#"{"points": 7}"#,
                UnverifiableReason::OffRubric,
                "7 points",
            ),
            (r#"{"points": 1.5}"#, UnverifiableReason::Malformed, "1.5"),
            (r#"{"points": -1}"#, UnverifiableReason::Malformed, "-1"),
            (r#"{"points": "2"}"#, UnverifiableReason::Malformed, "\"2\""),
            (
                r#"{"passed": true}"#,
                UnverifiableReason::Malformed,
                "no `points`",
            ),
            ("not json", UnverifiableReason::Malformed, "not a JSON"),
            ("[1]", UnverifiableReason::Malformed, "not a JSON"),
        ];
        for (raw, reason, evidence) in cases {
            let sample = parse_rubric_verdict(&rubric(), 3, raw);
            assert_eq!(sample.points, None, "{raw}");
            assert_eq!(sample.unverifiable, Some(reason), "{raw}");
            assert!(
                sample.evidence.contains(evidence),
                "{raw}: {}",
                sample.evidence
            );
            assert_eq!(sample.sample_index, 3);
        }
    }

    #[test]
    fn missing_responses_are_unverifiable_and_warn() {
        let tmp = tempfile::TempDir::new().unwrap();
        fs::write(tmp.path().join("tested__sample-1.json"), r#"{"points": 2}"#).unwrap();
        let mut warnings = Vec::new();
        let result = grade_rubric_judge(&rubric(), 2, tmp.path(), true, &mut warnings).unwrap();
        assert_eq!(result.score.verified, 1);
        assert_eq!(result.score.unverifiable, 1);
        assert_eq!(result.score.points, Some(2.0));
        assert_eq!(result.score.normalized, Some(1.0));
        assert_eq!(
            result.judge_samples[1].unverifiable,
            Some(UnverifiableReason::Missing)
        );
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("tested__sample-2.json"),
            "{warnings:?}"
        );
    }

    #[test]
    fn no_verified_verdict_leaves_the_score_empty_not_zero() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mut warnings = Vec::new();
        let result = grade_rubric_judge(&rubric(), 1, tmp.path(), true, &mut warnings).unwrap();
        assert_eq!(result.score.points, None);
        assert_eq!(result.score.normalized, None);
        assert_eq!(result.score.unverifiable, 1);
    }

    #[test]
    fn a_judge_reported_unverifiable_verdict_is_not_warned_about() {
        let tmp = tempfile::TempDir::new().unwrap();
        fs::write(
            tmp.path().join("tested.json"),
            r#"{"points": null, "evidence": "no diff"}"#,
        )
        .unwrap();
        let mut warnings = Vec::new();
        let result = grade_rubric_judge(&rubric(), 1, tmp.path(), true, &mut warnings).unwrap();
        assert_eq!(
            result.judge_samples[0].unverifiable,
            Some(UnverifiableReason::JudgeUnverifiable)
        );
        assert_eq!(warnings, Vec::<String>::new());
    }

    #[test]
    fn each_unusable_response_is_warned_about_by_its_own_reason() {
        let tmp = tempfile::TempDir::new().unwrap();
        fs::write(tmp.path().join("tested__sample-1.json"), "not json").unwrap();
        fs::write(tmp.path().join("tested__sample-2.json"), r#"{"points": 7}"#).unwrap();
        let mut warnings = Vec::new();
        grade_rubric_judge(&rubric(), 3, tmp.path(), true, &mut warnings).unwrap();
        let expected = [
            ("malformed rubric judge response: ", "tested__sample-1.json"),
            (
                "off-rubric rubric judge response: ",
                "tested__sample-2.json",
            ),
            ("missing rubric judge response: ", "tested__sample-3.json"),
        ];
        assert_eq!(warnings.len(), expected.len(), "{warnings:?}");
        for (warning, (reason, file)) in warnings.iter().zip(expected) {
            assert!(warning.starts_with(reason), "{warning}");
            assert!(warning.contains(file), "{warning}");
        }
    }

    #[test]
    fn confidence_outside_zero_to_one_is_clamped() {
        for (confidence, expected) in [("1.7", 1.0), ("-0.2", 0.0)] {
            let sample = parse_rubric_verdict(
                &rubric(),
                1,
                &format!(r#"{{"points": 1, "confidence": {confidence}}}"#),
            );
            assert_eq!(sample.confidence, expected, "{confidence}");
        }
    }
}
