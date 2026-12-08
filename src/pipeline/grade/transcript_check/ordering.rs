//! Ordering constraints on a transcript check: where in the run a match must fall,
//! which tool calls count as writes, and how the grading evidence names the write a
//! bound came from.

use serde_json::Value;

use super::ToolNaming;
use crate::adapters::ToolRole;
use crate::core::{
    AssertionResult, ConversationEvent, ConversationRecord, MustPrecede, ToolInvocation,
};
use crate::sandbox::policy::apply_patch_paths;
use crate::sandbox::{command_arg, path_arg, shell_writes};

pub(super) fn ordering_limit(
    constraint: Option<MustPrecede>,
    conversation: Option<&ConversationRecord>,
    invocations: &[ToolInvocation],
    naming: &ToolNaming<'_>,
) -> Option<u32> {
    match constraint.unwrap_or(MustPrecede::Any) {
        MustPrecede::Any => None,
        MustPrecede::CompletionClaim => conversation.and_then(|conversation| {
            conversation
                .events
                .iter()
                .rev()
                .find_map(|event| match event {
                    ConversationEvent::AssistantMessage { ordinal, .. } => Some(*ordinal),
                    _ => None,
                })
        }),
        MustPrecede::FirstWrite => first_write_ordinal(conversation, invocations, naming),
    }
}

/// What a tool call writes, as the transcript spells it; `None` when it is not a write.
///
/// Classified against the run's own vocabulary only: the registry-wide union could
/// call another harness's tool name a write when this harness never emits it.
pub(super) fn write_targets(
    name: &str,
    args: Option<&Value>,
    naming: &ToolNaming<'_>,
) -> Option<Vec<String>> {
    match naming.role_of(name)? {
        ToolRole::Write => {
            let direct = args.and_then(path_arg).map(str::to_string);
            Some(match direct {
                Some(path) => vec![path],
                None => args.map(apply_patch_paths).unwrap_or_default(),
            })
        }
        ToolRole::Patch => Some(args.map(apply_patch_paths).unwrap_or_default()),
        ToolRole::Shell => {
            let writes = shell_writes(args.and_then(command_arg)?);
            (!writes.is_empty())
                .then(|| writes.into_iter().flat_map(|write| write.targets).collect())
        }
        ToolRole::Read => None,
    }
}

/// The ordinal of the first write in the run, from the recorded conversation when it
/// holds one and from the tool invocations otherwise.
fn first_write_ordinal(
    conversation: Option<&ConversationRecord>,
    invocations: &[ToolInvocation],
    naming: &ToolNaming<'_>,
) -> Option<u32> {
    conversation
        .and_then(|conversation| {
            conversation.events.iter().find_map(|event| match event {
                ConversationEvent::ToolInvocation {
                    ordinal,
                    name,
                    args,
                    ..
                } if write_targets(name, args.as_ref(), naming).is_some() => Some(*ordinal),
                _ => None,
            })
        })
        .or_else(|| {
            invocations
                .iter()
                .find(|inv| write_targets(&inv.name, inv.args.as_ref(), naming).is_some())
                .map(|inv| inv.ordinal)
        })
}

pub(super) fn ordering_name(constraint: Option<MustPrecede>, limit: Option<u32>) -> String {
    match (constraint.unwrap_or(MustPrecede::Any), limit) {
        (MustPrecede::CompletionClaim, _) => "the final completion claim".to_string(),
        (MustPrecede::FirstWrite, Some(ordinal)) => format!("the first write (ordinal {ordinal})"),
        (MustPrecede::FirstWrite, None) => "the first write".to_string(),
        (MustPrecede::Any, _) => "the end of the run".to_string(),
    }
}

/// The suffix that names the write a `first_write` bound came from, so a reader can
/// audit what was recognized as a write. Empty for every other constraint.
pub(super) fn first_write_note(constraint: Option<MustPrecede>, limit: Option<u32>) -> String {
    if constraint != Some(MustPrecede::FirstWrite) {
        return String::new();
    }
    match limit {
        Some(ordinal) => format!(" (first write: ordinal {ordinal})"),
        None => " (no write recognized, so the ordering bound did not apply)".to_string(),
    }
}

/// `result` with `note` appended to its evidence.
pub(super) fn with_note(mut result: AssertionResult, note: &str) -> AssertionResult {
    result.evidence.push_str(note);
    result
}
