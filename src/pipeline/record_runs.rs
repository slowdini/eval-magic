//! Stage 1 — `record-runs`.
//!
//! Assembles a schema-valid `run.json` (and
//! backfills `timing.json`) for every task in the iteration's `dispatch.json`,
//! from sources already on disk: carry-over fields from the dispatch task,
//! runner-owned completion metadata from `conversation.json`, and assistant
//! messages, tools, final text, and tokens from transcripts under
//! `outputs/turn-N/<harness>-events.jsonl` according to the harness descriptor.
//! Duration comes first from the runner's monotonic measurement in
//! `conversation.json`; historical or externally produced completions fall
//! back to transcript-native duration when available.
//!
//! Existing records always win: a previously assembled `run.json` is skipped
//! without `overwrite`, and `timing.json` is backfill-only. Token and duration
//! provenance are recorded independently because transcript-normalized tokens
//! and runner-measured duration normally come from different sources.
//!
//! Harnesses whose captures identify refused tool calls also get the
//! iteration-level `permission-denials.json` written here (see
//! [`crate::pipeline::permission_denials`]); harnesses that cannot detect a
//! refusal get no file at all, so its absence never reads as "nothing refused".
//! Harnesses that report a session surface also get `session-surface.json`,
//! which lists the MCP servers each dispatch showed; [`RecordRunsResult`] counts
//! the dispatches that had one an agent could call and warns about them.
//!
//! Two sub-concerns live beside this module: [`conversation`] assembles a
//! task's ordered rounds, and [`prompt_read`] decides whether a
//! dispatch ever received its instructions.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::adapters::capture_capabilities::CaptureCapabilities;
use crate::adapters::claude_code::permission_host;
use crate::adapters::{TranscriptSummary, adapter_for, descriptor::HarnessDescriptor};
use crate::core::capture_attempt::{CaptureAttempt, CaptureTask};
use crate::core::fs::{write_json, write_json_atomic};
use crate::core::{
    CodebaseRecord, ConditionSkill, ConversationRecord, Harness, InteractionPolicy, RunRecord,
    SkillSource, TimingRecord, TimingSource,
};
use crate::pipeline::error::PipelineError;
use crate::pipeline::permission_denials::{self, CapturedDenial, TaskPermissionDenials};
use crate::pipeline::session_surface::{self, RoundSurface, TaskSessionSurface};
use crate::pipeline::shadow_verification;
use crate::validation::{SchemaName, validate_against_schema};
use prompt_read::{prompt_read_failed, prompt_sentinel};

pub(crate) mod capabilities;
mod conversation;
mod denial_actions;
mod observations;
pub(crate) mod partial;
mod project_effects;
mod prompt_read;

use partial::{PartialCapture, retained_run};
pub use partial::{PartialObservations, PartialReason, SelectedObservations, select_observations};

/// The `dispatch.json` envelope record-runs reads.
#[derive(Debug, Deserialize)]
struct DispatchFile {
    tasks: Option<Vec<DispatchTask>>,
    capture_capabilities: Option<CaptureCapabilities>,
    harness_descriptor: Option<serde_json::Value>,
}

/// The subset of a dispatch task record-runs consumes. `dispatch.json` carries
/// more fields (e.g. `staged_skill_slug`); serde ignores the extras.
#[derive(Debug, Deserialize)]
struct DispatchTask {
    eval_id: String,
    condition: String,
    #[serde(default)]
    run_index: Option<u32>,
    skill_path: Option<String>,
    #[serde(default)]
    staged_skill_path: Option<String>,
    #[serde(default)]
    skills: Option<Vec<ConditionSkill>>,
    user_prompt: String,
    #[serde(alias = "fixtures")]
    files: Vec<String>,
    outputs_dir: String,
    eval_root: Option<String>,
    run_record_path: String,
    timing_path: String,
    #[serde(default)]
    dispatch_prompt_path: String,
    #[serde(default)]
    conversation_path: Option<String>,
    /// Group this task belongs to; absent for a single-group run. Carried so the
    /// session-surface report can be joined back to the comparison cells a
    /// shadow finding names.
    #[serde(default)]
    group: Option<String>,
    /// The codebase the environment was built from, copied through to the run
    /// record so grading can name the tree a result came from.
    #[serde(default)]
    codebase: Option<CodebaseRecord>,
    skill_source: Option<SkillSource>,
    #[serde(default)]
    codex_git_dir: Option<crate::adapters::codex::checkout::Checkout>,
    /// The eval's `interaction` setting.
    #[serde(default)]
    interaction: Option<InteractionPolicy>,
}

