//! Stage 5 — `aggregate`.
//!
//! Compares exactly two conditions: collects
//! grading endpoints (binary pass rate or sampled vote proportion and pass^k),
//! `total_tokens`/`duration_ms` (from `timing.json`), per-assertion pass or vote
//! counts, each eval's own pass rate per condition (`cases`), raw per-run diff
//! scope, per-role usage totals (`usage`) read from `timing.json` and the judge and
//! responder captures (see [`crate::pipeline::usage`]), and the skill-invocation
//! determination per condition; computes
//! mean/stddev and the `a - b` delta; for rubric-scored campaigns, adds the
//! per-run rubric score, its unverifiable counts, and a stratified rank test
//! (see [`rubric`] and [`rank_test`]); accumulates validity
//! warnings (mixed per-metric timing sources, sub-100% invocation rate, stray-write
//! violations + live-source reads, guard denials, permission-denied tool calls,
//! plugin shadows); and writes `benchmark.json`.

mod assertions;
mod cases;
mod non_invocation;
mod rank_test;
mod rubric;
mod unverifiable;

pub use rank_test::log10_minimum_attainable_p;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use self::assertions::AssertionRollup;
use self::cases::CaseRollup;
use self::non_invocation::{NonInvocationRollup, NonInvocationSummary};
use self::rubric::{RubricRollup, RubricTest, RubricUnverifiable};
use self::unverifiable::UnverifiableRollup;
use crate::adapters::adapter_for;
use crate::adapters::skill_shadow::PluginShadowArtifact;
use crate::core::capture_attempt::CaptureTask;
use crate::core::fs::write_json;
use crate::core::layout;
use crate::core::{
    CodebaseUse, ConditionsRecord, ConversationEvent, ConversationRecord, GradedAssertionResult,
    Grader, GradingResult, Mode, ResponderEnding, ResponderStopCause,
    SKILL_INVOCATION_OBSERVED_META_ID, SessionMode, SkillSource, SkillUseVia, TimingRecord,
    TimingSource,
};
use crate::pipeline::DiffScopeMetrics;
use crate::pipeline::error::PipelineError;
use crate::pipeline::git_isolation;
use crate::pipeline::guard_denials::GuardDenialsReport;
use crate::pipeline::io::now_iso8601;
use crate::pipeline::permission_denials;
use crate::pipeline::record_runs::partial::has_partial_planning_capture;
use crate::pipeline::slots::run_slots;
use crate::pipeline::usage::{ConditionUsage, RunUsage, collect_run_usage};
use crate::validation::{SchemaName, validate_against_schema};

/// Mean of a series (0 for an empty series).
fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

/// Population standard deviation about `m` (0 for fewer than two samples).
fn stddev(values: &[f64], m: f64) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let variance = values.iter().map(|x| (x - m).powi(2)).sum::<f64>() / values.len() as f64;
    variance.sqrt()
}

/// Round `n` to `dp` decimal places.
fn round(n: f64, dp: i32) -> f64 {
    let p = 10f64.powi(dp);
    (n * p).round() / p
}

/// Mean/stddev/n for a series, each rounded to `dp` places.
fn stats(values: &[f64], dp: i32) -> Stats {
    let m = mean(values);
    Stats {
        mean: round(m, dp),
        stddev: round(stddev(values, m), dp),
        n: values.len(),
    }
}

/// Summary statistics for one metric.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Stats {
    pub mean: f64,
    pub stddev: f64,
    /// Available sample count. `0` means unavailable, not a measured zero.
    pub n: usize,
}

