//! Selection and persistence of observations without a completed run.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::adapters::HarnessAdapter;
use crate::adapters::capture_capabilities::CaptureCapabilities;
use crate::core::capture_attempt::{CaptureAttempt, CaptureTask, PARTIAL_OBSERVATIONS_FILE};
use crate::core::fs::{checked_path, write_json_atomic};
use crate::core::{
    ConversationEvent, ObservationReaderInfo, ObservationSource, Observations, RunRecord,
};
use crate::pipeline::error::PipelineError;
use crate::validation::{SchemaName, validate_against_schema};

use super::conversation::evidence_for_partial;
use super::prompt_read::{prompt_read_failed, prompt_sentinel};
use super::{CapturedDenial, DispatchTask, HarnessDescriptor, RecordRunsResult, capabilities, fs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartialReason {
    MissingCompletion,
    NoFinalResponse,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartialObservations {
    #[serde(flatten)]
    pub task: CaptureTask,
    pub attempt_id: String,
    pub reason: PartialReason,
    pub observations: Observations,
    pub events: Vec<ConversationEvent>,
}

#[derive(Debug)]
pub enum SelectedObservations<'a> {
    Full(&'a RunRecord),
    Partial(Box<PartialObservations>),
    Unavailable,
    Stale,
}

/// Select one attributable record, giving a matching full run precedence.
pub fn select_observations<'a>(
    cell: &Path,
    run: Option<&'a RunRecord>,
) -> Result<SelectedObservations<'a>, PipelineError> {
    let Some(attempt) = CaptureAttempt::read(cell)? else {
        return Ok(match run {
            Some(run) if run_attempt(run).is_none() => SelectedObservations::Full(run),
            Some(_) => SelectedObservations::Stale,
            None => SelectedObservations::Unavailable,
        });
    };
    if let Some(run) = run
        && attempt.matches_run(run)
    {
        return Ok(SelectedObservations::Full(run));
    }
    if let Some(partial) = read_partial(cell, &attempt)? {
        return Ok(SelectedObservations::Partial(Box::new(partial)));
    }
    if run.is_some() || cell.join(PARTIAL_OBSERVATIONS_FILE).exists() {
        Ok(SelectedObservations::Stale)
    } else {
        Ok(SelectedObservations::Unavailable)
    }
}

pub(crate) fn has_partial_planning_capture(
    cell: &Path,
    run_path: &Path,
    task: &CaptureTask,
) -> Result<bool, PipelineError> {
    if !cell.join(PARTIAL_OBSERVATIONS_FILE).is_file() {
        return Ok(false);
    }
    let run = run_path.exists().then(|| read_run(run_path)).transpose()?;
    Ok(matches!(select_observations(cell, run.as_ref())?,
        SelectedObservations::Partial(record) if record.task == *task))
}

pub(crate) fn run_attempt(run: &RunRecord) -> Option<&str> {
    run.observations.as_ref()?.attempt_id.as_deref()
}

fn read_partial(
    cell: &Path,
    attempt: &CaptureAttempt,
) -> Result<Option<PartialObservations>, PipelineError> {
    let path = cell.join(PARTIAL_OBSERVATIONS_FILE);
    if attempt.rounds.is_empty() || !checked_path(cell, &path, false)? {
        return Ok(None);
    }
    let data: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    if data["attempt_id"].as_str() != Some(attempt.attempt_id.as_str()) {
        return Ok(None);
    }
    let record: PartialObservations = validate_against_schema(
        SchemaName::PartialObservations,
        &data,
        &path.to_string_lossy(),
    )?;
    if record.task != attempt.task
        || record.observations.attempt_id.as_deref() != Some(attempt.attempt_id.as_str())
        || record.observations.reader.events_filename != attempt.events_filename
        || record.observations.final_message_round.is_some()
        || !record.valid_links(attempt)
    {
        return Ok(None);
    }
    Ok(Some(record))
}

impl PartialObservations {
    fn valid_links(&self, attempt: &CaptureAttempt) -> bool {
        let entered = |number: u32| {
            number
                .checked_sub(1)
                .and_then(|index| attempt.rounds.get(index as usize))
                .is_some()
        };
        let location = |event: &ConversationEvent| match event {
            ConversationEvent::UserMessage { ordinal, round, .. }
            | ConversationEvent::AssistantMessage { ordinal, round, .. }
            | ConversationEvent::ToolInvocation { ordinal, round, .. } => (*ordinal, *round),
        };
        self.events.iter().enumerate().all(|(index, event)| {
            let (ordinal, round) = location(event);
            ordinal as usize == index && entered(round)
        }) && self
            .observations
            .rounds
            .iter()
            .all(|round| entered(round.round))
            && self
                .observations
                .events
                .iter()
                .any(|event| event.source == ObservationSource::Transcript)
            && self.observations.events.iter().all(|event| {
                entered(event.round)
                    && event.conversation_ordinal.is_none_or(|ordinal| {
                        self.events
                            .get(ordinal as usize)
                            .is_some_and(|legacy| location(legacy).1 == event.round)
                    })
            })
    }
}

pub(crate) fn read_run(path: &Path) -> Result<RunRecord, PipelineError> {
    Ok(validate_against_schema(
        SchemaName::RunRecord,
        &serde_json::from_slice(&fs::read(path)?)?,
        &path.to_string_lossy(),
    )?)
}

pub(crate) fn current_run(cell: &Path, run: &RunRecord) -> Result<bool, PipelineError> {
    Ok(CaptureAttempt::read(cell)?.map_or_else(
        || run_attempt(run).is_none(),
        |attempt| attempt.matches_run(run),
    ))
}

