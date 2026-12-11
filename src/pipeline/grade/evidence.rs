//! Bounded, reusable evidence rendered once for every recorded run.

mod bounds;
mod budget;

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::core::fs::artifact_path;
use crate::core::{ConversationEvent, RunRecord, TimingRecord};
use crate::pipeline::diff_scope::{
    ContentOmission, DiffKind, DiffRecord, DiffScopeRecord, FinalContent,
};
use crate::pipeline::error::PipelineError;
use crate::validation::{SchemaName, validate_against_schema};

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
pub fn build_evidence_bundle(
    run_record: &RunRecord,
    run_record_path: &Path,
    outputs_dir: &Path,
    bundle_path: &Path,
) -> Result<EvidenceBundle, PipelineError> {
    let run_dir = run_record_path.parent().ok_or_else(|| {
        PipelineError::Message(format!(
            "judge evidence run record has no parent directory: {}",
            run_record_path.display()
        ))
    })?;
    let diff_scope_path = run_dir.join("diff-scope.json");
    let captured_diff: Option<DiffScopeRecord> = if diff_scope_path.exists() {
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&diff_scope_path)?)?;
        Some(validate_against_schema(
            SchemaName::DiffScope,
            &value,
            &diff_scope_path.to_string_lossy(),
        )?)
    } else {
        None
    };
    let patch_paths: Vec<PathBuf> = match &captured_diff {
        Some(record) => record
            .diffs
            .iter()
            .map(|diff| run_dir.join(&diff.patch.path))
            .collect(),
        None => vec![run_dir.join("diff.patch")],
    };

    let timing_path = run_dir.join("timing.json");
    let timing: Option<TimingRecord> = if timing_path.exists() {
        Some(serde_json::from_str(&fs::read_to_string(&timing_path)?)?)
    } else {
        None
    };
    let timing_metric = |pick: fn(&TimingRecord) -> Option<Option<i64>>| {
        optional_number(timing.as_ref().and_then(|record| pick(record).flatten()))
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
        format!(
            "- Timing: {} ms; tokens: {}",
            timing_metric(|record| record.duration_ms),
            timing_metric(|record| record.total_tokens)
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
        format!("- This bounded bundle: {}", artifact_path(bundle_path)),
        format!("- Complete run record: {}", artifact_path(run_record_path)),
        format!(
            "- Diff metrics and file list: {}",
            artifact_path(&diff_scope_path)
        ),
    ]);
    sections.extend(patch_manifest_lines(captured_diff.as_ref(), &patch_paths));
    if outputs_dir.is_dir() {
        sections.push(format!(
            "- Raw harness outputs: {}",
            artifact_path(outputs_dir)
        ));
    }
    sections.push(
        "- These source paths are valid in the grading iteration and may not survive teardown."
            .to_string(),
    );

    let prompt = bounded_fenced(
        "text",
        &run_record.prompt,
        TASK_PROMPT_BYTE_LIMIT,
        &artifact_path(run_record_path),
    );
    let final_message = bounded_fenced(
        "text",
        &run_record.final_message,
        FINAL_MESSAGE_BYTE_LIMIT,
        &artifact_path(run_record_path),
    );
    let diff = render_diff(captured_diff.as_ref(), &diff_scope_path, &patch_paths)?;
    let plan = render_plan(run_record, outputs_dir);
    let conversation = render_conversation(run_record, run_record_path);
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
        || conversation.truncated;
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

fn evidence_accounting(bytes: usize, fields_truncated: bool, bundle_cap_reached: bool) -> String {
    format!(
        "- Evidence bytes: {bytes}\n- Evidence byte limit: {EVIDENCE_BUNDLE_BYTE_LIMIT}\n- Fields truncated: {fields_truncated}\n- Bundle cap reached: {bundle_cap_reached}"
    )
}

fn optional_number(value: Option<i64>) -> String {
    value
        .map(|value| value.to_string())
        .unwrap_or_else(|| "unavailable".to_string())
}