impl DispatchTask {
    fn private_app_server(&self) -> bool {
        self.codex_git_dir
            .as_ref()
            .is_some_and(|checkout| checkout.app_server().is_some())
    }
}

/// Both conditions share the frozen transport. Keep legacy exec iterations
/// readable without requiring receipts that their driver never produced.
pub(crate) fn private_app_server(iteration: &Path) -> Result<bool, PipelineError> {
    let plan: DispatchFile = serde_json::from_slice(&fs::read(iteration.join("dispatch.json"))?)?;
    Ok(plan
        .tasks
        .iter()
        .flatten()
        .any(DispatchTask::private_app_server))
}

/// Subject output roots from the prepared dispatch, keyed by the exact run record path.
pub(crate) fn draft_output_roots(iteration_dir: &Path) -> BTreeMap<PathBuf, (PathBuf, PathBuf)> {
    let read = || -> Option<DispatchFile> {
        serde_json::from_slice(&fs::read(iteration_dir.join("dispatch.json")).ok()?).ok()
    };
    read()
        .and_then(|dispatch| dispatch.tasks)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|task| {
            Some((
                PathBuf::from(task.run_record_path),
                (
                    PathBuf::from(task.eval_root?),
                    PathBuf::from(task.outputs_dir),
                ),
            ))
        })
        .collect()
}

/// Tally of what record-runs did across the dispatch's tasks.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RecordRunsResult {
    pub recorded: usize,
    pub skipped_existing: usize,
    pub skipped_no_final_response: usize,
    pub missing_transcript: usize,
    pub skipped_prompt_unread: usize,
    pub skipped_incomplete_conversation: usize,
    pub partial_observations: usize,
    pub warnings: Vec<String>,
    /// Tool calls the harness refused, excluding the write guard's own blocks
    /// (`guard-denials.json` reports those). Always 0 for a harness whose
    /// transcript cannot identify a refusal.
    pub permission_denials: usize,
    /// How many tasks those denials are spread across.
    pub permission_denial_tasks: usize,
    /// Dispatches that reported which skills and plugins they could see, for
    /// every round. Always 0 for a harness whose transcript carries no such
    /// roster, in which case no `session-surface.json` is written at all.
    pub dispatches_with_surface: usize,
    /// Dispatches whose transcripts left the surface unknown for at least one
    /// round. Shadow findings covering those cells stay unverified.
    pub dispatches_without_surface: usize,
    /// Dispatches with at least one MCP server an agent could call. Always 0
    /// for a harness that cannot report a session surface.
    pub dispatches_with_mcp_servers: usize,
    /// Distinct, sorted names of those servers across all dispatches. Always
    /// empty for a harness that cannot report a session surface.
    pub mcp_server_names: Vec<String>,
}

/// How many server names [`RecordRunsResult::mcp_server_warning`] lists before
/// summarizing the rest.
const MCP_WARNING_NAME_LIMIT: usize = 5;

impl RecordRunsResult {
    /// A loud, actionable warning when a task lacks one or more raw round
    /// transcripts. A task with no recoverable final response is skipped;
    /// partial multi-round evidence can still be recorded without complete
    /// timing or tool evidence.
    pub fn transcript_warning(&self, harness: Harness) -> Option<String> {
        if self.missing_transcript == 0 {
            return None;
        }
        let n = self.missing_transcript;
        let plural = if n == 1 { "" } else { "s" };
        let file = adapter_for(harness)
            .cli_events_filename()
            .unwrap_or_else(|| "the events file".to_string());
        let cause =
            format!("expected `{file}` transcript file(s) were not found under task outputs");
        Some(format!(
            "⚠ {n} task{plural} missing transcript evidence — {cause}; a task with no final \
             response was skipped, while partial multi-round evidence is recorded without \
             complete timing or tool evidence. Re-dispatch the affected task{plural}."
        ))
    }

