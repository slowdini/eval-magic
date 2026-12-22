//! Bounded, reusable evidence rendered once for every recorded run.

mod bounds;
mod budget;
mod judge_record;

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::core::fs::artifact_path;
use crate::core::{ConversationEvent, RunRecord};
use crate::pipeline::diff_scope::{
    ContentOmission, DiffKind, DiffRecord, DiffScopeRecord, FinalContent,
};
use crate::pipeline::error::PipelineError;

pub use judge_record::JUDGE_RUN_RECORD_FILE;
pub(crate) use judge_record::{
    write_judge_plan, write_judge_run_record, write_judge_run_record_with_draft,
};

use super::judge_files::{
    DIFF_SCOPE_FILE, JUDGE_PLAN_FILE, PATCH_FILE, judge_files, load_diff_scope,
};
use bounds::{Rendered, bounded_excerpt, bounded_fenced};
use budget::{
    FinalFile, PatchInput, ToolLog, final_files_demand, max_min_shares, patch_demand,
    render_final_files, render_patches,
};

/// Maximum size of the persisted evidence bundle embedded in judge prompts.
pub const EVIDENCE_BUNDLE_BYTE_LIMIT: usize = 98_304;
/// Maximum size of one complete judge prompt, including its rubric.
pub const JUDGE_PROMPT_BYTE_LIMIT: usize = 131_072;

const TASK_PROMPT_BYTE_LIMIT: usize = 8 * 1024;
const FINAL_MESSAGE_BYTE_LIMIT: usize = 12 * 1024;
/// The approved plan of a plan-mode run, read from the driver's `plan.md`.
const PLAN_BYTE_LIMIT: usize = 8 * 1024;
const CHANGED_FILES_BYTE_LIMIT: usize = 8 * 1024;
const PLANNING_EVIDENCE_BYTE_LIMIT: usize = 8 * 1024;
const CONVERSATION_BYTE_LIMIT: usize = 16 * 1024;
const CONVERSATION_EVENT_BYTE_LIMIT: usize = 4 * 1024;

/// The public pointer and accounting carried by every emitted judge task.
#[derive(Debug, Clone, Serialize)]
pub struct EvidenceBundleRef {
    pub path: String,
    pub bytes: usize,
    pub byte_limit: usize,
    /// A capped part (the prompt, final message, plan, changed-file list, a
    /// conversation event or the conversation) was shortened to its own limit,
    /// the captured source patch carries its own truncation marker, or a
    /// modified file's final text was left out at capture for exceeding the
    /// per-file or per-run limit. A modified file that is not text does not set it.
    pub fields_truncated: bool,
    /// A part that shares the bundle's remaining space (the patches, the final
    /// contents of modified files, the tool invocation summary) was shortened or
    /// omitted to fit.
    pub bundle_cap_reached: bool,
}

/// One persisted bundle and the metadata serialized into `judge-tasks.json`.
pub struct EvidenceBundle {
    pub content: String,
    pub reference: EvidenceBundleRef,
}

struct DiffEvidence {
    summary: Rendered,
    patches: Vec<PatchInput>,
    /// The modified files whose final text the diff records carry.
    final_files: Vec<FinalFile>,
    source_truncated: bool,
    /// A modified file's text was left out at capture for exceeding a limit.
    capture_capped: bool,
}

/// Render the bounded evidence persisted for one recorded run.
///
/// `run_record_path` is the judge-facing record's path (`judge-run.json`), not `run.json`; its
/// parent is the cell directory holding `diff-scope.json` and the patches.
///
/// The text of the bundle names every file by its bare name (the manifest, and the source in each
/// truncation marker), because the judge reads it from a directory holding copies of them. Only
/// [`EvidenceBundleRef::path`] is a path.
///
/// The bundle states no duration or token count. A judge does not need them, and a calibration
/// fixture has neither, so a line reading `unavailable` for fixtures would set them apart from runs.
pub fn build_evidence_bundle(
    run_record: &RunRecord,
    run_record_path: &Path,
    bundle_path: &Path,
) -> Result<EvidenceBundle, PipelineError> {
    build_evidence_bundle_with_draft(run_record, run_record_path, bundle_path, None)
}

