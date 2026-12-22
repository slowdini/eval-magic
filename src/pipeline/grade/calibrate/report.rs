//! Reading calibration verdicts back and writing `calibration.json`.

use serde::Serialize;
use serde_json::Value;

use crate::adapters::HarnessAdapter;
use crate::core::fs::write_json;
use crate::core::{DispatchRole, RubricSampleResult, UnverifiableReason};
use crate::pipeline::error::PipelineError;
use crate::pipeline::io::now_iso8601;
use crate::pipeline::usage::{RoleUsage, collect_run_usage};
use crate::validation::{SchemaName, validate_against_schema};

use super::super::rubric_verdict::grade_rubric_judge;
use super::{CalibrationPlan, RubricCoverage, join_points};

/// What [`report_calibration`] records beside the verdicts.
pub struct ReportMeta<'a> {
    /// The harness the judges ran on, when the run names one.
    pub harness: Option<String>,
    /// The run's default judge model, when set.
    pub judge_model: Option<String>,
    /// Reads the judge dispatches' captured event logs for usage.
    pub adapter: &'a dyn HarnessAdapter,
}

/// How a fixture's verdicts compare with its expected level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FixtureStatus {
    /// Every verdict is verified and equals the expected level.
    Matched,
    /// At least one verified verdict differs from the expected level, whatever the others are.
    Mismatched,
    /// No verified verdict differs, but at least one verdict is not verified.
    Unverifiable,
}

/// One fixture's outcome.
#[derive(Debug, Clone, Serialize)]
pub struct FixtureResult {
    /// The fixture file's stem.
    pub fixture: String,
    /// The cell directory's name.
    pub cell: String,
    /// The eval whose prompt the judge saw.
    pub eval_id: String,
    /// The `rubric_judge` assertion the fixture calibrates.
    pub assertion_id: String,
    /// The level the judge should have awarded.
    pub expected_points: u32,
    /// How the verdicts compare with `expected_points`.
    pub status: FixtureStatus,
    /// One verdict per requested sample, unverifiable ones included.
    pub verdicts: Vec<RubricSampleResult>,
    /// What the fixture's judge dispatches reported, over every verdict the report rests on
    /// (reused ones included). Absent when no judge dispatch left a capture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<RoleUsage>,
}

impl FixtureResult {
    /// The status as the console shows it; an unverifiable fixture names each distinct reason.
    fn label(&self) -> String {
        match self.status {
            FixtureStatus::Matched => "matched".to_string(),
            FixtureStatus::Mismatched => "MISMATCH".to_string(),
            FixtureStatus::Unverifiable => {
                let mut reasons: Vec<&str> = Vec::new();
                for reason in self
                    .verdicts
                    .iter()
                    .filter_map(|verdict| verdict.unverifiable)
                {
                    let name = reason_name(reason);
                    if !reasons.contains(&name) {
                        reasons.push(name);
                    }
                }
                format!("UNVERIFIABLE ({})", reasons.join(", "))
            }
        }
    }
}

/// An unverifiable reason as it serializes.
fn reason_name(reason: UnverifiableReason) -> &'static str {
    match reason {
        UnverifiableReason::Missing => "missing",
        UnverifiableReason::Malformed => "malformed",
        UnverifiableReason::OffRubric => "off_rubric",
        UnverifiableReason::JudgeUnverifiable => "judge_unverifiable",
    }
}

/// Fixture counts by status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReportSummary {
    /// Fixtures judged.
    pub fixtures: usize,
    /// Fixtures with status [`FixtureStatus::Matched`].
    pub matched: usize,
    /// Fixtures with status [`FixtureStatus::Mismatched`].
    pub mismatched: usize,
    /// Fixtures with status [`FixtureStatus::Unverifiable`].
    pub unverifiable: usize,
}

/// The contents of `calibration.json`.
#[derive(Debug, Serialize)]
pub struct CalibrationReport {
    /// When the report was written, ISO 8601.
    pub generated: String,
    /// The harness the judges ran on, when the run names one.
    pub harness: Option<String>,
    /// The run's default judge model, when set.
    pub judge_model: Option<String>,
    /// One result per selected fixture, in fixture-file-name order.
    pub fixtures: Vec<FixtureResult>,
    /// Coverage of each rubric that has a selected fixture, copied from the plan.
    pub rubrics: Vec<RubricCoverage>,
    /// `<eval>/<assertion>` of each rubric no selected fixture names, copied from the plan.
    pub uncalibrated_rubrics: Vec<String>,
    /// Fixture counts by status.
    pub summary: ReportSummary,
    /// Operator-facing notes; the caller prints them. Not part of the artifact.
    #[serde(skip)]
    pub warnings: Vec<String>,
}

impl CalibrationReport {
    /// Fixtures that did not match: mismatched plus unverifiable.
    pub fn not_matched(&self) -> usize {
        self.summary.mismatched + self.summary.unverifiable
    }

