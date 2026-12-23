//! Rubric calibration: judging supplied outputs against the level their author says they earn.
//!
//! A `rubric_judge` assertion can only be trusted if its judge awards each authored level to an
//! output that deserves it, and real runs rarely reach every level. A suite author instead keeps
//! hand-written outputs ("fixtures"), each tagged with the points a judge should award, in
//! `<skill>/evals/calibration/<id>.json`.
//!
//! [`plan_calibration`] turns the fixtures into judge tasks under one calibration directory: per
//! fixture a synthesized run record, a diff (the fixture's `patch_file`, or an explicit empty one),
//! an evidence bundle, and one prompt per judge sample, plus a `judge-tasks.json` of the same shape
//! iteration grading writes. Once judges have written their verdicts, [`report_calibration`] (in
//! the `report` submodule) reads them, compares each against the tagged level, and writes
//! `calibration.json`.
//!
//! Nothing here touches an iteration's own cells, and nothing the judge can read carries the
//! fixture id or the expected level. Library code never prints: warnings come back on
//! [`CalibrationPlan::warnings`] and [`CalibrationReport::warnings`].

mod fixtures;
mod report;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::core::fs::{artifact_path, fnv1a_hex, write_json};
use crate::core::{
    Assertion, AssertionRubricJudge, CodebaseRecord, CodebaseUse, ConversationEvent,
    ConversationRecord, ConversationStatus, Eval, EvalsConfig, RunRecord, ToolInvocation,
};
use crate::pipeline::diff_scope::diff_scope_from_patch;
use crate::pipeline::error::PipelineError;
use crate::validation::{SchemaName, validate_against_schema};

use super::evidence::{
    EvidenceBundle, JUDGE_PROMPT_BYTE_LIMIT, build_evidence_bundle, write_judge_run_record,
};
use super::judge_files::{DIFF_SCOPE_FILE, JUDGE_EVIDENCE_FILE};
use super::judge_sample_count;
use super::judge_tasks::{
    JudgeTask, build_rubric_judge_prompt, judge_response_stem, write_judge_tasks_file,
};
use fixtures::{
    FixtureToolInvocation, ResolvedFixture, fixture_paths, load_fixtures, resolve_fixtures,
};

pub use report::{
    CalibrationReport, FixtureResult, FixtureStatus, ReportMeta, ReportSummary, report_calibration,
};

/// The `condition` of every synthesized run record.
pub const CALIBRATION_CONDITION: &str = "calibration";

/// Where a suite keeps its calibration fixtures, relative to the suite directory (a skill's
/// `evals/`).
pub const CALIBRATION_FIXTURES_DIR: &str = "calibration";

/// What [`plan_calibration`] reads.
pub struct CalibrationInputs<'a> {
    /// The live `evals.json`, already validated.
    pub evals: &'a EvalsConfig,
    /// The codebases `conditions.json` recorded, each with the evals built from it.
    pub codebases: &'a [CodebaseUse],
    /// `<evals-dir>/calibration`: every `*.json` file directly inside is a fixture.
    pub fixtures_dir: &'a Path,
    /// Where cells, prompts, `judge-tasks.json` and `calibration.json` are written.
    pub calibration_dir: &'a Path,
    /// The run's judge model, used for an assertion that names none.
    pub judge_model: Option<&'a str>,
    /// The run's default verdict count, used for an assertion that sets no `samples`.
    pub judge_samples: Option<u32>,
    /// Keep only these evals' fixtures.
    pub only: Option<&'a [String]>,
    /// Drop these evals' fixtures.
    pub skip: Option<&'a [String]>,
    /// Discard verdicts left by an earlier plan instead of reusing the ones still valid.
    pub overwrite: bool,
    /// The plan will not be dispatched, so a verdict that is still valid stays on disk even with
    /// `overwrite`.
    pub dry_run: bool,
}

/// One fixture that will be judged.
#[derive(Debug, Clone)]
pub struct PlannedFixture {
    /// The fixture file's stem.
    pub fixture_id: String,
    /// The cell directory's name, `fixture-<hash>`.
    pub cell: String,
    /// The cell directory.
    pub cell_dir: PathBuf,
    /// The eval whose prompt the judge sees.
    pub eval_id: String,
    /// The `rubric_judge` assertion being calibrated.
    pub assertion_id: String,
    /// The level the judge should award.
    pub expected_points: u32,
    /// Verdicts requested: the assertion's `samples`, else the run default, else one.
    pub sample_count: u32,
    rubric: AssertionRubricJudge,
}