/// Per-condition rollup. Skill-invocation fields appear only when the condition
/// had the skill loaded.
#[derive(Debug, Clone, Serialize)]
struct ConditionSummary {
    pass_rate: Stats,
    #[serde(skip_serializing_if = "Option::is_none")]
    vote_proportion: Option<Stats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pass_power_k: Option<Stats>,
    /// Per-run normalized rubric score; present when the campaign graded
    /// rubric assertions.
    #[serde(skip_serializing_if = "Option::is_none")]
    rubric_score: Option<Stats>,
    /// Rubric verdicts kept out of `rubric_score`; present beside it.
    #[serde(skip_serializing_if = "Option::is_none")]
    rubric_unverifiable: Option<RubricUnverifiable>,
    duration_ms: Stats,
    total_tokens: Stats,
    #[serde(skip_serializing_if = "Option::is_none")]
    skill_invocation_n: Option<usize>,
    /// Present (possibly `null`) only when the skill was loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    skill_invocation_rate: Option<Option<f64>>,
    /// Runs counted in `skill_invocation_rate` only because a staged
    /// `SKILL.md` read was found. Present exactly when `skill_invocation_n` is.
    #[serde(skip_serializing_if = "Option::is_none")]
    skill_read_only_n: Option<usize>,
    /// Per-treatment-member invocation rollup. Present only for multi-skill
    /// artifacts; the suite-level fields above retain their established shape.
    #[serde(skip_serializing_if = "Option::is_none")]
    skill_invocations: Option<BTreeMap<String, SkillInvocationSummary>>,
    /// Non-invocation on `skill_should_trigger: false` evals, apart from the rate above.
    /// Present only when the skill was loaded and such a run was graded.
    #[serde(skip_serializing_if = "Option::is_none")]
    skill_non_invocation: Option<NonInvocationSummary>,
    /// Tokens and cost the condition's dispatches reported, by role. Totals over every run, not
    /// means; absent when nothing was dispatched or recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<ConditionUsage>,
}

#[derive(Debug, Clone, Serialize)]
struct SkillInvocationSummary {
    n: usize,
    rate: f64,
}

/// The `a - b` differences between the two compared conditions.
#[derive(Debug, Clone, Serialize)]
struct Delta {
    direction: String,
    pass_rate: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    vote_proportion: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pass_power_k: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rubric_score: Option<f64>,
    duration_ms: f64,
    total_tokens: f64,
}

/// The full `benchmark.json`.
#[derive(Debug, Clone, Serialize)]
pub struct Benchmark {
    pub generated: String,
    pub mode: Mode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline: Option<String>,
    pub conditions_compared: Vec<String>,
    pub missing_gradings: usize,
    pub validity_warnings: Vec<String>,
    /// Operational warnings about *running* the stage (which slot was missing a
    /// grading), as opposed to [`validity_warnings`](Self::validity_warnings),
    /// which record threats to the comparison's validity and are part of the
    /// artifact. In-memory only; the CLI prints these and they never reach
    /// `benchmark.json`. Mirrors `StrayWritesReport::invocations_inspected`.
    #[serde(skip)]
    pub warnings: Vec<String>,
    pub run_summary: Value,
    pub assertions: Value,
    /// Per-eval pass-rate statistics by condition; omitted when no run has a pass/fail
    /// endpoint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cases: Option<Value>,
    /// Codebases the compared conditions ran against, echoed from
    /// `conditions.json` so a published benchmark names the trees it measured
    /// without a reader having to hold two artifacts side by side. Empty only
    /// when reading a historical iteration that predates codebase provenance.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub codebases: Vec<CodebaseUse>,
    /// The skill under test, echoed from `conditions.json` for the same reason
    /// the codebases are: a published benchmark should name what it measured on
    /// both sides without a reader holding two artifacts side by side.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_source: Option<SkillSource>,
    /// Write-guard preparation state echoed from `conditions.json`. Absence
    /// means the iteration predates guard provenance. Enforcement requires separate evidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guard_armed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff_scope: Option<Value>,
    delta: Delta,
    /// Stratified rank test of the rubric endpoint. Appended last, and
    /// omitted when no eval has rubric scores in both conditions, so
    /// benchmarks without rubrics keep their exact shape.
    #[serde(skip_serializing_if = "Option::is_none")]
    rubric_test: Option<RubricTest>,
}

#[derive(Debug, Serialize)]
struct DiffScopeRun {
    eval_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_index: Option<u32>,
    #[serde(flatten)]
    metrics: DiffScopeMetrics,
}

/// Per-condition accumulators.
#[derive(Default)]
struct Bucket {
    /// Runs with a grading, whatever endpoints it carries.
    graded_runs: usize,
    pass_rates: Vec<f64>,
    vote_proportions: Vec<f64>,
    pass_power_k: Vec<f64>,
    durations: Vec<f64>,
    tokens: Vec<f64>,
    skill_invoked: Vec<bool>,
    /// Runs whose invocation check passed only through a staged `SKILL.md` read.
    skill_read_only: usize,
    skill_invoked_by_skill: HashMap<String, Vec<bool>>,
    had_skill_loaded: bool,
    /// Usage of every run slot, graded or not.
    usage: RunUsage,
}