    /// A loud, actionable warning when one or more dispatches were excluded
    /// because their transcript shows a failed read of the dispatch prompt — the
    /// agent never received its instructions, so the result is a no-op, not data.
    /// `None` when none were flagged.
    pub fn prompt_unread_warning(&self) -> Option<String> {
        if self.skipped_prompt_unread == 0 {
            return None;
        }
        let n = self.skipped_prompt_unread;
        let plural = if n == 1 { "" } else { "es" };
        Some(format!(
            "⚠ {n} dispatch{plural} skipped — the transcript shows a failed read of the dispatch \
             prompt (the agent never received its instructions). These are NOT recorded, so they \
             cannot be graded as data. Check the env/sandbox can reach each task's \
             `dispatch_prompt_path`, then re-dispatch."
        ))
    }

    /// A loud, actionable warning when the harness refused one or more tool
    /// calls. Nothing failed and nothing was skipped — the agent simply could
    /// not do what it tried, which commonly turns a run that should have
    /// executed something into static reasoning. `None` when none were refused.
    pub fn permission_denial_warning(&self) -> Option<String> {
        if self.permission_denials == 0 {
            return None;
        }
        let n = self.permission_denials;
        let plural = if n == 1 { "" } else { "s" };
        let tasks = self.permission_denial_tasks;
        let task_plural = if tasks == 1 { "" } else { "s" };
        Some(format!(
            "⚠ {n} tool call{plural} across {tasks} task{task_plural} were permission-denied — the \
             agent's attempt was refused, so its behavior changed and the run may have degraded to \
             static reasoning. Inspect permission-denials.json before trusting those data points; \
             `aggregate` also flags them in validity_warnings."
        ))
    }

    /// Warn when a dispatch had an MCP server an agent could call. Such servers
    /// add tools the eval agent can use and change the tool surface and token
    /// counts. The evidence is a lower bound, so the absence of a warning does not
    /// show that no server loaded. `None` when no dispatch showed a callable
    /// server.
    pub fn mcp_server_warning(&self) -> Option<String> {
        if self.dispatches_with_mcp_servers == 0 {
            return None;
        }
        let n = self.dispatches_with_mcp_servers;
        let plural = if n == 1 { "dispatch" } else { "dispatches" };
        let shown = self
            .mcp_server_names
            .iter()
            .take(MCP_WARNING_NAME_LIMIT)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let rest = self
            .mcp_server_names
            .len()
            .saturating_sub(MCP_WARNING_NAME_LIMIT);
        let names = if rest == 0 {
            shown
        } else {
            format!("{shown}, and {rest} more")
        };
        Some(format!(
            "⚠ {n} {plural} had MCP servers attached: {names}. An eval agent can call their \
             tools, and they change the tool surface and token counts. See mcp_servers in \
             session-surface.json; `eval-magic docs isolation` covers keeping claude.ai \
             connectors out."
        ))
    }

    /// Warn when a task has no completion bound to its current attempt.
    /// Attributable partial observations are reported separately from full records.
    pub fn incomplete_conversation_warning(&self) -> Option<String> {
        let n = self.skipped_incomplete_conversation;
        if n == 0 {
            return None;
        }
        let plural = if n == 1 { "" } else { "s" };
        Some(format!(
            "⚠ {n} task{plural} skipped — conversation.json is missing or belongs to an earlier attempt, so \
             eval-magic cannot distinguish a completed/stopped scenario from an interrupted \
             dispatch. Re-run `eval-magic dispatch` — it retries exactly the tasks with no \
             completion artifact. Use --overwrite if a stale completion file remains."
        ))
    }
}