/// The levels of one rubric and which of them no selected fixture targets.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RubricCoverage {
    /// The eval that holds the rubric.
    pub eval_id: String,
    /// The `rubric_judge` assertion.
    pub assertion_id: String,
    /// Every authored level, highest first.
    pub levels: Vec<u32>,
    /// The levels no selected fixture expects, highest first.
    pub levels_without_fixture: Vec<u32>,
}

/// What [`plan_calibration`] wrote and what [`report_calibration`] needs to read it back.
#[derive(Debug)]
pub struct CalibrationPlan {
    /// Where the fixtures were read from.
    pub fixtures_dir: PathBuf,
    /// Where cells, prompts, `judge-tasks.json` and `calibration.json` are written.
    pub calibration_dir: PathBuf,
    /// `<calibration_dir>/judge-tasks.json`.
    pub tasks_path: PathBuf,
    /// Judge tasks written, over every fixture and sample.
    pub task_count: usize,
    /// Verdicts kept from an earlier plan because their prompt is unchanged.
    pub reused_verdicts: usize,
    /// The selected fixtures, in fixture-file-name order.
    pub fixtures: Vec<PlannedFixture>,
    /// Rubrics with at least one selected fixture, in `evals.json` order.
    pub rubrics: Vec<RubricCoverage>,
    /// `<eval>/<assertion>` of each rubric in the selected evals that no selected fixture names.
    pub uncalibrated_rubrics: Vec<String>,
    /// Operator-facing notes; the caller prints them.
    pub warnings: Vec<String>,
}

impl CalibrationPlan {
    /// `<calibration_dir>/calibration.json`.
    pub fn report_path(&self) -> PathBuf {
        self.calibration_dir.join("calibration.json")
    }