pub(super) fn build_evidence_bundle_with_draft(
    run_record: &RunRecord,
    run_record_path: &Path,
    bundle_path: &Path,
    draft: Option<&VerifiedDraft<'_>>,
) -> Result<EvidenceBundle, PipelineError> {
    let run_dir = run_record_path.parent().ok_or_else(|| {
        PipelineError::Message(format!(
            "judge evidence run record has no parent directory: {}",
            run_record_path.display()
        ))
    })?;
    let captured_diff: Option<DiffScopeRecord> = load_diff_scope(run_dir)?;
    let patch_paths: Vec<PathBuf> = match &captured_diff {
        Some(record) => record
            .diffs
            .iter()
            .map(|diff| run_dir.join(&diff.patch.path))
            .collect(),
        None => vec![run_dir.join(PATCH_FILE)],
    };

    let accounting_reserve = evidence_accounting(EVIDENCE_BUNDLE_BYTE_LIMIT, false, false);
    let mut sections = vec![
        "# Judge evidence bundle".to_string(),
        String::new(),
        accounting_reserve.clone(),
        String::new(),
        "## Run identity".to_string(),
        String::new(),
        format!("- Eval: `{}`", run_record.eval_id),
        format!(
            "- Status: `{}`",
            run_record
                .conversation
                .as_ref()
                .map(|conversation| serialized_label(&conversation.status))
                .unwrap_or_else(|| "one_shot".to_string())
        ),
    ];
    if let Some(codebase) = &run_record.codebase {
        sections.push(format!(
            "- Codebase: {}{}; revision {}; branch `{}`; host-local: {}; skill sources excluded: {}",
            codebase.source.source,
            codebase
                .source
                .reference
                .as_deref()
                .map(|reference| format!("@{reference}"))
                .unwrap_or_default(),
            codebase.source.revision.as_deref().unwrap_or("unavailable"),
            codebase.source.branch,
            codebase.source.host_local,
            codebase.exclude_skill_sources,
        ));
    }

    sections.extend([
        String::new(),
        "## Artifact manifest".to_string(),
        String::new(),
    ]);
    // The files are named by their own names: a judge runs from a directory that holds copies of
    // them, so no line names where the originals live.
    for file in judge_files(
        captured_diff.as_ref(),
        run_dir.join(JUDGE_PLAN_FILE).is_file(),
    ) {
        sections.push(format!("- {}: {}", file.label, file.name));
    }
    sections.push("- The files above are in your working directory.".to_string());

    let prompt = bounded_fenced(
        "text",
        &run_record.prompt,
        TASK_PROMPT_BYTE_LIMIT,
        JUDGE_RUN_RECORD_FILE,
    );
    let final_message = bounded_fenced(
        "text",
        &run_record.final_message,
        FINAL_MESSAGE_BYTE_LIMIT,
        JUDGE_RUN_RECORD_FILE,
    );
    let diff = render_diff(captured_diff.as_ref(), &patch_paths)?;
    let plan = render_plan(run_record, run_dir).or_else(|| {
        draft.map(|draft| {
            let text = bounded_fenced("markdown", &draft.text, PLAN_BYTE_LIMIT, JUDGE_PLAN_FILE);
            Rendered {
                content: format!(
                    "Verified draft in round {}.\n\n{}",
                    draft.event.round, text.content
                ),
                truncated: text.truncated,
            }
        })
    });
    let planning = render_planning_evidence(run_record);
    let conversation = render_conversation(run_record);
    let tool_log = ToolLog::new(&run_record.tool_invocations);

    sections.extend([
        String::new(),
        "## `prompt`".to_string(),
        String::new(),
        prompt.content.clone(),
        String::new(),
        "## `final_message`".to_string(),
        String::new(),
        final_message.content.clone(),
    ]);
    if let Some(plan) = &plan {
        sections.extend([
            String::new(),
            "## Plan".to_string(),
            String::new(),
            plan.content.clone(),
        ]);
    }
    if let Some(planning) = &planning {
        sections.extend([
            String::new(),
            "## Planning observations".to_string(),
            String::new(),
            planning.content.clone(),
        ]);
    }
    sections.extend([
        String::new(),
        diff.summary.content.clone(),
        String::new(),
        "### Patch".to_string(),
        String::new(),
    ]);
    let prefix = sections.join("\n");
    // The bundle ends with the final file contents (when there are any), the
    // conversation, the tool summary and a newline. The separator before the
    // contents and the trailing newline are fixed bytes.
    let files_separator = if diff.final_files.is_empty() { 0 } else { 2 };
    let between = format!("\n\n{}\n\n", conversation.content);
    let fixed_bytes = prefix
        .len()
        .saturating_add(files_separator)
        .saturating_add(between.len())
        .saturating_add(1);
    if fixed_bytes >= EVIDENCE_BUNDLE_BYTE_LIMIT {
        return Err(PipelineError::Message(format!(
            "judge evidence metadata and capped sections require {fixed_bytes} bytes, exceeding the {EVIDENCE_BUNDLE_BYTE_LIMIT}-byte bundle limit"
        )));
    }
    // The patches, the final file contents and the tool summary are the parts
    // sized by what the rest of the bundle leaves. Each keeps everything up to
    // an equal share, and the space one does not use goes to the others.
    let shared = EVIDENCE_BUNDLE_BYTE_LIMIT - fixed_bytes;
    let shares = max_min_shares(
        shared,
        &[
            patch_demand(&diff.patches),
            final_files_demand(&diff.final_files),
            tool_log.full_len(),
        ],
    );
    let patch = render_patches(&diff.patches, shares[0]);
    let files = render_final_files(&diff.final_files, shares[1]);
    let tools = tool_log.render_within(shares[2]);
    let bundle_cap_reached =
        patch.truncated || files.as_ref().is_some_and(|files| files.truncated) || tools.truncated;
    // Every other part is shortened against its own limit.
    let fields_truncated = prompt.truncated
        || final_message.truncated
        || plan.as_ref().is_some_and(|plan| plan.truncated)
        || diff.summary.truncated
        || diff.source_truncated
        || diff.capture_capped
        || conversation.truncated
        || planning.as_ref().is_some_and(|summary| summary.truncated);
    let files_part = files
        .map(|files| format!("\n\n{}", files.content))
        .unwrap_or_default();
    let reserved_content = format!(
        "{prefix}{}{files_part}{between}{}\n",
        patch.content, tools.content
    );
    let base_bytes = reserved_content.len() - accounting_reserve.len();
    // The byte count changes its own decimal width. Iterate until the rendered
    // header and the complete file length agree (at this cap, at most twice).
    let mut actual_bytes =
        base_bytes + evidence_accounting(0, fields_truncated, bundle_cap_reached).len();
    loop {
        let next = base_bytes
            + evidence_accounting(actual_bytes, fields_truncated, bundle_cap_reached).len();
        if next == actual_bytes {
            break;
        }
        actual_bytes = next;
    }
    let content = reserved_content.replacen(
        &accounting_reserve,
        &evidence_accounting(actual_bytes, fields_truncated, bundle_cap_reached),
        1,
    );
    if content.len() != actual_bytes || content.len() > EVIDENCE_BUNDLE_BYTE_LIMIT {
        return Err(PipelineError::Message(format!(
            "judge evidence renderer produced {} bytes with an accounted size of {actual_bytes}, exceeding or disagreeing with the {EVIDENCE_BUNDLE_BYTE_LIMIT}-byte contract",
            content.len()
        )));
    }
    Ok(EvidenceBundle {
        reference: EvidenceBundleRef {
            path: artifact_path(bundle_path),
            bytes: content.len(),
            byte_limit: EVIDENCE_BUNDLE_BYTE_LIMIT,
            fields_truncated,
            bundle_cap_reached,
        },
        content,
    })
}