/// Assemble `run.json` + `timing.json` for every task in
/// `<iteration_dir>/dispatch.json`. See the module docs for the field sources and
/// the existing-record precedence rules.
pub fn record_runs(
    iteration_dir: &Path,
    iteration: u32,
    harness: Harness,
    overwrite: bool,
) -> Result<RecordRunsResult, PipelineError> {
    let dispatch_path = iteration_dir.join("dispatch.json");
    if !dispatch_path.exists() {
        return Err(PipelineError::Message(format!(
            "{} not found — record-runs assembles records from dispatch.json and only \
             supports runner-built iterations. Re-run `eval-magic run` to prepare the campaign.",
            dispatch_path.display()
        )));
    }
    let dispatch: DispatchFile = serde_json::from_str(&fs::read_to_string(&dispatch_path)?)?;
    let tasks = dispatch.tasks.unwrap_or_default();
    let frozen = dispatch
        .harness_descriptor
        .and_then(|value| serde_json::from_value::<HarnessDescriptor>(value).ok());

    let mut result = RecordRunsResult::default();
    let adapter = adapter_for(harness);
    let detects_denials = adapter.surfaces_permission_denials();
    let reports_surface = adapter.surfaces_session_surface();
    let current_reader = observations::reader_info(iteration_dir, harness);
    let app = frozen
        .as_ref()
        .filter(|descriptor| descriptor.codex_interactive())
        .map(HarnessDescriptor::app_adapter);
    let mut denial_tasks: Vec<TaskPermissionDenials> = Vec::new();
    let mut surface_tasks: Vec<TaskSessionSurface> = Vec::new();
    let mut mcp_server_names = BTreeSet::new();
    for task in &tasks {
        let run_record_path = Path::new(&task.run_record_path);
        let cell = run_record_path.parent().ok_or_else(|| {
            PipelineError::Message(format!(
                "run record has no parent directory: {}",
                run_record_path.display()
            ))
        })?;
        let attempt = CaptureAttempt::read(cell)?;
        if let Some(attempt) = &attempt
            && attempt.task != CaptureTask::new(&task.eval_id, &task.condition, task.run_index)
        {
            return Err(PipelineError::Message(format!(
                "capture attempt at {} names another task",
                cell.display()
            )));
        }
        let expected = dispatch
            .capture_capabilities
            .as_ref()
            .and_then(|capabilities| capabilities.for_task(task.interaction.is_some()));
        let private_git = task.private_app_server();
        let app_host = (private_git || task.interaction.is_some())
            .then_some(app.as_ref())
            .flatten();
        if private_git && app_host.is_none() {
            return Err(PipelineError::Message(
                "missing frozen Codex app-server descriptor".into(),
            ));
        }
        let adapter: &dyn crate::adapters::HarnessAdapter = match app_host {
            Some(host) => host,
            None => adapter,
        };
        let support = adapter.observation_support();
        let mut observation_reader = current_reader.clone();
        if app_host.is_some()
            && let Some(reader) = observation_reader.as_mut()
        {
            reader.primary = "codex-app-server".into();
            reader.mapping_digest = None;
            reader.observation_reader = None;
            reader.events_filename = adapter.cli_events_filename().unwrap_or_default();
        }
        let partial = PartialCapture {
            cell,
            attempt: attempt.as_ref(),
            reader: observation_reader.as_ref(),
            overwrite,
            expected,
            frozen: frozen.as_ref(),
        };
        let completion = conversation::for_task(task)?;
        let bound = attempt.as_ref().is_none_or(|attempt| {
            task.conversation_path
                .as_deref()
                .is_some_and(|path| attempt.matches_completion(Path::new(path)))
        });
        let Some(completion) = completion.filter(|_| bound) else {
            result.skipped_incomplete_conversation += 1;
            retained_run(run_record_path, attempt.as_ref(), &mut result)?;
            if private_git {
                // An interrupted guard check must never be graded as partial planning evidence.
                continue;
            }
            let denials =
                partial.record(adapter, task, PartialReason::MissingCompletion, &mut result)?;
            collect_denials(task, denials, &mut denial_tasks, &mut result);
            continue;
        };
        let mut evidence = conversation::evidence_for_task(
            adapter,
            task,
            &completion,
            attempt.as_ref(),
            partial.frozen,
        );
        if private_git
            && (!evidence.transcripts_complete
                || attempt.as_ref().is_none_or(|a| {
                    a.rounds.len() != completion.delivered_followups as usize + 1
                        || a.rounds.iter().any(|round| !round.completed)
                }))
        {
            result.skipped_incomplete_conversation += 1;
            result.warnings.push(format!(
                "{}/{}: incomplete or stale Codex private Git capture. Check codex-stderr.log and re-dispatch before scoring.",
                task.eval_id, task.condition
            ));
            continue;
        }
        let summary = evidence.summary.as_ref();
        if summary.is_none() || !evidence.transcripts_complete {
            result.missing_transcript += 1;
        }

        let denials = std::mem::take(&mut evidence.observations.denials);
        if !denials.is_empty()
            && CaptureAttempt::read(cell)?
                .as_ref()
                .map(|attempt| &attempt.attempt_id)
                == attempt.as_ref().map(|attempt| &attempt.attempt_id)
        {
            collect_denials(task, denials, &mut denial_tasks, &mut result);
        }
        // Collected here for the same reason as the denials above: a task that
        // never becomes a graded data point still carries evidence about which
        // live sources its dispatches could see.
        if reports_surface {
            let surface = TaskSessionSurface {
                eval_id: task.eval_id.clone(),
                condition: task.condition.clone(),
                run_index: task.run_index,
                group: task.group.clone(),
                rounds: session_surfaces_for_task(harness, task, &completion),
            };
            // The permission host is recorded with the other servers, but it is part of how an
            // interactive eval is launched, and it offers the agent no tool.
            let mut callable = surface
                .callable_mcp_servers()
                .filter(|server| {
                    task.interaction.is_none()
                        || app_host.is_some()
                        || server.name != permission_host::SERVER
                })
                .peekable();
            if callable.peek().is_some() {
                result.dispatches_with_mcp_servers += 1;
            }
            mcp_server_names.extend(callable.map(|server| server.name.clone()));
            surface_tasks.push(surface);
        }

        if run_record_path.exists() && !overwrite {
            // A prior ingest already wrote this run.json — leave it untouched.
            result.skipped_existing += 1;
            if retained_run(run_record_path, attempt.as_ref(), &mut result)? {
                if summary
                    .and_then(|summary| summary.final_text.as_ref())
                    .is_none()
                {
                    partial.record(adapter, task, PartialReason::NoFinalResponse, &mut result)?;
                }
                continue;
            }
        } else if let Some(summary) = summary
            && prompt_read_failed(
                summary,
                &task.dispatch_prompt_path,
                &prompt_sentinel(&task.dispatch_prompt_path),
            )
        {
            // The transcript shows the agent tried to read its prompt and the
            // read returned an error, not the prompt — it never received its
            // instructions. Skip both run.json and timing so the no-op can't be
            // graded as data.
            result.skipped_prompt_unread += 1;
            retained_run(run_record_path, attempt.as_ref(), &mut result)?;
            partial.discard_current()?;
            continue;
        } else {
            let final_message = summary.and_then(|summary| summary.final_text.clone());
            let Some(final_message) = final_message else {
                // No transcript text means there is no final response to grade.
                result.skipped_no_final_response += 1;
                retained_run(run_record_path, attempt.as_ref(), &mut result)?;
                partial.record(adapter, task, PartialReason::NoFinalResponse, &mut result)?;
                continue;
            };

            let identity = CaptureTask::new(&task.eval_id, &task.condition, task.run_index);
            capabilities::annotate(expected, &mut evidence.observations, &support, &identity);
            let record = RunRecord {
                eval_id: task.eval_id.clone(),
                condition: task.condition.clone(),
                skill_path: task.skill_path.clone(),
                staged_skill_path: task.staged_skill_path.clone(),
                skills: task.skills.clone(),
                prompt: task.user_prompt.clone(),
                files: task.files.clone(),
                final_message,
                tool_invocations: summary
                    .map(|summary| summary.tool_invocations.clone())
                    .unwrap_or_default(),
                // Timing lives in timing.json; run.json never carries it.
                total_tokens: None,
                duration_ms: None,
                run_index: task.run_index,
                conversation: Some(evidence.conversation.clone()),
                codebase: task.codebase.clone(),
                skill_source: task.skill_source.clone(),
                observations: observation_reader.clone().map(|reader| {
                    let mut observed = evidence.observations.with_reader(reader);
                    observed.attempt_id =
                        attempt.as_ref().map(|attempt| attempt.attempt_id.clone());
                    observed
                }),
            };
            validate_against_schema::<RunRecord>(
                SchemaName::RunRecord,
                &serde_json::to_value(&record)?,
                &task.run_record_path,
            )?;
            let latest_attempt = CaptureAttempt::read(cell)?;
            if latest_attempt.as_ref().map(|attempt| &attempt.attempt_id)
                != attempt.as_ref().map(|attempt| &attempt.attempt_id)
            {
                continue;
            }
            write_json_atomic(run_record_path, &record)?;
            if let Some(observed) = &record.observations {
                result
                    .warnings
                    .extend(capabilities::warnings(&identity, observed));
            }
            result.recorded += 1;
        }

        // timing.json remains backfill-only. Runner duration and transcript
        // tokens have independent provenance; an existing live-capture record
        // still wins unless the operator explicitly requests an overwrite.
        let timing_path = Path::new(&task.timing_path);
        if (!timing_path.exists() || overwrite)
            && let Some(timing) =
                timing_for_task(&completion, summary, evidence.transcripts_complete)
        {
            write_json(timing_path, &timing)?;
        }
    }

    // Only written when the harness can actually detect a refusal, so a missing
    // file always means "not detected" rather than "nothing was refused".
    if detects_denials {
        permission_denials::write_report(iteration_dir, iteration, denial_tasks)?;
    }

    // Same contract: absent means "this harness cannot report a surface", which
    // leaves shadow findings unverified rather than refuted.
    if reports_surface {
        let report = session_surface::write_report(iteration_dir, iteration, surface_tasks)?;
        result.dispatches_with_surface = report.tasks_with_evidence;
        result.dispatches_without_surface = report.tasks_without_evidence;
        result.mcp_server_names = mcp_server_names.into_iter().collect();
        // Resolve the preflight's findings now that there is evidence to resolve
        // them against, so the verdict is persisted rather than recomputed.
        shadow_verification::verify_iteration(iteration_dir)?;
    }

    Ok(result)
}