    /// The console summary: one block per rubric, the rubrics with no fixture, and a totals
    /// line. No trailing newline.
    pub fn render(&self) -> String {
        let mut lines = Vec::new();
        for rubric in &self.rubrics {
            lines.push(format!(
                "{} / {} (levels {})",
                rubric.eval_id,
                rubric.assertion_id,
                join_points(&rubric.levels)
            ));
            let results: Vec<&FixtureResult> = self
                .fixtures
                .iter()
                .filter(|result| {
                    result.eval_id == rubric.eval_id && result.assertion_id == rubric.assertion_id
                })
                .collect();
            let width = results
                .iter()
                .map(|result| result.fixture.chars().count())
                .max()
                .unwrap_or(0);
            for result in results {
                let id = &result.fixture;
                let expected = result.expected_points;
                let judged = result
                    .verdicts
                    .iter()
                    .map(|verdict| verdict.points.map_or("-".to_string(), |p| p.to_string()))
                    .collect::<Vec<_>>()
                    .join(", ");
                let label = result.label();
                lines.push(format!(
                    "  {id:<width$}  expected {expected}  judged {judged}  {label}"
                ));
            }
            if !rubric.levels_without_fixture.is_empty() {
                lines.push(format!(
                    "  levels with no fixture: {}",
                    join_points(&rubric.levels_without_fixture)
                ));
            }
        }
        if !self.uncalibrated_rubrics.is_empty() {
            lines.push(format!(
                "Rubrics with no fixture: {}",
                self.uncalibrated_rubrics.join(", ")
            ));
        }
        let summary = &self.summary;
        lines.push(format!(
            "Calibration: {} of {} fixture(s) matched, {} mismatched, {} unverifiable.",
            summary.matched, summary.fixtures, summary.mismatched, summary.unverifiable
        ));
        lines.join("\n")
    }
}

/// Read the verdicts the judges wrote, classify each fixture, and write `calibration.json`.
///
/// A verdict that is missing, malformed or off the rubric makes its fixture unverifiable, never
/// a mismatch. The result's warnings name each such verdict file; the plan's own warnings stay on
/// the plan.
pub fn report_calibration(
    plan: &CalibrationPlan,
    meta: ReportMeta,
) -> Result<CalibrationReport, PipelineError> {
    let mut warnings = Vec::new();
    let mut fixtures = Vec::with_capacity(plan.fixtures.len());
    for fixture in &plan.fixtures {
        let verdicts = grade_rubric_judge(
            &fixture.rubric,
            fixture.sample_count,
            &fixture.cell_dir.join("judge-responses"),
            true,
            &mut warnings,
        )?
        .judge_samples;
        let usage = collect_run_usage(&fixture.cell_dir, Some(meta.adapter))
            .rounded()
            .role(DispatchRole::Judge)
            .cloned();
        fixtures.push(FixtureResult {
            fixture: fixture.fixture_id.clone(),
            cell: fixture.cell.clone(),
            eval_id: fixture.eval_id.clone(),
            assertion_id: fixture.assertion_id.clone(),
            expected_points: fixture.expected_points,
            status: classify(fixture.expected_points, &verdicts),
            verdicts,
            usage,
        });
    }
    let count = |status: FixtureStatus| fixtures.iter().filter(|r| r.status == status).count();
    let summary = ReportSummary {
        fixtures: fixtures.len(),
        matched: count(FixtureStatus::Matched),
        mismatched: count(FixtureStatus::Mismatched),
        unverifiable: count(FixtureStatus::Unverifiable),
    };
    let report = CalibrationReport {
        generated: now_iso8601(),
        harness: meta.harness,
        judge_model: meta.judge_model,
        fixtures,
        rubrics: plan.rubrics.clone(),
        uncalibrated_rubrics: plan.uncalibrated_rubrics.clone(),
        summary,
        warnings,
    };
    let report_path = plan.report_path();
    validate_against_schema::<Value>(
        SchemaName::CalibrationReport,
        &serde_json::to_value(&report)?,
        &report_path.to_string_lossy(),
    )?;
    write_json(&report_path, &report)?;
    Ok(report)
}

/// Compare a fixture's verdicts with its expected level. One verified verdict at another level
/// is a mismatch even beside unverifiable ones: the judge was shown to disagree.
fn classify(expected: u32, verdicts: &[RubricSampleResult]) -> FixtureStatus {
    if verdicts
        .iter()
        .any(|verdict| verdict.points.is_some_and(|points| points != expected))
    {
        FixtureStatus::Mismatched
    } else if !verdicts.is_empty()
        && verdicts
            .iter()
            .all(|verdict| verdict.points == Some(expected))
    {
        FixtureStatus::Matched
    } else {
        FixtureStatus::Unverifiable
    }
}
