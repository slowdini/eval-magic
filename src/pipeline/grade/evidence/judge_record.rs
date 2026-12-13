//! The copy of a run record that a judge is pointed at.
//!
//! `run.json` states the cell's condition and, on a treatment arm, the skill paths, so a judge
//! that opened it would learn its arm. The runner writes this allowlisted view beside it instead,
//! and the evidence bundle names only the view.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::core::fs::write_json;
use crate::core::{CodebaseRecord, ConversationRecord, RunRecord, ToolInvocation};
use crate::pipeline::error::PipelineError;
use crate::validation::{SchemaName, validate_against_schema};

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
        }
    }
}

/// Write the judge-facing copy of `record` into `cell_dir`, validated against its schema, and
/// return its path.
pub(crate) fn write_judge_run_record(
    record: &RunRecord,
    cell_dir: &Path,
) -> Result<PathBuf, PipelineError> {
    let path = cell_dir.join(JUDGE_RUN_RECORD_FILE);
    let view = JudgeRunRecord::from(record);
    validate_against_schema::<Value>(
        SchemaName::JudgeRunRecord,
        &serde_json::to_value(&view)?,
        &path.to_string_lossy(),
    )?;
    write_json(&path, &view)?;
    Ok(path)
}