    /// Delete the previous report, so a run that fails midway leaves none rather than a stale
    /// one. A report that is already absent is not an error.
    pub fn remove_stale_report(&self) -> Result<(), PipelineError> {
        match fs::remove_file(self.report_path()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// One line per rubric with a level no fixture targets, then the rubrics with no fixture.
    pub fn coverage_notes(&self) -> Vec<String> {
        let mut notes: Vec<String> = self
            .rubrics
            .iter()
            .filter(|rubric| !rubric.levels_without_fixture.is_empty())
            .map(|rubric| {
                format!(
                    "{} / {}: no fixture for level(s) {}",
                    rubric.eval_id,
                    rubric.assertion_id,
                    join_points(&rubric.levels_without_fixture)
                )
            })
            .collect();
        if !self.uncalibrated_rubrics.is_empty() {
            notes.push(format!(
                "Rubrics with no fixture: {}",
                self.uncalibrated_rubrics.join(", ")
            ));
        }
        notes
    }
}

/// Write the cells, prompts and `judge-tasks.json` for every selected fixture.
///
/// Every fixture file is validated and resolved against `evals.json` first, selected or not, and
/// all problems come back as one error before anything is written. A previous `calibration.json`
/// is left alone; see [`CalibrationPlan::remove_stale_report`].
pub fn plan_calibration(inputs: &CalibrationInputs) -> Result<CalibrationPlan, PipelineError> {
    let paths = fixture_paths(inputs.fixtures_dir)?;
    if paths.is_empty() {
        return Err(PipelineError::Message(format!(
            "no calibration fixtures found in {}. Add one <id>.json file per fixture there; see eval-magic docs calibration.",
            inputs.fixtures_dir.display()
        )));
    }
    let mut problems = Vec::new();
    let loaded = load_fixtures(&paths, &mut problems);
    let resolved = resolve_fixtures(loaded, inputs.evals, &mut problems);
    if !problems.is_empty() {
        return Err(PipelineError::Message(format!(
            "{} calibration fixture problem(s) in {}:\n{}",
            problems.len(),
            inputs.fixtures_dir.display(),
            problems.join("\n")
        )));
    }
    let selected = select_fixtures(resolved, inputs.evals, inputs.only, inputs.skip)?;

    let mut tasks = Vec::new();
    let mut fixtures = Vec::with_capacity(selected.len());
    let mut reused_verdicts = 0;
    for fixture in &selected {
        let cell = format!("fixture-{}", fnv1a_hex(fixture.loaded.id.as_bytes()));
        let cell_dir = calibration_cell_dir(inputs.calibration_dir, &fixture.eval.id, &cell);
        let codebase = declared_codebase(inputs.codebases, &fixture.eval.id);
        let bundle = write_cell(fixture, codebase, &cell_dir)?;
        let sample_count = judge_sample_count(fixture.rubric.samples, inputs.judge_samples);
        for sample in 1..=sample_count {
            let (task, reused) = plan_sample(
                inputs,
                fixture,
                &cell,
                &cell_dir,
                &bundle,
                sample,
                sample_count,
            )?;
            reused_verdicts += usize::from(reused);
            tasks.push(task);
        }
        fixtures.push(PlannedFixture {
            fixture_id: fixture.loaded.id.clone(),
            cell,
            cell_dir,
            eval_id: fixture.eval.id.clone(),
            assertion_id: fixture.rubric.id.clone(),
            expected_points: fixture.loaded.body.expected_points,
            sample_count,
            rubric: fixture.rubric.clone(),
        });
    }

    let tasks_path = inputs.calibration_dir.join("judge-tasks.json");
    let task_count = tasks.len();
    write_judge_tasks_file(&tasks_path, tasks, 0, 0)?;

    Ok(CalibrationPlan {
        fixtures_dir: inputs.fixtures_dir.to_path_buf(),
        calibration_dir: inputs.calibration_dir.to_path_buf(),
        tasks_path,
        task_count,
        reused_verdicts,
        rubrics: rubric_coverage(inputs.evals, &selected),
        uncalibrated_rubrics: uncalibrated_rubrics(
            inputs.evals,
            &selected,
            inputs.only,
            inputs.skip,
        ),
        warnings: one_round_warnings(inputs.evals, &selected),
        fixtures,
    })
}

/// `<calibration_dir>/eval-<eval_id>/<cell>`.
///
/// Deliberately not [`crate::core::layout::cell_dir`], which names an iteration's `(eval,
/// condition)` cells: a calibration cell is keyed by a hash of the fixture id, and it sits one
/// level below the iteration, so `aggregate`, `promote` and teardown, which read only the
/// iteration's own `eval-*` children, never see it. This is the one place a calibration cell
/// path is built.
fn calibration_cell_dir(calibration_dir: &Path, eval_id: &str, cell: &str) -> PathBuf {
    calibration_dir.join(format!("eval-{eval_id}")).join(cell)
}

/// Apply `--only` / `--skip` to the resolved fixtures.
///
/// Repeats the rules and messages of `cli::run::eval_selection` rather than calling it: the
/// pipeline must not depend on the CLI. The ids a selection may name are the evals that have a
/// fixture, in `evals.json` order.
fn select_fixtures<'a>(
    fixtures: Vec<ResolvedFixture<'a>>,
    evals: &EvalsConfig,
    only: Option<&[String]>,
    skip: Option<&[String]>,
) -> Result<Vec<ResolvedFixture<'a>>, PipelineError> {
    if only.is_some() && skip.is_some() {
        return Err(PipelineError::Message(
            "use only one of --only / --skip, not both".to_string(),
        ));
    }
    let Some(requested) = only.or(skip) else {
        return Ok(fixtures);
    };
    if requested.is_empty() {
        return Err(PipelineError::Message(
            "--only/--skip requires at least one eval id".to_string(),
        ));
    }
    let available: Vec<&str> = evals
        .evals
        .iter()
        .map(|eval| eval.id.as_str())
        .filter(|id| fixtures.iter().any(|fixture| fixture.eval.id == *id))
        .collect();
    let unknown: Vec<&str> = requested
        .iter()
        .map(String::as_str)
        .filter(|id| !available.contains(id))
        .collect();
    if !unknown.is_empty() {
        return Err(PipelineError::Message(format!(
            "unknown eval id(s): {}. Available ids: {}",
            unknown.join(", "),
            available.join(", ")
        )));
    }
    let kept: Vec<ResolvedFixture<'a>> = fixtures
        .into_iter()
        .filter(|fixture| selects_eval(&fixture.eval.id, only, skip))
        .collect();
    if kept.is_empty() {
        return Err(PipelineError::Message(
            "--only/--skip left no calibration fixtures to judge".to_string(),
        ));
    }
    Ok(kept)
}

