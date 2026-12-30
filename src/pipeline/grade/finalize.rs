//! Grading finalize.
//!
//! For each
//! `(eval, condition)` it grades `transcript_check` assertions directly, folds in
//! persisted `command_check` and `mutation_check` results, deterministic
//! `diff_scope` thresholds, the `llm_judge` responses written by the orchestrator (a missing response
//! fails only that verdict), and `rubric_judge` point verdicts (a missing or
//! unusable one is unverifiable, never 0), assembles the skill meta result
//! (`__skill_invoked`, or `__skill_not_invoked` for a `skill_should_trigger: false`
//! eval), and writes a schema-valid `grading.json` with binary or sampled vote
//! summaries plus, when rubrics were graded, a separate score summary.

use std::fs;

use serde::Deserialize;

use crate::adapters::{adapter_for, all_tool_vocabulary};
use crate::core::capture_attempt::{CaptureAttempt, CaptureTask};
use crate::core::fs::write_json;
use crate::core::layout;
use crate::core::{
    Assertion, AssertionResult, CheckUnverifiable, GradedAssertionResult, Grader, GradingResult,
    GradingSummary, JudgeSampleResult, JudgeVotes, MetaResult, MetaSummary,
    SKILL_INVOCATION_OBSERVED_META_ID, SKILL_INVOKED_META_ID, SKILL_NOT_INVOKED_META_ID,
    SampledAssertionResult, ScoreSummary, SkillTrigger, SkillUseVia, ToolInvocation,
    TranscriptExpectation,
};
use crate::pipeline::DiffScopeRecord;
use crate::pipeline::error::PipelineError;
use crate::pipeline::record_runs::partial::{SelectedObservations, read_run, select_observations};
use crate::pipeline::slots::run_slots;
use crate::validation::{SchemaName, validate_against_schema};

use super::GradeContext;
use super::command_check::CommandCheckResult;
use super::diff_scope::grade_diff_scope;
use super::judge_sample_count;
use super::judge_tasks::meta_response_stem;
use super::mutation_check::MutationCheckResult;
use super::non_invocation_run::{NonInvocationRun, classify_non_invocation_run};
use super::planning_check::grade_planning_check;
use super::rubric_verdict::grade_rubric_judge;
use super::transcript_check::{
    ToolNaming, absence_unverifiable, grade_transcript_check_with_context, unverifiable_absence,
};

/// What finalize graded, for the CLI summary.
#[derive(Debug, Default, Clone)]
pub struct FinalizeSummary {
    pub total_graded: usize,
    pub total_meta_graded: usize,
    pub total_unverifiable: usize,
    /// Planning assertions whose captured evidence cannot settle the outcome.
    pub planning_unverifiable: usize,
    pub planning_verified: usize,
    pub incomplete_runner_unverifiable: usize,
    /// `command_check` results that established neither a pass nor a failure; not in
    /// `total_graded`.
    pub check_unverifiable: usize,
    /// `mutation_check` results that established neither a pass nor a failure; not in
    /// `total_graded`.
    pub mutation_unverifiable: usize,
    /// `rubric_judge` assertions left with no verified verdict.
    pub rubric_unverifiable: usize,
    pub meta_failures: usize,
    /// Runs of a `skill_should_trigger: false` eval in which a treatment skill was used.
    pub unexpected_invocations: usize,
    /// Runs of a `skill_should_trigger: false` eval whose non-invocation could not be
    /// confirmed: no skill was seen in use, but the evidence cannot show absence.
    pub meta_unverifiable: usize,
    /// Per-item detail behind the counters above (which judge response was
    /// missing). Collected here rather than printed so the stage stays silent
    /// and the CLI owns every user-facing line.
    pub warnings: Vec<String>,
}

