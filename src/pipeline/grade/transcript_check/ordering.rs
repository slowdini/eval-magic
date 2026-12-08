//! Ordering constraints on a transcript check: where in the run a match must fall,
//! which tool calls count as writes, and how the grading evidence names the write a
//! bound came from.

use regex::Regex;
use serde_json::Value;

use super::ToolNaming;
use crate::adapters::ToolRole;
use crate::core::{
    AssertionResult, AssertionTranscriptCheck, ConversationEvent, ConversationRecord, MustFollow,
    MustPrecede, ToolInvocation,
};
use crate::sandbox::policy::apply_patch_paths;
use crate::sandbox::{command_arg, path_arg, shell_writes};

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

/// Ordinals of the first and last write that passes the filter.
struct WriteMarks {
    first: Option<u32>,
    last: Option<u32>,
}

impl WriteMarks {
    /// The smallest and largest of `ordinals`; both `None` when there are none.
    fn spanning(ordinals: impl Iterator<Item = u32>) -> Self {
        let mut marks = Self {
            first: None,
            last: None,
        };
        for ordinal in ordinals {
            marks.first = Some(marks.first.map_or(ordinal, |first| first.min(ordinal)));
            marks.last = Some(marks.last.map_or(ordinal, |last| last.max(ordinal)));
        }
        marks
    }
}

/// Where the run's writes fall. `write_filter`, when set, keeps only writes with a target it
/// matches. Reads the recorded conversation when it holds a qualifying write and the tool
/// invocations otherwise.
fn write_marks(
    conversation: Option<&ConversationRecord>,
    invocations: &[ToolInvocation],
    naming: &ToolNaming<'_>,
    write_filter: Option<&Regex>,
) -> WriteMarks {
    let qualifies = |name: &str, args: Option<&Value>| {
        write_targets(name, args, naming).is_some_and(|targets| {
            write_filter.is_none_or(|filter| targets.iter().any(|target| filter.is_match(target)))
        })
    };
    conversation
        .map(|conversation| {
            WriteMarks::spanning(conversation.events.iter().filter_map(|event| match event {
                ConversationEvent::ToolInvocation {
                    ordinal,
                    name,
                    args,
                    ..
                } if qualifies(name, args.as_ref()) => Some(*ordinal),
                _ => None,
            }))
        })
        .filter(|marks| marks.first.is_some())
        .unwrap_or_else(|| {
            WriteMarks::spanning(
                invocations
                    .iter()
                    .filter(|inv| qualifies(&inv.name, inv.args.as_ref()))
                    .map(|inv| inv.ordinal),
            )
        })
}

/// The positions a match must fall in, as event ordinals, and how to say so.
pub(super) struct Bounds {
    /// The match must come strictly before this ordinal.
    before: Option<u32>,
    /// The match must come at or after this ordinal.
    at_or_after: Option<u32>,
    /// Failure phrases, e.g. "before the first write (ordinal 4)".
    pub(super) phrases: Vec<String>,
    /// Pass-evidence suffix naming the write anchors; empty when no write bound is set.
    pub(super) note: String,
}

impl Bounds {
    pub(super) fn admits(&self, ordinal: u32) -> bool {
        self.before.is_none_or(|limit| ordinal < limit)
            && self.at_or_after.is_none_or(|floor| ordinal >= floor)
    }

    pub(super) fn is_set(&self) -> bool {
        self.before.is_some() || self.at_or_after.is_some()
    }
}

/// The bounds `assertion`'s `must_precede` and `must_follow` put on a match.
///
/// `must_precede` is strict (`ordinal < first write`); `must_follow` is inclusive
/// (`ordinal >= last write`), so one call that both writes and matches follows its own
/// write.
pub(super) fn ordering_bounds(
    assertion: &AssertionTranscriptCheck,
    conversation: Option<&ConversationRecord>,
    invocations: &[ToolInvocation],
    naming: &ToolNaming<'_>,
    write_filter: Option<&Regex>,
) -> Bounds {
    let first_write = assertion.must_precede == Some(MustPrecede::FirstWrite);
    let last_write = assertion.must_follow == Some(MustFollow::LastWrite);
    let marks = (first_write || last_write)
        .then(|| write_marks(conversation, invocations, naming, write_filter));

    let before = match assertion.must_precede {
        Some(MustPrecede::CompletionClaim) => conversation
            .and_then(final_assistant_ordinal)
            .map(|ordinal| (ordinal, "before the final completion claim".to_string())),
        Some(MustPrecede::FirstWrite) => {
            marks.as_ref().and_then(|marks| marks.first).map(|ordinal| {
                (
                    ordinal,
                    format!("before the first write (ordinal {ordinal})"),
                )
            })
        }
        Some(MustPrecede::Any) | None => None,
    };
    let at_or_after = marks
        .as_ref()
        .filter(|_| last_write)
        .and_then(|marks| marks.last)
        .map(|ordinal| {
            (
                ordinal,
                format!("at or after the last write (ordinal {ordinal})"),
            )
        });
    let note = marks.as_ref().map_or_else(String::new, |marks| {
        write_note(first_write, last_write, marks, write_filter.is_some())
    });
    Bounds {
        phrases: before
            .iter()
            .chain(&at_or_after)
            .map(|(_, phrase)| phrase.clone())
            .collect(),
        before: before.map(|(ordinal, _)| ordinal),
        at_or_after: at_or_after.map(|(ordinal, _)| ordinal),
        note,
    }
}

/// The ordinal of the last assistant message: the run's final completion claim.
fn final_assistant_ordinal(conversation: &ConversationRecord) -> Option<u32> {
    conversation
        .events
        .iter()
        .rev()
        .find_map(|event| match event {
            ConversationEvent::AssistantMessage { ordinal, .. } => Some(*ordinal),
            _ => None,
        })
}

/// The suffix that names the write each bound came from, so a reader can audit what was
/// recognized as a write.
fn write_note(first_write: bool, last_write: bool, marks: &WriteMarks, filtered: bool) -> String {
    let (Some(first), Some(last)) = (marks.first, marks.last) else {
        return if filtered {
            " (no write matching write_pattern, so the ordering bound did not apply)".to_string()
        } else {
            " (no write recognized, so the ordering bound did not apply)".to_string()
        };
    };
    let mut anchors = Vec::new();
    if first_write {
        anchors.push(format!("first write: ordinal {first}"));
    }
    if last_write {
        anchors.push(format!("last write: ordinal {last}"));
    }
    format!(" ({})", anchors.join("; "))
}

/// `result` with `note` appended to its evidence.
pub(super) fn with_note(mut result: AssertionResult, note: &str) -> AssertionResult {
    result.evidence.push_str(note);
    result
}