/// `stray-writes.json` runs, read leniently (only finding counts matter).
#[derive(Debug, Deserialize)]
struct StrayReport {
    #[serde(default)]
    runs: Vec<StrayRun>,
}

#[derive(Debug, Deserialize)]
struct StrayRun {
    eval_id: String,
    condition: String,
    #[serde(default)]
    violations: Vec<Value>,
    #[serde(default)]
    live_source_reads: Vec<Value>,
}

/// Compute and write `benchmark.json` for the iteration. Requires exactly two
/// conditions and at least one `eval-*` directory.
pub fn aggregate(
    iteration_dir: &Path,
    conditions: &ConditionsRecord,
) -> Result<Benchmark, PipelineError> {
    let condition_names: Vec<String> = conditions
        .conditions
        .iter()
        .map(|c| c.name.clone())
        .collect();
    if condition_names.len() != 2 {
        return Err(PipelineError::Message(format!(
            "expected exactly 2 conditions, got {}",
            condition_names.len()
        )));
    }

    let mut eval_dirs: Vec<String> = fs::read_dir(iteration_dir)?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("eval-").then_some(name)
        })
        .collect();
    eval_dirs.sort();
    if eval_dirs.is_empty() {
        return Err(PipelineError::Message(
            "no eval directories found".to_string(),
        ));
    }

    let mut by_condition: HashMap<String, Bucket> = HashMap::new();
    for c in &conditions.conditions {
        by_condition.insert(
            c.name.clone(),
            Bucket {
                had_skill_loaded: c
                    .skills
                    .as_ref()
                    .map_or_else(|| c.skill_path.is_some(), |skills| !skills.is_empty()),
                ..Bucket::default()
            },
        );
    }

    let adapter = conditions.harness.map(adapter_for);
    let mut missing_gradings = 0usize;
    let mut warnings: Vec<String> = Vec::new();
    let mut validity_warnings = Vec::new();
    let capture_expectations = fs::read(iteration_dir.join("dispatch.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|dispatch| dispatch["capture_capabilities"].is_object());
    let mut token_sources: HashSet<String> = HashSet::new();
    let mut duration_sources: HashSet<String> = HashSet::new();
    let mut assertion_counts = AssertionRollup::default();
    let mut cases = CaseRollup::default();
    let mut has_sampled_gradings = false;
    let mut rubric = RubricRollup::default();
    let mut unverifiable = UnverifiableRollup::default();
    let mut non_invocation = NonInvocationRollup::default();
    let mut diff_scope_by_condition: HashMap<String, Vec<DiffScopeRun>> = condition_names
        .iter()
        .map(|condition| (condition.clone(), Vec::new()))
        .collect();
    let mut missing_diff_scopes = Vec::new();
    // Per condition, the causes that ended a run before its task was finished.
    // Tallied per condition on purpose: one arm being truncated more than the
    // other is the threat to the comparison, not the raw total.
    let mut responder_stops: HashMap<String, Vec<&'static str>> = HashMap::new();
    // Per condition, plan-mode runs whose session never left the planning
    // phase — whatever stopped it — since those never attempted the task.
    let mut plans_never_implemented: HashMap<String, usize> = HashMap::new();

    for eval_dir in &eval_dirs {
        let eval_id = eval_dir.strip_prefix("eval-").unwrap_or(eval_dir);
        for cond in &condition_names {
            let cond_dir = layout::cell_dir(iteration_dir, eval_id, cond);
            for slot in run_slots(&cond_dir) {
                let identity = CaptureTask::new(eval_id, cond, slot.run_index);
                if capture_expectations {
                    validity_warnings.extend(super::record_runs::capabilities::slot_warnings(
                        &slot.dir, &identity,
                    ));
                }
                let grading_path = slot.dir.join("grading.json");
                let grading: Option<GradingResult> = grading_path
                    .exists()
                    .then(|| -> Result<_, PipelineError> {
                        Ok(serde_json::from_str(&fs::read_to_string(&grading_path)?)?)
                    })
                    .transpose()?;
                let partial_only = grading.as_ref().is_some_and(|grading| {
                    grading.assertion_results.iter().any(|result| {
                        matches!(result, GradedAssertionResult::Binary(result) if result.grader == Some(Grader::PlanningCheck))
                    })
                }) && has_partial_planning_capture(&slot.dir, &slot.dir.join("run.json"), &identity)?;
                if !partial_only {
                    let diff_scope_path = slot.dir.join("diff-scope.json");
                    if diff_scope_path.exists() {
                        let metrics = validate_against_schema(
                            SchemaName::DiffScope,
                            &serde_json::from_str(&fs::read_to_string(&diff_scope_path)?)?,
                            &diff_scope_path.to_string_lossy(),
                        )?;
                        diff_scope_by_condition
                            .get_mut(cond)
                            .expect("condition diff-scope bucket")
                            .push(DiffScopeRun {
                                eval_id: eval_id.to_string(),
                                run_index: slot.run_index,
                                metrics,
                            });
                    } else {
                        let run = slot
                            .run_index
                            .map(|index| format!("/run-{index}"))
                            .unwrap_or_default();
                        missing_diff_scopes.push(format!("{eval_dir}/{cond}{run}"));
                    }

                    if let Some(cause) = responder_stop_cause(&slot.dir) {
                        responder_stops.entry(cond.clone()).or_default().push(cause);
                    }
                    if plan_never_implemented(&slot.dir) {
                        *plans_never_implemented.entry(cond.clone()).or_default() += 1;
                    }
                    // Before the missing-grading `continue`: judges and responders cost money
                    // whether or not the run was graded.
                    by_condition
                        .get_mut(cond)
                        .expect("condition bucket")
                        .usage
                        .merge(&collect_run_usage(&slot.dir, adapter));
                }

                let Some(mut grading) = grading else {
                    let run = slot
                        .run_index
                        .map(|k| format!("/run-{k}"))
                        .unwrap_or_default();
                    warnings.push(format!("missing grading for {eval_dir}/{cond}{run}"));
                    missing_gradings += 1;
                    continue;
                };
                // A `skill_should_trigger: false` run is measured on its own. Its meta results
                // are taken out here so the invocation rollups below never see them.
                let negative_run = grading
                    .meta_results
                    .as_deref()
                    .is_some_and(|results| non_invocation.record(cond, results));
                if negative_run {
                    grading.meta_results = None;
                    grading.meta_summary = None;
                }
                assertion_counts.record(eval_id, cond, &grading.assertion_results)?;
                unverifiable.record(cond, &grading.assertion_results);
                let bucket = by_condition.get_mut(cond).expect("condition bucket");
                bucket.graded_runs += 1;
                if let Some(score) = &grading.score_summary {
                    rubric.record(eval_id, cond, score);
                }
                // A run with no scored pass/fail assertion, whether its assertions
                // are all rubrics or all weight 0, has no pass/fail endpoint;
                // recording its empty pass rate as 0 would invent one.
                let no_endpoint =
                    grading.summary.total() == 0 && !grading.assertion_results.is_empty();
                if !no_endpoint {
                    bucket.pass_rates.push(grading.summary.pass_rate());
                    cases.record(eval_id, cond, grading.summary.pass_rate());
                    let vote_proportion = grading
                        .summary
                        .vote_proportion()
                        .unwrap_or_else(|| grading.summary.pass_rate());
                    let pass_power_k = grading
                        .summary
                        .pass_power_k()
                        .unwrap_or_else(|| grading.summary.pass_rate());
                    has_sampled_gradings |= grading.summary.vote_proportion().is_some();
                    bucket.vote_proportions.push(vote_proportion);
                    bucket.pass_power_k.push(pass_power_k);
                }
                // An observe-only run (skill_should_trigger: null) records use without
                // grading it: it stays out of the invocation rate and its warning, but its
                // verified per-skill results still count below.
                let observed_run = grading.meta_results.as_deref().is_some_and(|results| {
                    results
                        .iter()
                        .any(|result| result.id == SKILL_INVOCATION_OBSERVED_META_ID)
                });
                if !observed_run
                    && let Some(meta) = &grading.meta_summary
                    && let Some(invoked) = meta.skill_invoked
                {
                    bucket.skill_invoked.push(invoked);
                }
                if let Some(results) = &grading.meta_results {
                    let passed_via = |via| {
                        results
                            .iter()
                            .any(|result| result.passed && result.via == Some(via))
                    };
                    if !observed_run
                        && passed_via(SkillUseVia::StagedRead)
                        && !passed_via(SkillUseVia::Signature)
                    {
                        bucket.skill_read_only += 1;
                    }
                    for result in results {
                        if let Some(skill_name) = &result.skill_name
                            && (!observed_run || result.unverifiable.is_none())
                        {
                            bucket
                                .skill_invoked_by_skill
                                .entry(skill_name.clone())
                                .or_default()
                                .push(result.passed);
                        }
                    }
                }

                let timing_path = slot.dir.join("timing.json");
                if !partial_only && timing_path.exists() {
                    let timing: TimingRecord =
                        serde_json::from_str(&fs::read_to_string(&timing_path)?)?;
                    let has_tokens = matches!(timing.total_tokens, Some(Some(_)));
                    let has_duration = matches!(timing.duration_ms, Some(Some(_)));
                    if let Some(Some(tokens)) = timing.total_tokens {
                        bucket.tokens.push(tokens as f64);
                    }
                    if let Some(Some(duration)) = timing.duration_ms {
                        bucket.durations.push(duration as f64);
                    }
                    if has_tokens {
                        token_sources.insert(timing_source_label(timing.effective_token_source()));
                    }
                    if has_duration {
                        duration_sources
                            .insert(timing_source_label(timing.effective_duration_source()));
                    }
                }
            }
        }
    }

    // Build the per-condition summaries, preserving condition order.
    let mut run_summary = serde_json::Map::new();
    let mut summaries: HashMap<String, ConditionSummary> = HashMap::new();
    for cond in &condition_names {
        let bucket = &by_condition[cond];
        let (skill_invocation_n, skill_invocation_rate) = if bucket.had_skill_loaded {
            let n = bucket.skill_invoked.len();
            let rate = if n == 0 {
                None
            } else {
                let passed = bucket.skill_invoked.iter().filter(|&&b| b).count();
                Some(round(passed as f64 / n as f64, 3))
            };
            (Some(n), Some(rate))
        } else {
            (None, None)
        };
        let summary = ConditionSummary {
            pass_rate: stats(&bucket.pass_rates, 3),
            vote_proportion: has_sampled_gradings.then(|| stats(&bucket.vote_proportions, 3)),
            pass_power_k: has_sampled_gradings.then(|| stats(&bucket.pass_power_k, 6)),
            rubric_score: rubric.has_gradings().then(|| stats(rubric.scores(cond), 3)),
            rubric_unverifiable: rubric.has_gradings().then(|| rubric.unverifiable(cond)),
            duration_ms: stats(&bucket.durations, 0),
            total_tokens: stats(&bucket.tokens, 0),
            skill_invocation_n,
            skill_invocation_rate,
            skill_read_only_n: bucket.had_skill_loaded.then_some(bucket.skill_read_only),
            skill_invocations: (!bucket.skill_invoked_by_skill.is_empty()).then(|| {
                bucket
                    .skill_invoked_by_skill
                    .iter()
                    .map(|(name, results)| {
                        let passed = results.iter().filter(|&&invoked| invoked).count();
                        (
                            name.clone(),
                            SkillInvocationSummary {
                                n: results.len(),
                                rate: round(passed as f64 / results.len() as f64, 3),
                            },
                        )
                    })
                    .collect()
            }),
            skill_non_invocation: non_invocation
                .summary(cond)
                .filter(|_| bucket.had_skill_loaded),
            usage: (!bucket.usage.is_empty()).then(|| bucket.usage.clone().rounded()),
        };
        run_summary.insert(cond.clone(), serde_json::to_value(&summary)?);
        summaries.insert(cond.clone(), summary);
        warnings.extend(bucket.usage.unreported_warnings(cond));
    }

    let a = &condition_names[0];
    let b = &condition_names[1];
    let sa = &summaries[a];
    let sb = &summaries[b];
    let delta = Delta {
        direction: format!("{a} - {b}"),
        pass_rate: round(sa.pass_rate.mean - sb.pass_rate.mean, 3),
        vote_proportion: has_sampled_gradings.then(|| {
            round(
                sa.vote_proportion.expect("sampled vote stats").mean
                    - sb.vote_proportion.expect("sampled vote stats").mean,
                3,
            )
        }),
        pass_power_k: has_sampled_gradings.then(|| {
            round(
                sa.pass_power_k.expect("sampled pass^k stats").mean
                    - sb.pass_power_k.expect("sampled pass^k stats").mean,
                6,
            )
        }),
        rubric_score: rubric.has_gradings().then(|| {
            round(
                sa.rubric_score.expect("rubric stats").mean
                    - sb.rubric_score.expect("rubric stats").mean,
                3,
            )
        }),
        duration_ms: round(sa.duration_ms.mean - sb.duration_ms.mean, 0),
        total_tokens: round(sa.total_tokens.mean - sb.total_tokens.mean, 0),
    };

    warn_for_mixed_metric_sources("total_tokens", &token_sources, &mut validity_warnings);
    warn_for_mixed_metric_sources("duration_ms", &duration_sources, &mut validity_warnings);
    let (n_a, n_b) = (by_condition[a].graded_runs, by_condition[b].graded_runs);
    if n_a != n_b {
        validity_warnings.push(format!(
            "conditions have uneven run counts ({a}: {n_a}, {b}: {n_b}) — the delta compares \
             differently-sized samples, weakening the comparison."
        ));
    }
    for cond in &condition_names {
        let summary = &summaries[cond];
        let graded_n = by_condition[cond].graded_runs;
        if summary.total_tokens.n < graded_n || summary.duration_ms.n < graded_n {
            validity_warnings.push(format!(
                "condition '{cond}' has incomplete timing samples (total_tokens: {}/{graded_n}; \
                 duration_ms: {}/{graded_n}) — metric stats and deltas use only available \
                 samples; n: 0 is unavailable, not a measured zero.",
                summary.total_tokens.n, summary.duration_ms.n
            ));
        }
        if let Some(Some(rate)) = summaries[cond].skill_invocation_rate
            && rate < 1.0
        {
            let n = summaries[cond].skill_invocation_n.unwrap_or(0);
            let read_clause = match summaries[cond].skill_read_only_n {
                Some(read_only) if read_only > 0 => format!(
                    "; {read_only} counted from a staged SKILL.md read, not a host-reported \
                     invocation"
                ),
                _ => String::new(),
            };
            validity_warnings.push(format!(
                "condition '{cond}' had skill loaded but invocation rate {:.0}% ({n} runs \
                 checked{read_clause}) — substantive results may not reflect skill effectiveness.",
                rate * 100.0
            ));
        }
        validity_warnings.extend(
            summary
                .skill_non_invocation
                .as_ref()
                .and_then(|negative| negative.validity_warning(cond)),
        );
    }

    validity_warnings.extend(
        condition_names
            .iter()
            .filter_map(|cond| rubric.validity_warning(cond)),
    );
    validity_warnings.extend(
        condition_names
            .iter()
            .filter_map(|cond| unverifiable.validity_warning(cond)),
    );

    for cond in &condition_names {
        let Some(causes) = responder_stops.get(cond).filter(|c| !c.is_empty()) else {
            continue;
        };
        let mut named: Vec<&str> = causes.to_vec();
        named.sort_unstable();
        named.dedup();
        validity_warnings.push(format!(
            "condition '{cond}' had {} run(s) end before the task was finished because the \
             responder produced no usable reply ({}) — those runs measure an interrupted task, \
             so their gradings are not comparable with a completed run's.",
            causes.len(),
            named.join(", ")
        ));
    }

    for cond in &condition_names {
        let Some(count) = plans_never_implemented
            .get(cond)
            .filter(|count| **count > 0)
        else {
            continue;
        };
        validity_warnings.push(format!(
            "condition '{cond}' had {count} plan-mode run(s) that never reached implementation — \
             the session ended while still planning, so their gradings are not comparable with \
             a completed run's."
        ));
    }

    git_isolation::collect_warnings(iteration_dir, &mut validity_warnings);
    collect_stray_warnings(iteration_dir, &mut validity_warnings);
    collect_guard_denial_warnings(iteration_dir, &mut validity_warnings);
    permission_denials::collect_warnings(iteration_dir, &mut validity_warnings);
    collect_shadow_warnings(iteration_dir, conditions, &mut validity_warnings);

    let has_diff_scopes = diff_scope_by_condition
        .values()
        .any(|runs| !runs.is_empty());
    if has_diff_scopes && !missing_diff_scopes.is_empty() {
        validity_warnings.push(format!(
            "{} run(s) are missing diff-scope metrics ({}) — compare scope only across the listed runs.",
            missing_diff_scopes.len(),
            missing_diff_scopes.join(", ")
        ));
    }
    let diff_scope = has_diff_scopes.then(|| {
        let mut by_condition = serde_json::Map::new();
        for condition in &condition_names {
            by_condition.insert(
                condition.clone(),
                serde_json::to_value(
                    diff_scope_by_condition
                        .remove(condition)
                        .expect("condition diff-scope bucket"),
                )
                .expect("diff-scope runs serialize"),
            );
        }
        Value::Object(by_condition)
    });
    let assertions = assertion_counts.into_value(&eval_dirs, &condition_names);
    let cases = cases.into_value(&eval_dirs, &condition_names);
    let rubric_test = rubric.rank_test(a, b);

    let benchmark = Benchmark {
        generated: now_iso8601(),
        mode: conditions.mode,
        baseline: conditions.baseline.clone(),
        codebases: conditions.codebases.clone(),
        skill_source: conditions.skill_source.clone(),
        guard_armed: conditions.guard_armed,
        conditions_compared: vec![a.clone(), b.clone()],
        missing_gradings,
        validity_warnings,
        warnings,
        run_summary: Value::Object(run_summary),
        assertions,
        cases,
        diff_scope,
        delta,
        rubric_test,
    };

    let out_path = iteration_dir.join("benchmark.json");
    validate_against_schema::<Value>(
        SchemaName::Benchmark,
        &serde_json::to_value(&benchmark)?,
        &out_path.to_string_lossy(),
    )?;
    write_json(&out_path, &benchmark)?;
    Ok(benchmark)
}

/// Add exactly one warning per task affected by the write guard. Boundary
/// blocks are included: whether legitimate or erroneous, each denial changed
/// the agent's available actions and therefore the observed eval behavior.
fn collect_guard_denial_warnings(iteration_dir: &Path, warnings: &mut Vec<String>) {
    let Ok(raw) = fs::read_to_string(iteration_dir.join("guard-denials.json")) else {
        return;
    };
    let Ok(report) = serde_json::from_str::<GuardDenialsReport>(&raw) else {
        return;
    };
    for task in report.tasks {
        let run = task
            .run_index
            .map(|index| format!("/run-{index}"))
            .unwrap_or_default();
        let denial_word = if task.denial_count == 1 {
            "denial"
        } else {
            "denials"
        };
        warnings.push(format!(
            "{}/{}{run} encountered {} guard {denial_word} — agent behavior changed; review \
             guard-denials.json before trusting this data point, even when the blocked boundary \
             was intentional.",
            task.eval_id, task.condition, task.denial_count
        ));
    }
}

fn warn_for_mixed_metric_sources(
    metric: &str,
    sources: &HashSet<String>,
    warnings: &mut Vec<String>,
) {
    if sources.len() <= 1 {
        return;
    }
    let mut sorted: Vec<&String> = sources.iter().collect();
    sorted.sort();
    let joined = sorted
        .iter()
        .map(|source| source.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    warnings.push(format!(
        "runs mix {metric} sources ({joined}) — those sources may use different accounting \
         boundaries, so this metric's delta may compare unlike measurements. Re-record one \
         side or read the delta as a rough signal only."
    ));
}

/// The serialized provenance label for one timing metric.
fn timing_source_label(source: TimingSource) -> String {
    match source {
        TimingSource::CompletionEvent => "completion-event",
        TimingSource::Runner => "runner",
        TimingSource::Transcript => "transcript",
    }
    .to_string()
}

/// Whether a plan-mode run ended before its plan was approved: its opening
/// round ran in plan mode and no approval was recorded, whatever stopped it —
/// a missing plan, an exhausted responder bound, a refusal, or a timeout.
/// Read leniently, like [`responder_stop_cause`].
fn plan_never_implemented(run_dir: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(run_dir.join("conversation.json")) else {
        return false;
    };
    let Ok(record) = serde_json::from_str::<ConversationRecord>(&raw) else {
        return false;
    };
    let started_planning = matches!(
        record.events.first(),
        Some(ConversationEvent::UserMessage {
            mode: Some(SessionMode::Plan),
            ..
        })
    );
    started_planning && record.plan.is_none()
}

/// Why one run's responder ended it early, if it did. A conversation the
/// responder carried to completion, a scripted one, and a timeout all return
/// `None`: only an unfinished task threatens the comparison. Read leniently —
/// an unreadable artifact is the ingest stage's problem, not this one's.
fn responder_stop_cause(run_dir: &Path) -> Option<&'static str> {
    let raw = fs::read_to_string(run_dir.join("conversation.json")).ok()?;
    let record: ConversationRecord = serde_json::from_str(&raw).ok()?;
    let outcome = record.responder_outcome?;
    match outcome.ending {
        ResponderEnding::Done => None,
        ResponderEnding::CannotAnswer => Some(
            outcome
                .cause
                .map_or("unrecorded", ResponderStopCause::wire_name),
        ),
    }
}

/// Add a warning per stray-write violation / live-source read. A malformed
/// report is ignored rather than failing aggregation — the warnings are
/// advisory, not a gate.
fn collect_stray_warnings(iteration_dir: &Path, warnings: &mut Vec<String>) {
    let Ok(raw) = fs::read_to_string(iteration_dir.join("stray-writes.json")) else {
        return;
    };
    let Ok(report) = serde_json::from_str::<StrayReport>(&raw) else {
        return;
    };
    for r in &report.runs {
        if !r.violations.is_empty() {
            warnings.push(format!(
                "{}/{} wrote {} file(s) outside its task environment — data point may be tainted (see stray-writes.json).",
                r.eval_id,
                r.condition,
                r.violations.len()
            ));
        }
        if !r.live_source_reads.is_empty() {
            warnings.push(format!(
                "{}/{} read the live skill source {} time(s) instead of its staged copy — the arm may be contaminated (staged-slug resolution race; see stray-writes.json).",
                r.eval_id,
                r.condition,
                r.live_source_reads.len()
            ));
        }
    }
}

/// Add plugin-shadow validity warnings. A malformed report is ignored.
fn collect_shadow_warnings(
    iteration_dir: &Path,
    _conditions: &ConditionsRecord,
    warnings: &mut Vec<String>,
) {
    let Ok(raw) = fs::read_to_string(iteration_dir.join("plugin-shadow.json")) else {
        return;
    };
    let Ok(artifact) = serde_json::from_str::<PluginShadowArtifact>(&raw) else {
        return;
    };
    if let Some(warning) = artifact
        .codex_plugin_inventory
        .and_then(|status| status.warning())
    {
        warnings.push(warning);
    }
    // Evidence outranks the assertion. A declared isolation that transcripts
    // contradict means the suppressed findings were real, so the contradiction
    // is reported rather than trusted.
    let contradicted = artifact
        .verification
        .as_ref()
        .is_some_and(|verification| verification.assertion_contradicted);
    if artifact.isolates_live_sources && !contradicted {
        warnings.extend(artifact.validity_warnings_for_class(
            crate::adapters::skill_shadow::ShadowFindingClass::CodebaseSourced,
        ));
        return;
    }
    if contradicted {
        warnings.push(
            "comparison invalid: the resolved harness descriptor declares `[shadow] \
             isolates_live_sources = true`, but dispatch transcripts show a reported source was \
             actually loaded — the isolation assertion is false and the suppressed findings are \
             real. Remove the assertion or fix the isolation, then re-run. See `eval-magic docs \
             isolation`."
                .to_string(),
        );
    }
    warnings.extend(artifact.validity_warnings());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mean_of_empty_is_zero() {
        assert_eq!(mean(&[]), 0.0);
    }

    #[test]
    fn mean_and_stddev() {
        let v = [1.0, 2.0, 3.0];
        assert_eq!(mean(&v), 2.0);
        // population stddev of [1,2,3] about 2 = sqrt(2/3)
        assert!((stddev(&v, 2.0) - (2.0f64 / 3.0).sqrt()).abs() < 1e-12);
    }

    #[test]
    fn stddev_zero_for_fewer_than_two() {
        assert_eq!(stddev(&[5.0], 5.0), 0.0);
        assert_eq!(stddev(&[], 0.0), 0.0);
    }

    #[test]
    fn round_to_places() {
        assert_eq!(round(1.23456, 3), 1.235);
        assert_eq!(round(1999.6, 0), 2000.0);
    }

    #[test]
    fn stats_reports_n_and_rounds() {
        let s = stats(&[1.0, 1.0, 1.0], 3);
        assert_eq!(s.mean, 1.0);
        assert_eq!(s.stddev, 0.0);
        assert_eq!(s.n, 3);
    }

    #[test]
    fn timing_source_labels_match_the_portable_values() {
        assert_eq!(
            timing_source_label(TimingSource::CompletionEvent),
            "completion-event"
        );
        assert_eq!(timing_source_label(TimingSource::Runner), "runner");
        assert_eq!(timing_source_label(TimingSource::Transcript), "transcript");
    }
}