/// A judge's verdict file. All fields tolerate absence (a sloppy judge response
/// degrades to FAIL/0 rather than erroring the stage).
#[derive(Debug, Deserialize)]
struct JudgeResponse {
    #[serde(default)]
    passed: bool,
    #[serde(default)]
    evidence: Option<String>,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    grader: Option<Grader>,
    /// How a code-checked skill-invocation result found the skill in use;
    /// absent from every other verdict.
    #[serde(default)]
    via: Option<SkillUseVia>,
    /// Set by the code-checked non-invocation check when it could not establish a verdict;
    /// absent from every other verdict.
    #[serde(default)]
    unverifiable: Option<CheckUnverifiable>,
}

fn incomplete_runner_result(assertion: &Assertion) -> Option<AssertionResult> {
    let (id, grader) = match assertion {
        Assertion::CommandCheck(check) => (&check.id, Grader::CommandCheck),
        Assertion::MutationCheck(check) => (&check.id, Grader::MutationCheck),
        Assertion::DiffScope(check) => (&check.id, Grader::DiffScope),
        _ => return None,
    };
    Some(AssertionResult {
        id: id.clone(),
        passed: false,
        evidence: "Incomplete attempt supplied planning evidence only.".into(),
        confidence: Some(1.0),
        grader: Some(grader),
        weight: None,
        unverifiable: Some(CheckUnverifiable::EvidenceIncomplete),
    })
}