pub(crate) fn current_run_file(cell: &Path, path: &Path) -> Result<bool, PipelineError> {
    if let Some(attempt) = CaptureAttempt::read(cell)? {
        return Ok(attempt.matches_run(&read_run(path)?));
    }
    // Historical checks have always accepted a legacy run record by presence.
    let value = serde_json::from_slice::<serde_json::Value>(&fs::read(path)?).ok();
    Ok(value.is_none_or(|record| !record["observations"]["attempt_id"].is_string()))
}

pub(crate) fn stale_run_warning(eval_id: &str, condition: &str) -> String {
    format!(
        "{eval_id}/{condition}: retained run.json belongs to another dispatch attempt. Its planning evidence was withheld. Re-ingest with --overwrite after a completed dispatch."
    )
}

pub(super) fn retained_run(
    path: &Path,
    attempt: Option<&CaptureAttempt>,
    result: &mut RecordRunsResult,
) -> Result<bool, PipelineError> {
    let Some(attempt) = attempt.filter(|_| path.exists()) else {
        return Ok(false);
    };
    if attempt.matches_run(&read_run(path)?) {
        return Ok(false);
    }
    result.warnings.push(stale_run_warning(
        &attempt.task.eval_id,
        &attempt.task.condition,
    ));
    Ok(true)
}

pub(super) struct PartialCapture<'a> {
    pub cell: &'a Path,
    pub attempt: Option<&'a CaptureAttempt>,
    pub reader: Option<&'a ObservationReaderInfo>,
    pub overwrite: bool,
    pub expected: Option<&'a CaptureCapabilities>,
    pub frozen: Option<&'a HarnessDescriptor>,
}

impl PartialCapture<'_> {
    pub(super) fn discard_current(&self) -> Result<(), PipelineError> {
        if let Some(attempt) = self.attempt {
            remove_current_partial(self.cell, attempt)?;
        }
        Ok(())
    }

    pub(super) fn record(
        &self,
        adapter: &dyn HarnessAdapter,
        task: &DispatchTask,
        reason: PartialReason,
        tally: &mut RecordRunsResult,
    ) -> Result<Vec<CapturedDenial>, PipelineError> {
        let (Some(attempt), Some(reader)) = (self.attempt, self.reader) else {
            return Ok(Vec::new());
        };
        if attempt.rounds.is_empty() || attempt.events_filename != reader.events_filename {
            return Ok(Vec::new());
        }
        let run_path = Path::new(&task.run_record_path);
        let full_retained = run_path.exists() && attempt.matches_run(&read_run(run_path)?);
        let path = self.cell.join(PARTIAL_OBSERVATIONS_FILE);
        let mut evidence = evidence_for_partial(adapter, task, attempt, self.frozen);
        if evidence.summary.as_ref().is_some_and(|summary| {
            prompt_read_failed(
                summary,
                &task.dispatch_prompt_path,
                &prompt_sentinel(&task.dispatch_prompt_path),
            )
        }) {
            remove_current_partial(self.cell, attempt)?;
            return Ok(Vec::new());
        }
        if CaptureAttempt::read(self.cell)?
            .is_none_or(|current| current.attempt_id != attempt.attempt_id)
        {
            return Ok(Vec::new());
        }
        let denials = std::mem::take(&mut evidence.observations.denials);
        if full_retained {
            return Ok(denials);
        }
        if !self.overwrite && read_partial(self.cell, attempt).ok().flatten().is_some() {
            tally.partial_observations += 1;
            return Ok(denials);
        }
        let abort_warnings = capabilities::annotate(
            self.expected,
            &mut evidence.observations,
            &adapter.observation_support(),
            &attempt.task,
        );
        let mut observed = evidence.observations.with_reader(reader.clone());
        observed.attempt_id = Some(attempt.attempt_id.clone());
        observed.final_message_round = None;
        let partial = PartialObservations {
            task: attempt.task.clone(),
            attempt_id: attempt.attempt_id.clone(),
            reason,
            observations: observed,
            events: evidence.events,
        };
        if !partial.valid_links(attempt) {
            if self.overwrite {
                remove_current_partial(self.cell, attempt)?;
            }
            if CaptureAttempt::read(self.cell)?
                .is_some_and(|current| current.attempt_id == attempt.attempt_id)
            {
                tally.warnings.extend(abort_warnings);
                return Ok(denials);
            }
            return Ok(Vec::new());
        }
        validate_against_schema::<PartialObservations>(
            SchemaName::PartialObservations,
            &serde_json::to_value(&partial)?,
            &path.to_string_lossy(),
        )?;
        if CaptureAttempt::read(self.cell)?
            .is_some_and(|current| current.attempt_id == attempt.attempt_id)
        {
            write_json_atomic(&path, &partial)?;
            tally
                .warnings
                .extend(capabilities::warnings(&partial.task, &partial.observations));
            tally.partial_observations += 1;
            return Ok(denials);
        }
        Ok(Vec::new())
    }
}

fn remove_current_partial(cell: &Path, attempt: &CaptureAttempt) -> Result<(), PipelineError> {
    let path = cell.join(PARTIAL_OBSERVATIONS_FILE);
    if CaptureAttempt::read(cell)?.is_some_and(|current| current.attempt_id == attempt.attempt_id)
        && read_partial(cell, attempt).ok().flatten().is_some()
    {
        fs::remove_file(path)?;
    }
    Ok(())
}
