//! The copy of a run record that a judge is pointed at, and the copy of the plan beside it.
//!
//! `run.json` states the cell's condition and, on a treatment arm, the skill paths, so a judge
//! that opened it would learn its arm. The runner writes this allowlisted view beside it instead,
//! and the evidence bundle names only the view.
//!
//! The view names the plan of a plan-mode run by its file name in the cell, [`JUDGE_PLAN_FILE`],
//! not by the path inside the task environment where the runner saved it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::core::fs::write_json;
use crate::core::{CodebaseRecord, ConversationRecord, RunRecord, ToolInvocation};
use crate::pipeline::error::PipelineError;
use crate::pipeline::grade::judge_files::JUDGE_PLAN_FILE;
use crate::validation::{SchemaName, validate_against_schema};

use super::{VerifiedDraft, plan_source};

mod observations;
use observations::JudgeObservations;

pub(super) fn planning_facts(observations: &crate::core::Observations) -> String {
    JudgeObservations::from(observations).planning_facts()
}

/// The judge-facing record's file name, in the same cell directory as `run.json`.
pub const JUDGE_RUN_RECORD_FILE: &str = "judge-run.json";

/// The fields of a [`RunRecord`] a judge may read. A field added to `RunRecord` stays out of the
/// judge's copy until it is added here and to `schema/judge-run-record.schema.json`.
#[derive(Serialize)]
pub(crate) struct JudgeRunRecord<'a> {
    eval_id: &'a str,
    prompt: &'a str,
    files: &'a [String],
    final_message: &'a str,
    tool_invocations: &'a [ToolInvocation],
    #[serde(skip_serializing_if = "Option::is_none")]
    run_index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    conversation: Option<&'a ConversationRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    codebase: Option<&'a CodebaseRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    observations: Option<JudgeObservations<'a>>,
}

impl<'a> From<&'a RunRecord> for JudgeRunRecord<'a> {
    fn from(record: &'a RunRecord) -> Self {
        Self {
            eval_id: &record.eval_id,
            prompt: &record.prompt,
            files: &record.files,
            final_message: &record.final_message,
            tool_invocations: &record.tool_invocations,
            run_index: record.run_index,
            conversation: record.conversation.as_ref(),
            codebase: record.codebase.as_ref(),
            observations: record.observations.as_ref().map(JudgeObservations::from),
        }
    }
}

/// A copy of `conversation` whose plan names [`JUDGE_PLAN_FILE`] as its artifact; `None` when
/// the conversation has no plan, or its plan names no artifact, so there is nothing to rename.
fn conversation_naming_the_plan_file(
    conversation: &ConversationRecord,
) -> Option<ConversationRecord> {
    conversation.plan.as_ref()?.artifact_path.as_ref()?;
    let mut copy = conversation.clone();
    copy.plan.as_mut()?.artifact_path = Some(JUDGE_PLAN_FILE.to_string());
    Some(copy)
}

/// Write the judge-facing copy of `record` into `cell_dir`, validated against its schema, and
/// return its path.
///
/// A plan's `artifact_path` is written as [`JUDGE_PLAN_FILE`].
pub(crate) fn write_judge_run_record(
    record: &RunRecord,
    cell_dir: &Path,
) -> Result<PathBuf, PipelineError> {
    write_judge_run_record_with_draft(record, cell_dir, None)
}

pub(crate) fn write_judge_run_record_with_draft(
    record: &RunRecord,
    cell_dir: &Path,
    draft: Option<&VerifiedDraft<'_>>,
) -> Result<PathBuf, PipelineError> {
    let path = cell_dir.join(JUDGE_RUN_RECORD_FILE);
    let rewritten = record
        .conversation
        .as_ref()
        .and_then(conversation_naming_the_plan_file);
    let mut view = JudgeRunRecord::from(record);
    if let Some(draft) = draft {
        view.observations = record
            .observations
            .as_ref()
            .map(|observations| JudgeObservations::new(observations, Some(draft.event)));
    }
    if let Some(conversation) = &rewritten {
        view.conversation = Some(conversation);
    }
    validate_against_schema::<Value>(
        SchemaName::JudgeRunRecord,
        &serde_json::to_value(&view)?,
        &path.to_string_lossy(),
    )?;
    write_json(&path, &view)?;
    Ok(path)
}

/// Copy the plan text of a plan-mode run into `cell_dir` as [`JUDGE_PLAN_FILE`], and report
/// whether the cell now has one.
///
/// The text is read from [`plan_source`]. A run without a plan, or a plan that cannot be read,
/// leaves the cell without the file and removes the copy an earlier `grade` wrote, so the cell
/// never carries a plan the record no longer backs. Failing to write the copy is an error.
pub(crate) fn write_judge_plan(
    record: &RunRecord,
    cell_dir: &Path,
    draft: Option<&VerifiedDraft<'_>>,
) -> Result<bool, PipelineError> {
    let copy = cell_dir.join(JUDGE_PLAN_FILE);
    let text = plan_source(record, cell_dir)
        .and_then(|source| fs::read_to_string(source).ok())
        .or_else(|| draft.map(|draft| draft.text.clone()));
    match text {
        Some(text) => {
            fs::write(&copy, text)?;
            Ok(true)
        }
        None => {
            match fs::remove_file(&copy) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            Ok(false)
        }
    }
}