fn timing_for_task(
    completion: &ConversationRecord,
    summary: Option<&TranscriptSummary>,
    transcripts_complete: bool,
) -> Option<TimingRecord> {
    let complete_summary = transcripts_complete.then_some(summary).flatten();
    let total_tokens = complete_summary.map(|summary| summary.total_tokens);
    let token_source = complete_summary.map(|_| TimingSource::Transcript);
    let (duration_ms, duration_source) = if let Some(duration_ms) = completion.duration_ms {
        (Some(Some(duration_ms)), Some(TimingSource::Runner))
    } else if let Some(summary) = complete_summary {
        (Some(summary.duration_ms), Some(TimingSource::Transcript))
    } else {
        (None, None)
    };

    (total_tokens.is_some() || duration_ms.is_some()).then_some(TimingRecord {
        total_tokens,
        duration_ms,
        token_source,
        duration_source,
        usage: complete_summary.and_then(|summary| summary.usage),
        responder_ms: completion.responder_ms,
    })
}

/// The skill/plugin surface each of a task's rounds reported. Unlike refusals,
/// these are kept per round rather than flattened: isolation has to hold for the
/// initial dispatch and every resumed turn, so a round whose transcript is
/// missing or silent stays a `None` that marks the task unproven.
fn session_surfaces_for_task(
    harness: Harness,
    task: &DispatchTask,
    conversation: &ConversationRecord,
) -> Vec<RoundSurface> {
    let adapter = adapter_for(harness);
    let Some(filename) = adapter.cli_events_filename() else {
        return Vec::new();
    };
    let outputs_dir = Path::new(&task.outputs_dir);
    let paths: Vec<PathBuf> = (1..=conversation.delivered_followups.saturating_add(1))
        .map(|round| outputs_dir.join(format!("turn-{round}")).join(&filename))
        .collect();
    paths
        .iter()
        .enumerate()
        .map(|(index, path)| RoundSurface {
            round: index as u32 + 1,
            surface: path
                .exists()
                .then(|| adapter.parse_session_surface(path).ok().flatten())
                .flatten(),
        })
        .collect()
}

fn collect_denials(
    task: &DispatchTask,
    captured: Vec<CapturedDenial>,
    denial_tasks: &mut Vec<TaskPermissionDenials>,
    result: &mut RecordRunsResult,
) {
    if captured.is_empty() {
        return;
    }
    let denials = TaskPermissionDenials::new(
        task.eval_id.clone(),
        task.condition.clone(),
        task.run_index,
        captured,
    );
    let count = denials.harness_denial_count();
    result.permission_denials += count;
    result.permission_denial_tasks += usize::from(count > 0);
    denial_tasks.push(denials);
}

#[cfg(test)]
mod tests;