fn render_planning_evidence(run: &RunRecord) -> Option<Rendered> {
    let facts = judge_record::planning_facts(run.observations.as_ref()?);
    Some(bounded_fenced(
        "text",
        &facts,
        PLANNING_EVIDENCE_BYTE_LIMIT,
        JUDGE_RUN_RECORD_FILE,
    ))
}

fn evidence_accounting(bytes: usize, fields_truncated: bool, bundle_cap_reached: bool) -> String {
    format!(
        "- Evidence bytes: {bytes}\n- Evidence byte limit: {EVIDENCE_BUNDLE_BYTE_LIMIT}\n- Fields truncated: {fields_truncated}\n- Bundle cap reached: {bundle_cap_reached}"
    )
}

fn serialized_label(value: &impl Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

const PATCH_UNAVAILABLE: &str = "[eval-magic] captured patch is unavailable.";

/// What names a diff where a bundle holds more than one: above its changed
/// files and above its patch.
fn diff_heading(diff: &DiffRecord) -> String {
    let mut heading = match diff.kind {
        DiffKind::Environment => "Environment working tree".to_string(),
        DiffKind::Worktree => format!("Worktree `{}`", diff.name),
        DiffKind::Ref => format!("Ref `{}`", diff.name),
    };
    if let Some(branch) = &diff.branch {
        heading.push_str(&format!(" (branch `{branch}`)"));
    }
    heading
}

fn changed_file_lines(diff: &DiffRecord) -> String {
    if diff.files.is_empty() {
        return "(none)".to_string();
    }
    diff.files
        .iter()
        .map(|file| {
            format!(
                "- {} ({}, +{}/-{})",
                file.path,
                serialized_label(&file.status),
                file.lines_added,
                file.lines_removed
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The diff section of the bundle: its summary, and the patches to fit into the
/// space the rest of the bundle leaves. A bundle with one diff carries no
/// per-diff headings; with several, each diff is named wherever it appears.
fn render_diff(
    captured: Option<&DiffScopeRecord>,
    patch_paths: &[PathBuf],
) -> Result<DiffEvidence, PipelineError> {
    let Some(record) = captured else {
        return Ok(DiffEvidence {
            summary: Rendered {
                content: format!(
                    "## Diff evidence\n\n[eval-magic] diff evidence is unavailable; no {DIFF_SCOPE_FILE} was captured."
                ),
                truncated: false,
            },
            patches: vec![PatchInput {
                heading: None,
                text: PATCH_UNAVAILABLE.to_string(),
                source: PATCH_FILE.to_string(),
            }],
            final_files: Vec::new(),
            source_truncated: false,
            capture_capped: false,
        });
    };
    let several = record.diffs.len() > 1;
    let source_truncated = record.diffs.iter().any(|diff| diff.patch.truncated);
    let diff_count = if several {
        format!(" ({} diffs)", record.diffs.len())
    } else {
        String::new()
    };
    let patch_line = if several {
        let bytes = record
            .diffs
            .iter()
            .fold(0u64, |total, diff| total.saturating_add(diff.patch.bytes));
        format!("- Captured patches: {bytes} bytes; source truncated: {source_truncated}")
    } else {
        format!(
            "- Captured patch: {} bytes; source truncated: {source_truncated}",
            record.diffs[0].patch.bytes
        )
    };
    let mut lines = vec![
        "## Diff evidence".to_string(),
        String::new(),
        format!(
            "- {} files, +{}/-{} lines, {} hunks{diff_count}",
            record.metrics.files_touched,
            record.metrics.lines_added,
            record.metrics.lines_removed,
            record.metrics.hunks
        ),
        patch_line,
        String::new(),
        "### Changed files".to_string(),
        String::new(),
    ];
    let files = if several {
        record
            .diffs
            .iter()
            .map(|diff| format!("{}\n{}", diff_heading(diff), changed_file_lines(diff)))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        changed_file_lines(&record.diffs[0])
    };
    let files = bounded_fenced("text", &files, CHANGED_FILES_BYTE_LIMIT, DIFF_SCOPE_FILE);
    lines.push(files.content);

    let mut patches = Vec::with_capacity(record.diffs.len());
    for (diff, patch_path) in record.diffs.iter().zip(patch_paths) {
        let text = if patch_path.exists() {
            String::from_utf8_lossy(&fs::read(patch_path)?).into_owned()
        } else {
            PATCH_UNAVAILABLE.to_string()
        };
        patches.push(PatchInput {
            heading: several.then(|| diff_heading(diff)),
            text,
            source: diff.patch.path.clone(),
        });
    }
    let (final_files, capture_capped) = final_files(record);
    Ok(DiffEvidence {
        summary: Rendered {
            content: lines.join("\n"),
            truncated: files.truncated,
        },
        patches,
        final_files,
        source_truncated,
        capture_capped,
    })
}

/// The final text each modified file's diff record carries, in diff order, and whether any
/// file's text was left out at capture for exceeding a limit (an unreadable file does not count).
fn final_files(record: &DiffScopeRecord) -> (Vec<FinalFile>, bool) {
    let mut files = Vec::new();
    let mut capped = false;
    for diff in &record.diffs {
        for file in &diff.files {
            match &file.final_content {
                Some(FinalContent::Text { bytes, text }) => files.push(FinalFile {
                    heading: match diff.source_label() {
                        Some(label) => format!("{} ({label})", file.path),
                        None => file.path.clone(),
                    },
                    bytes: *bytes,
                    text: text.clone(),
                }),
                Some(FinalContent::Omitted { omitted, .. }) => {
                    capped |=
                        matches!(omitted, ContentOmission::TooLarge | ContentOmission::RunCap);
                }
                None => {}
            }
        }
    }
    (files, capped)
}

pub(crate) struct VerifiedDraft<'a> {
    event: &'a crate::core::ObservationEvent,
    text: String,
}

pub(super) fn verified_draft<'a>(
    run: &'a RunRecord,
    cell: &Path,
    root: &Path,
    outputs: &Path,
) -> Option<VerifiedDraft<'a>> {
    if run
        .conversation
        .as_ref()
        .is_some_and(|conversation| conversation.plan.is_some())
    {
        return None;
    }
    let attempt = crate::core::capture_attempt::CaptureAttempt::read(cell).ok()??;
    if !attempt.matches_run(run) {
        return None;
    }
    let capture = attempt.read_draft(root, outputs)?;
    let selected = capture.selected.as_ref()?;
    let round = capture
        .rounds
        .iter()
        .find(|round| round.round == selected.round)?;
    let effect = round.effects.get(selected.effect_index)?;
    let path = crate::core::fs::artifact_path(&attempt.verified_draft_path(selected)?);
    let plan_id = format!("plan-{}", effect.plan_id);
    let mut events = run.observations.as_ref()?.events.iter().filter(|event| {
        event.round == selected.round
            && event.kind == effect.kind
            && event.plan_id.as_deref() == Some(plan_id.as_str())
            && event.artifact_path.as_deref() == Some(path.as_str())
    });
    let event = events.next().filter(|_| events.next().is_none())?;
    Some(VerifiedDraft {
        event,
        text: capture.selected?.text,
    })
}

/// Locate the presented plan, if the run has one.
///
/// The runner records the path inside the task environment. Only a plan record without
/// `artifact_path` uses the fallback file at `<cell>/outputs/plan.md`.
fn plan_source(run_record: &RunRecord, cell_dir: &Path) -> Option<PathBuf> {
    let plan = run_record.conversation.as_ref()?.plan.as_ref()?;
    let path = plan
        .artifact_path
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| cell_dir.join("outputs/plan.md"));
    let attempt = crate::core::capture_attempt::CaptureAttempt::read(cell_dir).ok()?;
    let current = attempt.as_ref().map_or_else(
        || crate::pipeline::record_runs::partial::run_attempt(run_record).is_none(),
        |attempt| attempt.matches_run(run_record) && attempt.matches_plan(&path),
    );
    current.then_some(path)
}

/// Render the presented plan and its approval status. A run without a plan has no section.
///
/// The section names the plan by [`JUDGE_PLAN_FILE`], the copy `grade` puts beside the bundle,
/// and never by the path the text was read from.
fn render_plan(run_record: &RunRecord, cell_dir: &Path) -> Option<Rendered> {
    let plan = run_record.conversation.as_ref()?.plan.as_ref()?;
    let text = plan_source(run_record, cell_dir)
        .and_then(|source| fs::read_to_string(source).ok())
        .unwrap_or_else(|| "[eval-magic] plan artifact unavailable".to_string());
    let body = bounded_fenced("markdown", &text, PLAN_BYTE_LIMIT, JUDGE_PLAN_FILE);
    let outcome = match plan.approved_in_round {
        Some(round) => format!("approved in round {round}"),
        None => "the session ended after planning".to_string(),
    };
    Some(Rendered {
        content: format!(
            "Presented in round {}; {outcome} (signal: `{}`).\n\n{}",
            plan.presented_in_round,
            serialized_label(&plan.signal),
            body.content
        ),
        truncated: body.truncated,
    })
}

fn render_conversation(run_record: &RunRecord) -> Rendered {
    let Some(conversation) = &run_record.conversation else {
        return Rendered {
            content: "## Conversation transcript\n\n(one-shot run; no conversation record)"
                .to_string(),
            truncated: false,
        };
    };
    let mut body = vec![
        format!(
            "Status `{}`; {} followup(s) delivered.",
            serialized_label(&conversation.status),
            conversation.delivered_followups
        ),
        String::new(),
    ];
    let mut truncated = false;
    for event in &conversation.events {
        match event {
            ConversationEvent::UserMessage {
                ordinal,
                round,
                text,
                ..
            } => {
                let text = bounded_excerpt(
                    text,
                    CONVERSATION_EVENT_BYTE_LIMIT,
                    &format!("{JUDGE_RUN_RECORD_FILE} conversation event {ordinal}"),
                );
                truncated |= text.truncated;
                body.push(format!(
                    "round {round} user (event {ordinal})\n{}",
                    text.content
                ));
            }
            ConversationEvent::AssistantMessage {
                ordinal,
                round,
                text,
            } => {
                let text = bounded_excerpt(
                    text,
                    CONVERSATION_EVENT_BYTE_LIMIT,
                    &format!("{JUDGE_RUN_RECORD_FILE} conversation event {ordinal}"),
                );
                truncated |= text.truncated;
                body.push(format!(
                    "round {round} assistant (event {ordinal})\n{}",
                    text.content
                ));
            }
            ConversationEvent::ToolInvocation {
                ordinal,
                round,
                name,
                ..
            } => body.push(format!("[tool {ordinal}: {name}] (round {round})")),
        }
        body.push(String::new());
    }
    let body = bounded_fenced(
        "text",
        body.join("\n").trim_end(),
        CONVERSATION_BYTE_LIMIT,
        JUDGE_RUN_RECORD_FILE,
    );
    Rendered {
        content: format!("## Conversation transcript\n\n{}", body.content),
        truncated: truncated || body.truncated,
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "evidence/file_contents_tests.rs"]
mod file_contents_tests;