fn serialized_label(value: &impl Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

const PATCH_UNAVAILABLE: &str = "[eval-magic] captured patch is unavailable.";

/// Manifest lines naming each complete captured patch: the environment's
/// reads as it always has, every other diff is named by its source.
fn patch_manifest_lines(
    captured: Option<&DiffScopeRecord>,
    patch_paths: &[PathBuf],
) -> Vec<String> {
    let Some(record) = captured else {
        return vec![format!(
            "- Complete captured patch: {}",
            artifact_path(&patch_paths[0])
        )];
    };
    record
        .diffs
        .iter()
        .zip(patch_paths)
        .map(|(diff, path)| match diff.source_label() {
            None => format!("- Complete captured patch: {}", artifact_path(path)),
            Some(label) => format!(
                "- Complete captured patch, {label}: {}",
                artifact_path(path)
            ),
        })
        .collect()
}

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
    diff_scope_path: &Path,
    patch_paths: &[PathBuf],
) -> Result<DiffEvidence, PipelineError> {
    let Some(record) = captured else {
        return Ok(DiffEvidence {
            summary: Rendered {
                content: format!(
                    "## Diff evidence\n\n[eval-magic] diff evidence is unavailable; no {} was captured.",
                    diff_scope_path.display()
                ),
                truncated: false,
            },
            patches: vec![PatchInput {
                heading: None,
                text: PATCH_UNAVAILABLE.to_string(),
                source: artifact_path(&patch_paths[0]),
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
    let files = bounded_fenced(
        "text",
        &files,
        CHANGED_FILES_BYTE_LIMIT,
        &artifact_path(diff_scope_path),
    );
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
            source: artifact_path(patch_path),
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

/// The approved plan of a plan-mode run: how it was presented and approved,
/// then the plan text the driver saved as `plan.md` beside the round outputs.
/// `None` for a run that never approved a plan.
fn render_plan(run_record: &RunRecord, outputs_dir: &Path) -> Option<Rendered> {
    let plan = run_record.conversation.as_ref()?.plan.as_ref()?;
    // The driver saved the plan inside the task environment's outputs and
    // recorded where; that is not the directory the judge stage resolves for
    // raw harness outputs, so the record's own path locates the file.
    let plan_path = plan
        .artifact_path
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| outputs_dir.join("plan.md"));
    let text = fs::read_to_string(&plan_path).unwrap_or_else(|_| {
        format!(
            "[eval-magic] plan artifact unavailable at {}",
            artifact_path(&plan_path)
        )
    });
    let body = bounded_fenced(
        "markdown",
        &text,
        PLAN_BYTE_LIMIT,
        &artifact_path(&plan_path),
    );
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

fn render_conversation(run_record: &RunRecord, run_record_path: &Path) -> Rendered {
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
                    &format!(
                        "{} conversation event {ordinal}",
                        artifact_path(run_record_path)
                    ),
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
                    &format!(
                        "{} conversation event {ordinal}",
                        artifact_path(run_record_path)
                    ),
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
        &artifact_path(run_record_path),
    );
    Rendered {
        content: format!("## Conversation transcript\n\n{}", body.content),
        truncated: truncated || body.truncated,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::{Value, json};

    use crate::core::ToolInvocation;
    use crate::core::layout;

    use super::*;

    pub(super) fn realistic_record() -> RunRecord {
        serde_json::from_value(json!({
            "eval_id": "add-cache",
            "condition": "with_skill",
            "skill_path": "/work/skills/tdd/SKILL.md",
            "prompt": "Add a bounded cache and cover eviction with tests.",
            "files": ["TASK.md"],
            "final_message": "Implemented the cache and its eviction tests.",
            "tool_invocations": [
                {
                    "name": "Read", "args": {"file_path": "src/cache.rs"},
                    "ordinal": 0, "result": "existing cache implementation"
                },
                {
                    "name": "Bash", "args": {"command": "cargo test cache"},
                    "ordinal": 1, "result": "test result: ok"
                }
            ],
            "total_tokens": 4200,
            "duration_ms": 12345,
            "conversation": {
                "status": "completed",
                "delivered_followups": 1,
                "events": [
                    {"type": "user_message", "ordinal": 0, "round": 1,
                     "text": "Add a bounded cache and cover eviction with tests."},
                    {"type": "tool_invocation", "ordinal": 1, "round": 1,
                     "name": "Read", "args": {"file_path": "src/cache.rs"}},
                    {"type": "assistant_message", "ordinal": 2, "round": 1,
                     "text": "Should eviction be LRU?"},
                    {"type": "user_message", "ordinal": 3, "round": 2,
                     "text": "Use the recommended LRU policy."},
                    {"type": "assistant_message", "ordinal": 4, "round": 2,
                     "text": "Implemented the cache and its eviction tests."}
                ]
            },
            "codebase": {
                "kind": "git", "source": "https://example.test/service.git",
                "ref": "main", "revision": "abc123def456", "branch": "main",
                "exclude_skill_sources": false
            },
            "skill_source": {
                "kind": "path", "source": "../skills/tdd", "branch": "dev",
                "revision": "789fed", "dirty": true, "siblings": ["verify"]
            }
        }))
        .unwrap()
    }

    pub(super) fn file_json(path: &str, status: &str, added: u64, removed: u64) -> Value {
        json!({
            "path": path, "status": status,
            "lines_added": added, "lines_removed": removed
        })
    }

    /// One entry of `diffs`, with the counters of its files and placeholder ids.
    pub(super) fn diff_json(
        kind: &str,
        name: &str,
        branch: Option<&str>,
        files: Vec<Value>,
        hunks: u64,
        patch_path: &str,
        patch_bytes: usize,
    ) -> Value {
        let sum = |key: &str| -> u64 { files.iter().map(|file| file[key].as_u64().unwrap()).sum() };
        let zero = "0".repeat(40);
        let mut diff = json!({
            "kind": kind, "name": name,
            "base": zero, "head": zero, "tree": zero,
            "files_touched": files.len(),
            "lines_added": sum("lines_added"),
            "lines_removed": sum("lines_removed"),
            "hunks": hunks,
            "files": files,
            "patch": {"path": patch_path, "bytes": patch_bytes, "truncated": false}
        });
        if let Some(branch) = branch {
            diff["branch"] = json!(branch);
        }
        diff
    }

    /// A `diff-scope.json` whose totals are the sums over `diffs`.
    pub(super) fn diff_scope_json(diffs: Vec<Value>) -> Value {
        let total =
            |key: &str| -> u64 { diffs.iter().map(|diff| diff[key].as_u64().unwrap()).sum() };
        json!({
            "files_touched": total("files_touched"),
            "lines_added": total("lines_added"),
            "lines_removed": total("lines_removed"),
            "hunks": total("hunks"),
            "diffs": diffs
        })
    }

    pub(super) fn write_diff_scope(run_dir: &Path, diff_scope: &Value) {
        fs::write(
            run_dir.join("diff-scope.json"),
            serde_json::to_string(diff_scope).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn bundle_contains_task_diff_conversation_tools_and_provenance() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs/turn-1")).unwrap();
        let patch = "diff --git a/src/cache.rs b/src/cache.rs\n+pub struct Cache;\n";
        fs::write(run_dir.join("diff.patch"), patch).unwrap();
        fs::write(
            run_dir.join("diff-scope.json"),
            serde_json::to_string(&diff_scope_json(vec![diff_json(
                "environment",
                ".",
                None,
                vec![
                    file_json("src/cache.rs", "modified", 12, 3),
                    file_json("tests/cache.rs", "added", 5, 0),
                ],
                4,
                "diff.patch",
                patch.len(),
            )]))
            .unwrap(),
        )
        .unwrap();

        let run_record_path = run_dir.join("run.json");
        let outputs_dir = run_dir.join("outputs");
        let bundle_path = run_dir.join("judge-evidence.md");
        let bundle = build_evidence_bundle(
            &realistic_record(),
            &run_record_path,
            &outputs_dir,
            &bundle_path,
        )
        .unwrap();

        for expected in [
            "Fields truncated: false",
            "Bundle cap reached: false",
            "Eval: `add-cache`",
            "Status: `completed`",
            "https://example.test/service.git",
            "abc123def456",
            "## Diff evidence",
            "2 files, +17/-3 lines, 4 hunks",
            "src/cache.rs",
            "tests/cache.rs",
            "+pub struct Cache;",
            "## Conversation transcript",
            "round 1 user",
            "Should eviction be LRU?",
            "[tool 1: Read]",
            "## Tool invocation summary",
            "2 invocation(s)",
            "cargo test cache",
            "test result: ok",
        ] {
            assert!(bundle.content.contains(expected), "missing {expected:?}");
        }
    }

    /// The judge must not learn which arm produced the run, so the bundle never
    /// states the condition or the resolved skill source. The bundle prints the
    /// artifact paths it is given; the cell directory in them is named by the
    /// condition's blind key, which
    /// `judge_task_paths_and_prompt_name_the_blind_key_and_never_the_condition`
    /// (`tests/cli/grade/blind_cell_paths.rs`) pins. This test pins only the
    /// labelled lines.
    #[test]
    fn bundle_does_not_state_the_condition_or_the_skill_source() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs/turn-1")).unwrap();
        let bundle = build_evidence_bundle(
            &realistic_record(),
            &run_dir.join("run.json"),
            &run_dir.join("outputs"),
            &run_dir.join("judge-evidence.md"),
        )
        .unwrap();

        for line in bundle.content.lines() {
            assert!(!line.contains("Condition:"), "condition leaked: {line:?}");
            assert!(
                !line.contains("Skill source"),
                "skill source leaked: {line:?}"
            );
        }
        assert!(
            !bundle.content.contains("skills/tdd"),
            "skill source path leaked: {}",
            bundle.content
        );
    }

    fn timing_line(content: &str) -> &str {
        content
            .lines()
            .find(|line| line.starts_with("- Timing:"))
            .expect("bundle has a timing line")
    }

    #[test]
    fn timing_line_reports_the_values_in_timing_json() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs")).unwrap();
        fs::write(
            run_dir.join("timing.json"),
            r#"{"total_tokens": 1234, "duration_ms": 56789, "token_source": "transcript", "duration_source": "runner"}"#,
        )
        .unwrap();

        let bundle = build_evidence_bundle(
            &realistic_record(),
            &run_dir.join("run.json"),
            &run_dir.join("outputs"),
            &run_dir.join("judge-evidence.md"),
        )
        .unwrap();

        assert_eq!(
            timing_line(&bundle.content),
            "- Timing: 56789 ms; tokens: 1234"
        );
    }

    #[test]
    fn timing_line_is_unavailable_only_when_timing_json_is_absent() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs")).unwrap();

        let bundle = build_evidence_bundle(
            &realistic_record(),
            &run_dir.join("run.json"),
            &run_dir.join("outputs"),
            &run_dir.join("judge-evidence.md"),
        )
        .unwrap();

        assert_eq!(
            timing_line(&bundle.content),
            "- Timing: unavailable ms; tokens: unavailable"
        );
    }

    #[test]
    fn an_unparseable_timing_json_is_an_error_not_unavailable() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs")).unwrap();
        fs::write(run_dir.join("timing.json"), "{not json").unwrap();

        let result = build_evidence_bundle(
            &realistic_record(),
            &run_dir.join("run.json"),
            &run_dir.join("outputs"),
            &run_dir.join("judge-evidence.md"),
        );

        assert!(result.is_err(), "a corrupt timing.json must surface");
    }

    fn outputs_entry(content: &str) -> Option<&str> {
        content
            .lines()
            .find(|line| line.starts_with("- Raw harness outputs:"))
    }

    #[test]
    fn manifest_names_the_real_outputs_directory() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        let outputs_dir = run_dir.join("outputs");
        fs::create_dir_all(&outputs_dir).unwrap();

        let bundle = build_evidence_bundle(
            &realistic_record(),
            &run_dir.join("run.json"),
            &outputs_dir,
            &run_dir.join("judge-evidence.md"),
        )
        .unwrap();

        assert_eq!(
            outputs_entry(&bundle.content),
            Some(format!("- Raw harness outputs: {}", artifact_path(&outputs_dir)).as_str())
        );
    }

    #[test]
    fn manifest_omits_the_outputs_entry_when_the_directory_is_missing() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(&run_dir).unwrap();

        let bundle = build_evidence_bundle(
            &realistic_record(),
            &run_dir.join("run.json"),
            &run_dir.join("outputs"),
            &run_dir.join("judge-evidence.md"),
        )
        .unwrap();

        assert_eq!(outputs_entry(&bundle.content), None);
    }

    /// A plan-mode run's judge sees the approved plan as its own section, read
    /// from the artifact the driver saved beside the round outputs.
    #[test]
    fn a_plan_mode_run_renders_its_plan_section() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        let outputs_dir = run_dir.join("outputs");
        fs::create_dir_all(outputs_dir.join("turn-1")).unwrap();
        fs::write(
            outputs_dir.join("plan.md"),
            "1. Add an LRU\n2. Cover eviction\n",
        )
        .unwrap();
        let mut record = serde_json::to_value(realistic_record()).unwrap();
        record["conversation"]["events"][0]["mode"] = json!("plan");
        record["conversation"]["events"][3]["mode"] = json!("act");
        record["conversation"]["events"][3]["origin"] = json!({"runner": "plan_approval"});
        record["conversation"]["plan"] = json!({
            "presented_in_round": 1,
            "approved_in_round": 2,
            "signal": "plan_file",
            "artifact_path": outputs_dir.join("plan.md").to_string_lossy()
        });
        let record: RunRecord = serde_json::from_value(record).unwrap();

        let bundle = build_evidence_bundle(
            &record,
            &run_dir.join("run.json"),
            &outputs_dir,
            &run_dir.join("judge-evidence.md"),
        )
        .unwrap();

        for expected in [
            "## Plan",
            "Presented in round 1",
            "approved in round 2",
            "plan_file",
            "1. Add an LRU",
            "2. Cover eviction",
        ] {
            assert!(bundle.content.contains(expected), "missing {expected:?}");
        }
        let plan_at = bundle.content.find("## Plan").unwrap();
        let transcript_at = bundle.content.find("## Conversation transcript").unwrap();
        assert!(
            plan_at < transcript_at,
            "the plan precedes the transcript it came from"
        );
    }

    /// A plan-only run has no approval round, so the header says the session
    /// ended after planning rather than naming a round that never happened.
    /// The judge reads the same plan text either way.
    #[test]
    fn a_plan_only_run_renders_its_plan_without_an_approval_round() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        let outputs_dir = run_dir.join("outputs");
        fs::create_dir_all(&outputs_dir).unwrap();
        fs::write(outputs_dir.join("plan.md"), "1. Add an LRU\n").unwrap();

        let mut record = serde_json::to_value(realistic_record()).unwrap();
        record["conversation"]["plan"] = json!({
            "presented_in_round": 1,
            "signal": "final_message",
            "artifact_path": outputs_dir.join("plan.md").to_string_lossy()
        });
        let record: RunRecord = serde_json::from_value(record).unwrap();

        let bundle = build_evidence_bundle(
            &record,
            &run_dir.join("run.json"),
            &outputs_dir,
            &run_dir.join("judge-evidence.md"),
        )
        .unwrap();

        assert!(bundle.content.contains("## Plan"), "{}", bundle.content);
        assert!(
            bundle.content.contains("Presented in round 1"),
            "{}",
            bundle.content
        );
        assert!(
            bundle.content.contains("the session ended after planning"),
            "{}",
            bundle.content
        );
        assert!(
            !bundle.content.contains("approved in round"),
            "no round approved this plan: {}",
            bundle.content
        );
        assert!(
            bundle.content.contains("1. Add an LRU"),
            "{}",
            bundle.content
        );
    }

    /// The plan artifact lives where the driver wrote it — inside the task
    /// environment's outputs — which is not the directory the judge stage
    /// resolves for raw harness outputs. The record's own path is what locates
    /// it.
    #[test]
    fn the_plan_is_read_from_the_path_the_record_names() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        let outputs_dir = run_dir.join("outputs");
        fs::create_dir_all(&outputs_dir).unwrap();
        let elsewhere = temp.path().join("env-g1-with_skill/.eval-magic-outputs");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("plan.md"), "1. Add an LRU\n").unwrap();

        let mut record = serde_json::to_value(realistic_record()).unwrap();
        record["conversation"]["plan"] = json!({
            "presented_in_round": 1,
            "approved_in_round": 2,
            "signal": "plan_file",
            "artifact_path": elsewhere.join("plan.md").to_string_lossy()
        });
        let record: RunRecord = serde_json::from_value(record).unwrap();

        let bundle = build_evidence_bundle(
            &record,
            &run_dir.join("run.json"),
            &outputs_dir,
            &run_dir.join("judge-evidence.md"),
        )
        .unwrap();

        assert!(
            bundle.content.contains("1. Add an LRU"),
            "{}",
            bundle.content
        );
        assert!(
            !bundle.content.contains("plan artifact unavailable"),
            "{}",
            bundle.content
        );
    }

    #[test]
    fn a_run_without_a_plan_omits_the_section() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        let outputs_dir = run_dir.join("outputs");
        fs::create_dir_all(outputs_dir.join("turn-1")).unwrap();

        let bundle = build_evidence_bundle(
            &realistic_record(),
            &run_dir.join("run.json"),
            &outputs_dir,
            &run_dir.join("judge-evidence.md"),
        )
        .unwrap();

        assert!(!bundle.content.contains("## Plan"), "{}", bundle.content);
    }

    #[test]
    fn oversized_bundle_is_bounded_marked_utf8_safe_and_keeps_each_sections_tail() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "large", "with_skill");
        fs::create_dir_all(run_dir.join("outputs")).unwrap();

        let patch = format!(
            "PATCH-BEGIN\n```diff\n{}PATCH-END\n",
            "+changed éééé\n".repeat(10_000)
        );
        fs::write(run_dir.join("diff.patch"), &patch).unwrap();
        let files = (0..600)
            .map(|index| {
                file_json(
                    &format!("src/very-long-component-{index:04}/implementation.rs"),
                    "modified",
                    10,
                    2,
                )
            })
            .collect::<Vec<_>>();
        fs::write(
            run_dir.join("diff-scope.json"),
            serde_json::to_string(&diff_scope_json(vec![diff_json(
                "environment",
                ".",
                None,
                files,
                600,
                "diff.patch",
                patch.len(),
            )]))
            .unwrap(),
        )
        .unwrap();

        let mut record = realistic_record();
        record.prompt = format!(
            "PROMPT-BEGIN\n```text\n{}PROMPT-END",
            "prompt é\n".repeat(4_000)
        );
        record.final_message = format!("FINAL-BEGIN\n{}FINAL-END", "final é\n".repeat(4_000));
        record.conversation.as_mut().unwrap().events = vec![
            ConversationEvent::UserMessage {
                ordinal: 0,
                round: 1,
                text: format!(
                    "CONVERSATION-BEGIN\n{}CONVERSATION-END",
                    "conversation é\n".repeat(4_000)
                ),
                origin: None,
                mode: None,
            },
            ConversationEvent::AssistantMessage {
                ordinal: 1,
                round: 1,
                text: "done".to_string(),
            },
        ];
        record.tool_invocations = vec![ToolInvocation {
            name: "HugeTool".to_string(),
            args: Some(json!({
                "text": format!("ARGS-BEGIN {} ARGS-END", "args-é ".repeat(2_000))
            })),
            ordinal: 0,
            result: Some(json!(format!(
                "RESULT-BEGIN {} RESULT-END",
                "result-é ".repeat(2_000)
            ))),
        }];

        let run_record_path = run_dir.join("run.json");
        let bundle = build_evidence_bundle(
            &record,
            &run_record_path,
            &run_dir.join("outputs"),
            &run_dir.join("judge-evidence.md"),
        )
        .unwrap();

        assert!(bundle.content.len() <= EVIDENCE_BUNDLE_BYTE_LIMIT);
        assert_eq!(bundle.reference.bytes, bundle.content.len());
        assert!(bundle.reference.fields_truncated);
        assert!(bundle.reference.bundle_cap_reached);
        assert!(
            bundle
                .content
                .contains(&format!("- Evidence bytes: {}", bundle.content.len()))
        );
        assert!(bundle.content.contains("- Fields truncated: true"));
        assert!(bundle.content.contains("- Bundle cap reached: true"));
        assert!(!bundle.content.contains("Evidence truncated"));
        assert!(bundle.content.matches("[eval-magic]").count() >= 6);
        assert!(bundle.content.contains("omitted"));
        for retained in [
            "PROMPT-BEGIN",
            "PROMPT-END",
            "FINAL-BEGIN",
            "FINAL-END",
            "PATCH-BEGIN",
            "PATCH-END",
            "CONVERSATION-BEGIN",
            "CONVERSATION-END",
            "ARGS-BEGIN",
            "ARGS-END",
            "RESULT-BEGIN",
            "RESULT-END",
            "src/very-long-component-0000/implementation.rs",
            "src/very-long-component-0599/implementation.rs",
        ] {
            assert!(
                bundle.content.contains(retained),
                "missing tail-safe {retained}"
            );
        }
        assert!(
            bundle.content.contains("````text"),
            "an embedded triple fence cannot close the generated prompt fence"
        );
        assert!(
            !bundle.content.contains('\u{fffd}'),
            "UTF-8 truncation never inserts replacement characters"
        );
    }

    /// A long tool argument stays whole while the bundle has room, and neither
    /// flag reports it.
    #[test]
    fn a_long_tool_argument_stays_whole_when_the_bundle_has_room() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs")).unwrap();
        let command = "x".repeat(2_000);
        let mut record = realistic_record();
        record.tool_invocations = vec![ToolInvocation {
            name: "Bash".to_string(),
            args: Some(json!({"command": command})),
            ordinal: 0,
            result: Some(json!("ok")),
        }];

        let bundle = build_evidence_bundle(
            &record,
            &run_dir.join("run.json"),
            &run_dir.join("outputs"),
            &run_dir.join("judge-evidence.md"),
        )
        .unwrap();

        assert!(bundle.content.contains(&command));
        assert!(!bundle.content.contains("Shortened to fit"));
        assert!(bundle.content.contains("- Fields truncated: false"));
        assert!(bundle.content.contains("- Bundle cap reached: false"));
        assert!(!bundle.reference.fields_truncated);
        assert!(!bundle.reference.bundle_cap_reached);
    }

    fn bash_invocations(count: u32, result_bytes: usize) -> Vec<ToolInvocation> {
        (0..count)
            .map(|ordinal| ToolInvocation {
                name: "Bash".to_string(),
                args: Some(json!({"command": format!("echo {ordinal}")})),
                ordinal,
                result: Some(json!("x".repeat(result_bytes))),
            })
            .collect()
    }

    /// A tool log shortened to fit is the bundle running out of space, not a
    /// field exceeding its own limit.
    #[test]
    fn a_tool_cut_reports_the_bundle_cap_but_not_fields_truncated() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs")).unwrap();
        let mut record = realistic_record();
        record.tool_invocations = bash_invocations(120, 6_000);

        let bundle = bundle_with(&record, &run_dir);

        assert!(bundle.reference.bundle_cap_reached);
        assert!(!bundle.reference.fields_truncated);
        assert!(bundle.content.contains("- Bundle cap reached: true"));
        assert!(bundle.content.contains("- Fields truncated: false"));
        assert!(
            bundle
                .content
                .contains("Shortened to fit the bundle: results over ")
        );
        assert!(bundle.content.contains("echo 0"));
        assert!(bundle.content.contains("echo 119"));
        assert!(bundle.content.len() <= EVIDENCE_BUNDLE_BYTE_LIMIT);
    }

    /// The patches and the tool log share the space left, so a huge patch is cut
    /// to its fair share while a log under its own fair share keeps everything.
    #[test]
    fn a_huge_patch_does_not_flatten_a_tool_log_that_fits_its_share() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs")).unwrap();
        let huge: String = (0..30_000)
            .map(|n| format!("+huge patch line {n:06}\n"))
            .collect();
        assert!(huge.len() >= 600_000);
        fs::write(run_dir.join("diff.patch"), &huge).unwrap();
        write_diff_scope(
            &run_dir,
            &diff_scope_json(vec![diff_json(
                "environment",
                ".",
                None,
                vec![file_json("huge.txt", "added", 30_000, 0)],
                1,
                "diff.patch",
                huge.len(),
            )]),
        );
        let mut record = realistic_record();
        record.tool_invocations = bash_invocations(40, 900);

        let bundle = bundle_with(&record, &run_dir);

        let tools_at = bundle.content.find("## Tool invocation summary").unwrap();
        let tools = &bundle.content[tools_at..];
        assert!(!tools.contains("Shortened to fit"), "{tools}");
        assert!(!tools.contains("[eval-magic]"));
        assert!(tools.contains(&"x".repeat(900)));
        assert!(tools.contains("echo 39"));
        let patch_at = bundle.content.find("### Patch").unwrap();
        assert!(bundle.content[patch_at..tools_at].contains("[eval-magic]"));
        assert!(bundle.reference.bundle_cap_reached);
        assert!(!bundle.reference.fields_truncated);
        assert!(bundle.content.len() <= EVIDENCE_BUNDLE_BYTE_LIMIT);
    }

    /// A patch under its fair share stays whole however large the log is; the
    /// log is what gives way.
    #[test]
    fn a_huge_log_does_not_hide_the_patch() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs")).unwrap();
        let patch = format!("PATCH-BEGIN\n{}PATCH-END\n", "+patch line\n".repeat(2_000));
        fs::write(run_dir.join("diff.patch"), &patch).unwrap();
        write_diff_scope(
            &run_dir,
            &diff_scope_json(vec![diff_json(
                "environment",
                ".",
                None,
                vec![file_json("patch.txt", "added", 2_000, 0)],
                1,
                "diff.patch",
                patch.len(),
            )]),
        );
        let mut record = realistic_record();
        record.tool_invocations = bash_invocations(400, 6_000);

        let bundle = bundle_with(&record, &run_dir);

        assert!(bundle.content.contains("PATCH-BEGIN"));
        assert!(bundle.content.contains("PATCH-END"));
        assert!(
            bundle
                .content
                .contains("Shortened to fit the bundle: results over ")
        );
        assert!(bundle.content.len() <= EVIDENCE_BUNDLE_BYTE_LIMIT);
    }

    #[test]
    fn fenced_sections_choose_a_non_colliding_fallback_fence() {
        let content = format!("{}\n~~~\ntail", "`".repeat(5_000));
        let rendered = bounded_fenced("text", &content, 8 * 1024, "/work/run.json");

        assert!(rendered.content.starts_with("~~~~text\n"));
        assert!(rendered.content.ends_with("\n~~~~"));
        assert!(rendered.content.contains("\n~~~\n"));
    }

    #[test]
    fn excerpt_marker_never_exceeds_a_tiny_budget() {
        let rendered = bounded_excerpt(
            &"évidence ".repeat(100),
            32,
            &format!("/work/{}", "very-long-source/".repeat(100)),
        );

        assert!(rendered.truncated);
        assert!(rendered.content.len() <= 32);
        assert!(!rendered.content.contains('\u{fffd}'));
    }

    fn bundle_for(run_dir: &Path) -> Result<EvidenceBundle, PipelineError> {
        build_evidence_bundle(
            &realistic_record(),
            &run_dir.join("run.json"),
            &run_dir.join("outputs"),
            &run_dir.join("judge-evidence.md"),
        )
    }

    pub(super) fn bundle_with(record: &RunRecord, run_dir: &Path) -> EvidenceBundle {
        build_evidence_bundle(
            record,
            &run_dir.join("run.json"),
            &run_dir.join("outputs"),
            &run_dir.join("judge-evidence.md"),
        )
        .unwrap()
    }

    /// Each diff brings its own heading, changed-file list, and patch, in the
    /// order the record lists them, and the manifest points at every patch.
    #[test]
    fn bundle_renders_each_diff_with_its_own_files_and_patch() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs")).unwrap();
        let env_patch = "diff --git a/NOTES.md b/NOTES.md\n+env-line\n";
        let worktree_patch = "diff --git a/src/cache.rs b/src/cache.rs\n+wt-line\n";
        fs::write(run_dir.join("diff.patch"), env_patch).unwrap();
        fs::write(
            run_dir.join("diff.worktree-add-cache.patch"),
            worktree_patch,
        )
        .unwrap();
        write_diff_scope(
            &run_dir,
            &diff_scope_json(vec![
                diff_json(
                    "environment",
                    ".",
                    Some("main"),
                    vec![file_json("NOTES.md", "modified", 1, 0)],
                    1,
                    "diff.patch",
                    env_patch.len(),
                ),
                diff_json(
                    "worktree",
                    ".claude/worktrees/add-cache",
                    Some("worktree-add-cache"),
                    vec![file_json("src/cache.rs", "added", 1, 0)],
                    1,
                    "diff.worktree-add-cache.patch",
                    worktree_patch.len(),
                ),
            ]),
        );

        let bundle = bundle_for(&run_dir).unwrap();

        let mut at = 0;
        for expected in [
            "(2 diffs)",
            "Environment working tree (branch `main`)",
            "- NOTES.md (modified",
            "Worktree `.claude/worktrees/add-cache` (branch `worktree-add-cache`)",
            "- src/cache.rs",
            "#### Environment working tree",
            "+env-line",
            "#### Worktree `.claude/worktrees/add-cache`",
            "+wt-line",
        ] {
            let found = bundle.content[at..]
                .find(expected)
                .unwrap_or_else(|| panic!("missing {expected:?} after byte {at}"));
            at += found + expected.len();
        }
        assert!(
            bundle
                .content
                .contains("Complete captured patch, worktree .claude/worktrees/add-cache:"),
            "{}",
            bundle.content
        );
        assert!(bundle.content.contains("diff.worktree-add-cache.patch"));
        assert!(bundle.content.contains("Fields truncated: false"));
    }

    #[test]
    fn a_single_diff_renders_without_diff_headings() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs")).unwrap();
        let patch = "diff --git a/NOTES.md b/NOTES.md\n+env-line\n";
        fs::write(run_dir.join("diff.patch"), patch).unwrap();
        write_diff_scope(
            &run_dir,
            &diff_scope_json(vec![diff_json(
                "environment",
                ".",
                Some("main"),
                vec![file_json("NOTES.md", "modified", 1, 0)],
                1,
                "diff.patch",
                patch.len(),
            )]),
        );

        let bundle = bundle_for(&run_dir).unwrap();

        assert!(!bundle.content.contains("#### "), "{}", bundle.content);
        assert!(!bundle.content.contains("(1 diffs)"));
        assert!(bundle.content.contains("- Captured patch:"));
    }

    #[test]
    fn a_diff_scope_in_the_old_shape_fails_the_bundle() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs")).unwrap();
        write_diff_scope(
            &run_dir,
            &json!({
                "files_touched": 1, "lines_added": 1, "lines_removed": 0, "hunks": 1,
                "files": [file_json("NOTES.md", "modified", 1, 0)],
                "patch": {"path": "diff.patch", "bytes": 0, "truncated": false}
            }),
        );

        let error = bundle_for(&run_dir)
            .err()
            .expect("an old-shape record is refused");

        let message = error.to_string();
        assert!(message.contains("diff-scope.json"), "{message}");
        assert!(message.contains("schema"), "{message}");
    }

    /// The patches share the space the bundle has left, so a very large one is
    /// cut to its fair share rather than crowding a small one out.
    #[test]
    fn a_large_patch_is_cut_before_a_small_one() {
        let temp = tempfile::TempDir::new().unwrap();
        let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
        fs::create_dir_all(run_dir.join("outputs")).unwrap();
        let large: String = (0..15_000)
            .map(|n| format!("+large patch line {n:06}\n"))
            .collect();
        assert!(large.len() >= 300_000);
        let small = format!(
            "{}+SMALL-PATCH-LAST-LINE\n",
            "+small patch line\n".repeat(100)
        );
        fs::write(run_dir.join("diff.patch"), &large).unwrap();
        fs::write(run_dir.join("diff.worktree-small.patch"), &small).unwrap();
        write_diff_scope(
            &run_dir,
            &diff_scope_json(vec![
                diff_json(
                    "environment",
                    ".",
                    None,
                    vec![file_json("big.txt", "added", 15_000, 0)],
                    1,
                    "diff.patch",
                    large.len(),
                ),
                diff_json(
                    "worktree",
                    "small",
                    None,
                    vec![file_json("small.txt", "added", 101, 0)],
                    1,
                    "diff.worktree-small.patch",
                    small.len(),
                ),
            ]),
        );

        let bundle = bundle_for(&run_dir).unwrap();

        assert!(bundle.content.len() <= EVIDENCE_BUNDLE_BYTE_LIMIT);
        assert!(bundle.content.contains("+SMALL-PATCH-LAST-LINE"));
        assert!(bundle.content.contains("[eval-magic]"));
        assert!(bundle.content.contains("Bundle cap reached: true"));
    }
}

#[cfg(test)]
#[path = "evidence/file_contents_tests.rs"]
mod file_contents_tests;