/// Fold runner checks and judge responses into a `grading.json` per
/// `(eval, condition)`. See the module docs for the per-assertion behavior.
pub fn finalize(ctx: &GradeContext) -> Result<FinalizeSummary, PipelineError> {
    let default_skill_name = ctx.evals.skill_names().first().cloned().unwrap_or_default();
    let conds: Vec<(String, Vec<String>, bool)> = ctx
        .conditions
        .conditions
        .iter()
        .map(|c| {
            let is_multi = c.skills.is_some();
            let skills = c.skills.as_ref().map_or_else(
                || {
                    c.skill_path
                        .as_ref()
                        .map(|_| vec![default_skill_name.clone()])
                        .unwrap_or_default()
                },
                |skills| skills.iter().map(|skill| skill.name.clone()).collect(),
            );
            (c.name.clone(), skills, is_multi)
        })
        .collect();

    let private_git = ctx.conditions.codex_git_writes
        && crate::pipeline::record_runs::private_app_server(ctx.iteration_dir)?;
    let mut summary = FinalizeSummary::default();
    // The run's own descriptor decides which role each native tool name plays;
    // the registry-wide union supplies the portable spellings of that role, so
    // one authored pattern grades the same on every harness (#308).
    let transcript_vocabulary = ctx
        .conditions
        .harness
        .map(|harness| adapter_for(harness).tool_vocabulary())
        .unwrap_or_default();
    let naming = ToolNaming::new(&transcript_vocabulary, all_tool_vocabulary());

    for ev in &ctx.evals.evals {
        let assertions = ev.assertions.as_deref().unwrap_or(&[]);
        let has_assertions = !assertions.is_empty();

        for (cond, condition_skills, multi_skill) in &conds {
            let cond_dir = layout::cell_dir(ctx.iteration_dir, &ev.id, cond);
            if !cond_dir.exists() {
                continue;
            }
            for slot in run_slots(&cond_dir) {
                let judge_responses_dir = slot.dir.join("judge-responses");
                let grading_path = slot.dir.join("grading.json");

                let run_record_path = slot.dir.join("run.json");
                let run_record = run_record_path
                    .exists()
                    .then(|| read_run(&run_record_path))
                    .transpose()?;
                let private_attempt = if private_git {
                    let Some(attempt) = CaptureAttempt::read(&slot.dir)?.filter(|attempt| {
                        run_record
                            .as_ref()
                            .is_some_and(|run| attempt.matches_run(run))
                    }) else {
                        summary.warnings.push(format!(
                            "{}/{}: skipped grading without a current private Git run",
                            ev.id, cond
                        ));
                        continue;
                    };
                    Some(attempt)
                } else {
                    None
                };
                let selected = if super::has_planning_check(assertions) {
                    select_observations(&slot.dir, run_record.as_ref())?
                } else {
                    SelectedObservations::Unavailable
                };
                let task = CaptureTask::new(&ev.id, cond, slot.run_index);
                let partial_only = matches!(&selected, SelectedObservations::Partial(partial) if partial.task == task);
                let planning_observations = match &selected {
                    SelectedObservations::Full(run) => run.observations.as_ref(),
                    SelectedObservations::Partial(partial) if partial_only => {
                        Some(&partial.observations)
                    }
                    _ => None,
                };
                let run_record = run_record.as_ref().filter(|_| !partial_only);
                let mut assertion_results: Vec<GradedAssertionResult> = Vec::new();
                if has_assertions {
                    for assertion in assertions {
                        if partial_only && let Some(result) = incomplete_runner_result(assertion) {
                            summary.incomplete_runner_unverifiable += 1;
                            assertion_results.push(result.into());
                            continue;
                        }
                        match assertion {
                            Assertion::TranscriptCheck(tc) => {
                                let invocations: &[ToolInvocation] = run_record
                                    .map(|r| r.tool_invocations.as_slice())
                                    .unwrap_or(&[]);
                                let conversation =
                                    run_record.and_then(|run| run.conversation.as_ref());
                                let absence_gap = absence_unverifiable(tc, run_record);
                                let result = match &absence_gap {
                                    Some(reason) => unverifiable_absence(&tc.id, reason),
                                    None => grade_transcript_check_with_context(
                                        tc,
                                        invocations,
                                        conversation,
                                        &naming,
                                    ),
                                };
                                // An absence check is unverifiable exactly when it carries the
                                // marker; a presence check is when its transcript is empty.
                                let unverifiable = result.unverifiable.is_some()
                                    || (tc.expect != Some(TranscriptExpectation::Absent)
                                        && match tc.check.as_str() {
                                            "assistant_message_matches" => conversation.is_none(),
                                            _ => invocations.is_empty(),
                                        });
                                assertion_results.push(result.into());
                                if unverifiable {
                                    summary.total_unverifiable += 1;
                                } else {
                                    summary.total_graded += 1;
                                }
                            }
                            Assertion::PlanningCheck(check) => {
                                let result = grade_planning_check(check, planning_observations);
                                if result.unverifiable.is_some() {
                                    summary.planning_unverifiable += 1;
                                } else {
                                    summary.planning_verified += 1;
                                    summary.total_graded += 1;
                                }
                                assertion_results.push(result.into());
                            }
                            Assertion::LlmJudge(j) => {
                                let sample_count =
                                    judge_sample_count(j.samples, ctx.conditions.judge_samples);
                                if sample_count > 1 {
                                    let mut judge_samples =
                                        Vec::with_capacity(sample_count as usize);
                                    for sample_index in 1..=sample_count {
                                        let response_path = judge_responses_dir
                                            .join(format!("{}__sample-{sample_index}.json", j.id));
                                        if partial_only || !response_path.exists() {
                                            summary.warnings.push(format!(
                                                "missing judge response: {} (sample will be FAIL)",
                                                response_path.display()
                                            ));
                                            judge_samples.push(JudgeSampleResult {
                                                sample_index,
                                                passed: false,
                                                evidence: format!(
                                                    "judge response missing at {}",
                                                    response_path.display()
                                                ),
                                                confidence: 0.0,
                                            });
                                            continue;
                                        }
                                        let response: JudgeResponse = serde_json::from_str(
                                            &fs::read_to_string(&response_path)?,
                                        )?;
                                        judge_samples.push(JudgeSampleResult {
                                            sample_index,
                                            passed: response.passed,
                                            evidence: response.evidence.unwrap_or_default(),
                                            confidence: response.confidence.unwrap_or(0.0),
                                        });
                                    }
                                    let passed =
                                        judge_samples.iter().filter(|sample| sample.passed).count()
                                            as u32;
                                    let proportion = f64::from(passed) / f64::from(sample_count);
                                    assertion_results.push(GradedAssertionResult::Sampled(
                                        SampledAssertionResult {
                                            id: j.id.clone(),
                                            grader: Grader::LlmJudge,
                                            votes: JudgeVotes {
                                                passed,
                                                failed: sample_count - passed,
                                                total: sample_count,
                                                proportion,
                                                pass_power_k: proportion
                                                    .powf(f64::from(sample_count)),
                                            },
                                            judge_samples,
                                            weight: None,
                                        },
                                    ));
                                    summary.total_graded += 1;
                                    continue;
                                }
                                let response_path =
                                    judge_responses_dir.join(format!("{}.json", j.id));
                                if partial_only || !response_path.exists() {
                                    summary.warnings.push(format!(
                                        "missing judge response: {} (assertion will be FAIL)",
                                        response_path.display()
                                    ));
                                    assertion_results.push(
                                        AssertionResult {
                                            id: j.id.clone(),
                                            passed: false,
                                            evidence: format!(
                                                "judge response missing at {}",
                                                response_path.display()
                                            ),
                                            confidence: Some(0.0),
                                            grader: Some(Grader::LlmJudge),
                                            weight: None,
                                            unverifiable: None,
                                        }
                                        .into(),
                                    );
                                    continue;
                                }
                                let response: JudgeResponse =
                                    serde_json::from_str(&fs::read_to_string(&response_path)?)?;
                                assertion_results.push(
                                    AssertionResult {
                                        id: j.id.clone(),
                                        passed: response.passed,
                                        evidence: response.evidence.unwrap_or_default(),
                                        confidence: Some(response.confidence.unwrap_or(0.0)),
                                        grader: Some(Grader::LlmJudge),
                                        weight: None,
                                        unverifiable: None,
                                    }
                                    .into(),
                                );
                                summary.total_graded += 1;
                            }
                            Assertion::RubricJudge(rubric) => {
                                let sample_count = judge_sample_count(
                                    rubric.samples,
                                    ctx.conditions.judge_samples,
                                );
                                let result = grade_rubric_judge(
                                    rubric,
                                    sample_count,
                                    &judge_responses_dir,
                                    !partial_only,
                                    &mut summary.warnings,
                                )?;
                                if result.score.points.is_some() {
                                    summary.total_graded += 1;
                                } else {
                                    summary.rubric_unverifiable += 1;
                                }
                                assertion_results.push(GradedAssertionResult::Scored(result));
                            }
                            Assertion::CommandCheck(check) => {
                                let result_path = slot
                                    .dir
                                    .join("command-checks")
                                    .join(format!("{}.json", check.id));
                                if !result_path.exists() {
                                    return Err(PipelineError::Message(format!(
                                        "missing command_check result: {}. Run ingest (or grade without --finalize) before finalize.",
                                        result_path.display()
                                    )));
                                }
                                let result: CommandCheckResult = validate_against_schema(
                                    SchemaName::CommandCheck,
                                    &serde_json::from_str(&fs::read_to_string(&result_path)?)?,
                                    &result_path.to_string_lossy(),
                                )?;
                                let unverifiable = result.unverifiable;
                                assertion_results.push(
                                    AssertionResult {
                                        id: check.id.clone(),
                                        passed: result.passed,
                                        evidence: result.evidence,
                                        confidence: Some(1.0),
                                        grader: Some(Grader::CommandCheck),
                                        weight: None,
                                        unverifiable,
                                    }
                                    .into(),
                                );
                                if unverifiable.is_some() {
                                    summary.check_unverifiable += 1;
                                } else {
                                    summary.total_graded += 1;
                                }
                            }
                            Assertion::MutationCheck(check) => {
                                let result_path = slot
                                    .dir
                                    .join("mutation-checks")
                                    .join(format!("{}.json", check.id));
                                if !result_path.exists() {
                                    return Err(PipelineError::Message(format!(
                                        "missing mutation_check result: {}. Run ingest (or grade without --finalize) before finalize.",
                                        result_path.display()
                                    )));
                                }
                                let result: MutationCheckResult = validate_against_schema(
                                    SchemaName::MutationCheck,
                                    &serde_json::from_str(&fs::read_to_string(&result_path)?)?,
                                    &result_path.to_string_lossy(),
                                )?;
                                let unverifiable = result.unverifiable;
                                assertion_results.push(
                                    AssertionResult {
                                        id: check.id.clone(),
                                        passed: result.passed,
                                        evidence: result.evidence,
                                        confidence: Some(1.0),
                                        grader: Some(Grader::MutationCheck),
                                        weight: None,
                                        unverifiable,
                                    }
                                    .into(),
                                );
                                if unverifiable.is_some() {
                                    summary.mutation_unverifiable += 1;
                                } else {
                                    summary.total_graded += 1;
                                }
                            }
                            Assertion::DiffScope(check) => {
                                let result_path = slot.dir.join("diff-scope.json");
                                if !result_path.exists() {
                                    return Err(PipelineError::Message(format!(
                                        "missing diff_scope result: {}. Run ingest before finalize; if this iteration predates diff-scope baselines, rebuild it first.",
                                        result_path.display()
                                    )));
                                }
                                let record: DiffScopeRecord = validate_against_schema(
                                    SchemaName::DiffScope,
                                    &serde_json::from_str(&fs::read_to_string(&result_path)?)?,
                                    &result_path.to_string_lossy(),
                                )?;
                                assertion_results.push(grade_diff_scope(check, &record).into());
                                summary.total_graded += 1;
                            }
                        }
                    }
                    // Every arm above pushes exactly one result per assertion, in assertion
                    // order, so the authored weights line up by position.
                    debug_assert_eq!(assertions.len(), assertion_results.len());
                    for (assertion, result) in assertions.iter().zip(assertion_results.iter_mut()) {
                        result.set_weight(assertion.weight());
                    }
                }

                // Mirror the emit gate: a positive eval is graded by `__skill_invoked`, a
                // negative one (skill_should_trigger: false) by `__skill_not_invoked`, and an
                // observe-only one (skill_should_trigger: null) is recorded by
                // `__skill_invocation_observed` and never fails.
                let trigger = ev.skill_trigger();
                let negative = trigger == SkillTrigger::NotExpected;
                let observed = trigger == SkillTrigger::Observed;
                let meta_id = if negative {
                    SKILL_NOT_INVOKED_META_ID
                } else if observed {
                    SKILL_INVOCATION_OBSERVED_META_ID
                } else {
                    SKILL_INVOKED_META_ID
                };
                let mut meta_results: Vec<MetaResult> = Vec::new();
                let mut scalar_meta_failed = false;
                if !condition_skills.is_empty() {
                    for (index, skill_name) in condition_skills.iter().enumerate() {
                        let stem = meta_response_stem(meta_id, index, *multi_skill);
                        let response_path = judge_responses_dir.join(format!("{stem}.json"));
                        if !partial_only && response_path.exists() {
                            let response: JudgeResponse =
                                serde_json::from_str(&fs::read_to_string(&response_path)?)?;
                            let passed = response.passed;
                            meta_results.push(MetaResult {
                                id: meta_id.to_string(),
                                skill_name: (*multi_skill).then(|| skill_name.clone()),
                                passed,
                                via: response.via,
                                evidence: response.evidence.unwrap_or_default(),
                                confidence: Some(response.confidence.unwrap_or(0.0)),
                                grader: Some(response.grader.unwrap_or(Grader::LlmJudge)),
                                unverifiable: response.unverifiable,
                            });
                            if response.unverifiable.is_none() {
                                summary.total_meta_graded += 1;
                            }
                            scalar_meta_failed |=
                                !negative && !observed && !*multi_skill && !passed;
                        } else {
                            // A missing response is a gap in the evidence. For a negative eval
                            // that makes the member unverifiable, never a pass; so is it
                            // for an observe-only eval.
                            let code_checked = negative || observed;
                            let (kind, source) = if negative {
                                ("skill-non-invocation", "meta")
                            } else if observed {
                                ("skill-invocation-observed", "meta")
                            } else {
                                ("skill-invocation", "meta judge")
                            };
                            let path = response_path.display();
                            summary.warnings.push(if *multi_skill {
                                format!("missing {kind} meta response for '{skill_name}': {path}")
                            } else {
                                format!("missing {kind} meta response: {path}")
                            });
                            meta_results.push(MetaResult {
                                id: meta_id.to_string(),
                                skill_name: (*multi_skill).then(|| skill_name.clone()),
                                passed: false,
                                via: None,
                                evidence: format!("{source} response missing at {path}"),
                                confidence: Some(0.0),
                                grader: Some(if code_checked {
                                    Grader::TranscriptCheck
                                } else {
                                    Grader::LlmJudge
                                }),
                                unverifiable: code_checked
                                    .then_some(CheckUnverifiable::EvidenceIncomplete),
                            });
                        }
                    }
                }
                // A negative run is counted by what happened to the skill, not by the positive
                // `meta_failures` rule (a skill that was used is the failure there).
                let non_invocation = classify_non_invocation_run(&meta_results);
                match non_invocation {
                    Some(NonInvocationRun::Used) => summary.unexpected_invocations += 1,
                    Some(NonInvocationRun::Unverifiable) => summary.meta_unverifiable += 1,
                    Some(NonInvocationRun::Passed) | None => {}
                }

                // Rubric scores are their own endpoint, and a result at weight 0 is
                // recorded without counting: the pass/fail summary covers only the
                // pass/fail results that carry weight, so neither moves a run's pass rate.
                let grading_summary = GradingSummary::from_results(&assertion_results);
                let score_summary = ScoreSummary::from_results(&assertion_results);
                let meta_len = meta_results.len() as u32;
                let meta_passed = meta_results.iter().filter(|r| r.passed).count() as u32;
                let meta_unverifiable = meta_results
                    .iter()
                    .filter(|r| r.unverifiable.is_some())
                    .count() as u32;
                let has_meta = !meta_results.is_empty();
                // Positive: some member's check passed. Negative: the observed fact, whether
                // some member was seen in use, `null` when that is undetermined.
                let skill_invoked = match non_invocation {
                    Some(run) => run.skill_invoked(),
                    // Observe-only: the fact is whether a verified member was seen in use,
                    // undetermined when every member is unverifiable.
                    None if observed => {
                        let mut verified = meta_results
                            .iter()
                            .filter(|r| r.unverifiable.is_none())
                            .peekable();
                        verified
                            .peek()
                            .is_some()
                            .then(|| verified.any(|r| r.passed))
                    }
                    None => has_meta.then(|| meta_results.iter().any(|r| r.passed)),
                };
                if !negative
                    && !observed
                    && ((*multi_skill && skill_invoked == Some(false)) || scalar_meta_failed)
                {
                    summary.meta_failures += 1;
                }

                let grading = GradingResult {
                    assertion_results,
                    meta_results: has_meta.then_some(meta_results),
                    summary: grading_summary,
                    meta_summary: has_meta.then_some(MetaSummary {
                        passed: meta_passed,
                        failed: meta_len - meta_passed,
                        total: meta_len,
                        skill_invoked,
                        unverifiable: meta_unverifiable,
                    }),
                    assertion_source: Some(ctx.assertion_source.clone()),
                    score_summary,
                };

                validate_against_schema::<serde_json::Value>(
                    SchemaName::Grading,
                    &serde_json::to_value(&grading)?,
                    &grading_path.to_string_lossy(),
                )?;
                write_json(&grading_path, &grading)?;
                if let Some(mut attempt) = private_attempt {
                    attempt.bind_grading(&grading_path)?;
                }
            }
        }
    }

    Ok(summary)
}