/// Whether `--only` / `--skip` keep `eval_id`.
fn selects_eval(eval_id: &str, only: Option<&[String]>, skip: Option<&[String]>) -> bool {
    match (only, skip) {
        (Some(only), _) => only.iter().any(|id| id == eval_id),
        (None, Some(skip)) => !skip.iter().any(|id| id == eval_id),
        (None, None) => true,
    }
}

/// The codebase `conditions.json` recorded for `eval_id`: the first entry that lists the eval, or
/// `None` when no entry does. A real run's record carries the codebase it ran in; a fixture's
/// bundle names the same one so that its `Codebase:` line is present exactly when a run's is. The
/// fixture's patch is not checked against it.
fn declared_codebase(codebases: &[CodebaseUse], eval_id: &str) -> Option<CodebaseRecord> {
    codebases
        .iter()
        .find(|used| used.evals.iter().any(|id| id == eval_id))
        .map(|used| used.codebase.clone())
}

/// The conversation of a one-round run of `prompt` that made `calls` and ended with
/// `final_message`, in the shape a recorded run has: the prompt as the user's message, one event
/// per call and the final message as the assistant's, counted from 0, all in round 1. It is built
/// for the judge, never recorded from a run. An empty final message is still an assistant event,
/// as in a real run.
fn built_conversation(
    prompt: &str,
    final_message: &str,
    calls: &[FixtureToolInvocation],
) -> ConversationRecord {
    let mut events = vec![ConversationEvent::UserMessage {
        ordinal: 0,
        round: 1,
        text: prompt.to_string(),
        origin: None,
        mode: None,
    }];
    events.extend(
        calls
            .iter()
            .zip(1..)
            .map(|(call, ordinal)| ConversationEvent::ToolInvocation {
                ordinal,
                round: 1,
                name: call.name.clone(),
                args: call.args.clone(),
                result: call.result.clone(),
            }),
    );
    events.push(ConversationEvent::AssistantMessage {
        ordinal: events.len() as u32,
        round: 1,
        text: final_message.to_string(),
    });
    ConversationRecord {
        status: ConversationStatus::Completed,
        delivered_followups: 0,
        stop_reason: None,
        stopped_before_followup: None,
        timed_out_in_round: None,
        duration_ms: None,
        responder_ms: None,
        events,
        responder_outcome: None,
        plan: None,
    }
}

/// Write one fixture's run record, diff and evidence bundle, and return the bundle.
///
/// The record reads like a recorded run's: the eval's declared files and `codebase`, the tool calls
/// numbered from 1 as a run's events are, and a built one-round conversation that is never
/// recorded from a run. The diff is always written: a fixture without a `patch_file` gets an
/// explicit empty one, since with no `diff-scope.json` the bundle says "diff evidence is
/// unavailable", which is not the same claim as "changed nothing". A patch is read, never applied,
/// and no file contents come with it. The fixture has no `timing.json`.
fn write_cell(
    fixture: &ResolvedFixture,
    codebase: Option<CodebaseRecord>,
    cell_dir: &Path,
) -> Result<EvidenceBundle, PipelineError> {
    fs::create_dir_all(cell_dir.join("judge-responses"))?;
    fs::create_dir_all(cell_dir.join("judge-prompts"))?;

    let body = &fixture.loaded.body;
    let record = RunRecord {
        eval_id: fixture.eval.id.clone(),
        condition: CALIBRATION_CONDITION.to_string(),
        skill_path: None,
        staged_skill_path: None,
        skills: None,
        prompt: fixture.eval.prompt.clone(),
        files: fixture.eval.files.clone().unwrap_or_default(),
        final_message: body.final_message.clone(),
        tool_invocations: body
            .tool_invocations
            .iter()
            .zip(1..)
            .map(|(call, ordinal)| ToolInvocation {
                name: call.name.clone(),
                args: call.args.clone(),
                ordinal,
                result: call.result.clone(),
            })
            .collect(),
        total_tokens: None,
        duration_ms: None,
        run_index: None,
        conversation: Some(built_conversation(
            &fixture.eval.prompt,
            &body.final_message,
            &body.tool_invocations,
        )),
        codebase,
        skill_source: None,
        observations: None,
    };
    let run_json = cell_dir.join("run.json");
    validate_against_schema::<Value>(
        SchemaName::RunRecord,
        &serde_json::to_value(&record)?,
        &run_json.to_string_lossy(),
    )?;
    write_json(&run_json, &record)?;
    let judge_record_path = write_judge_run_record(&record, cell_dir)?;

    let (scope, patch) = diff_scope_from_patch(fixture.loaded.patch.as_deref().unwrap_or(""));
    fs::write(cell_dir.join(&scope.diffs[0].patch.path), patch)?;
    let scope_path = cell_dir.join(DIFF_SCOPE_FILE);
    validate_against_schema::<Value>(
        SchemaName::DiffScope,
        &serde_json::to_value(&scope)?,
        &scope_path.to_string_lossy(),
    )?;
    write_json(&scope_path, &scope)?;

    let bundle_path = cell_dir.join(JUDGE_EVIDENCE_FILE);
    let bundle = build_evidence_bundle(&record, &judge_record_path, &bundle_path)?;
    fs::write(&bundle_path, &bundle.content)?;
    Ok(bundle)
}

/// Write one sample's prompt and build its judge task. The flag says whether a verdict from an
/// earlier plan was kept.
fn plan_sample(
    inputs: &CalibrationInputs,
    fixture: &ResolvedFixture,
    cell: &str,
    cell_dir: &Path,
    bundle: &EvidenceBundle,
    sample: u32,
    sample_count: u32,
) -> Result<(JudgeTask, bool), PipelineError> {
    let rubric = fixture.rubric;
    let sampled_index = (sample_count > 1).then_some(sample);
    let stem = judge_response_stem(&rubric.id, sampled_index);
    let response_path = cell_dir
        .join("judge-responses")
        .join(format!("{stem}.json"));
    let capture_dir = cell_dir.join("judge-responses").join(&stem);
    let prompt_path = cell_dir.join("judge-prompts").join(format!("{stem}.txt"));

    let dispatch_prompt = build_rubric_judge_prompt(rubric, &bundle.content).map_err(|error| {
        PipelineError::Message(format!("fixture '{}': {error}", fixture.loaded.id))
    })?;
    let reused = settle_verdict(
        inputs.overwrite,
        inputs.dry_run,
        &response_path,
        &capture_dir,
        &prompt_path,
        &dispatch_prompt,
    )?;
    fs::write(&prompt_path, &dispatch_prompt)?;

    let task = JudgeTask {
        eval_id: fixture.eval.id.clone(),
        condition: cell.to_string(),
        run_index: None,
        assertion_id: rubric.id.clone(),
        skill_name: None,
        sample_index: sampled_index,
        sample_count: (sample_count > 1).then_some(sample_count),
        rubric: rubric.rendered_rubric(),
        model: rubric
            .model
            .clone()
            .or_else(|| inputs.judge_model.map(str::to_string)),
        is_meta: false,
        run_record_path: artifact_path(&cell_dir.join("run.json")),
        subject_attempt_id: None,
        response_path: artifact_path(&response_path),
        dispatch_prompt_path: artifact_path(&prompt_path),
        evidence_bundle: bundle.reference.clone(),
        dispatch_prompt_bytes: dispatch_prompt.len(),
        dispatch_prompt_byte_limit: JUDGE_PROMPT_BYTE_LIMIT,
        dispatch_prompt,
    };
    Ok((task, reused))
}

/// Keep an earlier verdict only while it still answers this prompt: the verdict file is non-empty
/// and the prompt on disk is byte-equal to `prompt`. Such a verdict is reused when `overwrite` is
/// off. With `overwrite` it is removed, unless `dry_run` says nothing will be dispatched: then it
/// stays, so a plan cannot throw away a paid verdict, and it is not reported as reused because a
/// real `--overwrite` run would judge it again. Any other verdict and its capture directory are
/// removed, a dry run included, since the new prompt is written beside it and a stale verdict
/// there would be reused later. Removing the capture keeps usage to the attempt that produced the
/// report. Returns whether the verdict was reused.
fn settle_verdict(
    overwrite: bool,
    dry_run: bool,
    response_path: &Path,
    capture_dir: &Path,
    prompt_path: &Path,
    prompt: &str,
) -> Result<bool, PipelineError> {
    let has_verdict =
        fs::metadata(response_path).is_ok_and(|meta| meta.is_file() && meta.len() > 0);
    let prompt_unchanged = fs::read(prompt_path).is_ok_and(|old| old == prompt.as_bytes());
    if has_verdict && prompt_unchanged {
        if !overwrite {
            return Ok(true);
        }
        if dry_run {
            return Ok(false);
        }
    }
    for removal in [
        fs::remove_file(response_path),
        fs::remove_dir_all(capture_dir),
    ] {
        match removal {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(false)
}

/// Every `rubric_judge` assertion, with its eval, in `evals.json` order.
fn rubric_assertions(evals: &EvalsConfig) -> impl Iterator<Item = (&Eval, &AssertionRubricJudge)> {
    evals.evals.iter().flat_map(|eval| {
        eval.assertions
            .iter()
            .flatten()
            .filter_map(move |assertion| match assertion {
                Assertion::RubricJudge(rubric) => Some((eval, rubric)),
                _ => None,
            })
    })
}

fn levels_highest_first(rubric: &AssertionRubricJudge) -> Vec<u32> {
    let mut levels: Vec<u32> = rubric.levels.iter().map(|level| level.points).collect();
    levels.sort_unstable_by(|a, b| b.cmp(a));
    levels
}

fn join_points(points: &[u32]) -> String {
    points
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Coverage of each rubric that has a selected fixture.
fn rubric_coverage(evals: &EvalsConfig, selected: &[ResolvedFixture]) -> Vec<RubricCoverage> {
    rubric_assertions(evals)
        .filter_map(|(eval, rubric)| {
            let expected: Vec<u32> = selected
                .iter()
                .filter(|fixture| fixture.eval.id == eval.id && fixture.rubric.id == rubric.id)
                .map(|fixture| fixture.loaded.body.expected_points)
                .collect();
            if expected.is_empty() {
                return None;
            }
            let levels = levels_highest_first(rubric);
            let levels_without_fixture = levels
                .iter()
                .copied()
                .filter(|points| !expected.contains(points))
                .collect();
            Some(RubricCoverage {
                eval_id: eval.id.clone(),
                assertion_id: rubric.id.clone(),
                levels,
                levels_without_fixture,
            })
        })
        .collect()
}

/// `<eval>/<assertion>` of each rubric in a selected eval that no selected fixture names.
fn uncalibrated_rubrics(
    evals: &EvalsConfig,
    selected: &[ResolvedFixture],
    only: Option<&[String]>,
    skip: Option<&[String]>,
) -> Vec<String> {
    rubric_assertions(evals)
        .filter(|(eval, _)| selects_eval(&eval.id, only, skip))
        .filter(|(eval, rubric)| {
            !selected
                .iter()
                .any(|fixture| fixture.eval.id == eval.id && fixture.rubric.id == rubric.id)
        })
        .map(|(eval, rubric)| format!("{}/{}", eval.id, rubric.id))
        .collect()
}

/// One warning per eval with a selected fixture that declares turns, a responder, plan mode or an
/// interaction: a fixture is judged as a one-round run, so none of them is replayed.
fn one_round_warnings(evals: &EvalsConfig, selected: &[ResolvedFixture]) -> Vec<String> {
    evals
        .evals
        .iter()
        .filter(|eval| selected.iter().any(|fixture| fixture.eval.id == eval.id))
        .filter(|eval| {
            eval.turns.is_some()
                || eval.responder.is_some()
                || !eval.plan_mode.is_off()
                || eval.interaction.is_some()
        })
        .map(|eval| {
            format!(
                "eval '{}' is multi-turn, plan-mode or interactive: its fixtures are judged as one-round runs, without its turns, responder, plan or interaction",
                eval.id
            )
        })
        .collect()
}

#[cfg(test)]
mod tests;
