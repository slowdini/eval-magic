//! Correlate native refusal rows to their actions before consulting mode evidence.

use std::{cmp::Ordering::Less, collections::BTreeSet};

use crate::adapters::observations::{ObservationGap, RoundObservations};
use crate::adapters::{PermissionDenial, ToolRole, ToolVocabulary};
use crate::core::{
    ObservationEvent, ObservationKind::*, ObservationOrder, ObservationOutcome, ObservationSource,
    SignalCoverage, SignalCoverageStatus,
};
use crate::pipeline::permission_denials::CapturedDenial;

pub(super) fn linked_refusals(
    denials: &[PermissionDenial],
    native: &RoundObservations,
    stream_gap: Option<ObservationGap>,
) -> BTreeSet<String> {
    let mut terminals = native
        .events
        .iter()
        .filter(|item| item.event.kind == TurnEnd);
    let Some(terminal) = terminals.next().filter(|_| terminals.next().is_none()) else {
        return BTreeSet::new();
    };
    if !native.terminal_seen
        || native.session_ids.len() > 1
        || stream_gap.is_some_and(|gap| gap.line <= terminal.event.line)
        || native
            .gaps
            .get(&ToolCall)
            .is_some_and(|gap| gap.line <= terminal.event.line)
    {
        return BTreeSet::new();
    }
    denials
        .iter()
        .filter_map(|denial| {
            let id = denial.call_id.as_deref()?;
            if denials
                .iter()
                .filter(|row| row.call_id.as_deref() == Some(id))
                .count()
                != 1
            {
                return None;
            }
            let mut action = native
                .events
                .iter()
                .map(|item| &item.event)
                .filter(|event| {
                    matches!(event.kind, ToolCall | ToolResult)
                        && event.call_id.as_deref() == Some(id)
                });
            let call = action.next()?;
            if call.kind != ToolCall
                || call.source != ObservationSource::Transcript
                || call.round != terminal.event.round
                || call.order != ObservationOrder::Known
                || call.relative_order(&terminal.event) != Some(Less)
                || call.name.as_deref() != Some(denial.tool.as_str())
            {
                return None;
            }
            if let Some(result) = action.next()
                && (result.round != call.round
                    || result.kind != ToolResult
                    || result.relative_order(call) != Some(std::cmp::Ordering::Greater)
                    || result.relative_order(&terminal.event) != Some(Less)
                    || result.outcome != Some(ObservationOutcome::Failed)
                    || action.next().is_some())
            {
                return None;
            }
            Some(id.to_owned())
        })
        .collect()
}

pub(super) fn attributed_denials(
    round: u32,
    denials: Vec<PermissionDenial>,
    refused: &BTreeSet<String>,
    native: &RoundObservations,
    roles: &ToolVocabulary,
    coverage: impl Fn(crate::core::ObservationKind) -> SignalCoverage,
) -> Vec<CapturedDenial> {
    let events = || native.events.iter().map(|item| &item.event);
    denials
        .into_iter()
        .map(|denial| {
            let planning_write = denial
                .call_id
                .as_deref()
                .filter(|id| refused.contains(*id))
                .and_then(|id| {
                    events().find(|event| {
                        event.kind == ToolCall && event.call_id.as_deref() == Some(id)
                    })
                })
                .is_some_and(|call| {
                    matches!(
                        call.name.as_deref().and_then(|name| roles.role_of(name)),
                        Some(ToolRole::Write | ToolRole::Patch)
                    ) && planning_at_call(call, events(), &coverage)
                });
            CapturedDenial {
                denial,
                round: Some(round),
                planning_write,
                turned_down_by_policy: false,
            }
        })
        .collect()
}

fn planning_at_call<'a>(
    call: &ObservationEvent,
    events: impl Iterator<Item = &'a ObservationEvent> + Clone,
    coverage: impl Fn(crate::core::ObservationKind) -> SignalCoverage,
) -> bool {
    if let Some(mode) = call.mode.as_deref() {
        return mode == "plan";
    }
    let before_call = |event: &ObservationEvent| event.relative_order(call) == Some(Less);
    if ![InitialMode, ModeChange, TransitionAttempt]
        .into_iter()
        .all(|kind| {
            let coverage = coverage(kind);
            match coverage.status {
                SignalCoverageStatus::Complete => true,
                SignalCoverageStatus::Unsupported => false,
                SignalCoverageStatus::Gap { .. } => coverage.from_line.is_some_and(|line| {
                    (call.line, call.block) < (Some(line), coverage.from_block)
                }),
            }
        })
    {
        return false;
    }

    let modes = events
        .clone()
        .filter(|event| matches!(event.kind, InitialMode | ModeChange));
    if modes
        .clone()
        .any(|event| event.relative_order(call).is_none())
    {
        return false;
    }
    let mut modes = modes.filter(|event| before_call(event));
    let Some(initial) = modes.next().filter(|event| event.kind == InitialMode) else {
        return false;
    };
    let current = modes.try_fold(initial, |prior, current| {
        (current.kind == ModeChange
            && prior.relative_order(current) == Some(Less)
            && current.outcome == Some(ObservationOutcome::Succeeded))
        .then_some(current)
    });
    let Some(current) = current.filter(|event| event.mode.as_deref() == Some("plan")) else {
        return false;
    };

    if events.clone().any(|event| {
        event.kind == ToolCall
            && event.mode.as_deref().is_some_and(|mode| mode != "plan")
            && before_call(event)
            && event.relative_order(current) != Some(Less)
    }) {
        return false;
    }

    // An exit can still be in flight at the last mode report. A successful
    // exit has to settle before that report for the report to establish planning.
    events
        .clone()
        .filter(|event| {
            event.kind == TransitionAttempt
                && event.mode.as_deref() != Some("plan")
                && call.relative_order(event) != Some(Less)
        })
        .all(|attempt| {
            let Some(id) = attempt.call_id.as_deref() else {
                return false;
            };
            events.clone().any(|event| {
                event.call_id.as_deref() == Some(id)
                    && attempt.relative_order(event) == Some(Less)
                    && match (event.kind, event.outcome) {
                        (
                            TransitionOutcome,
                            Some(ObservationOutcome::Failed | ObservationOutcome::Denied),
                        ) => before_call(event),
                        (TransitionOutcome | ModeChange, Some(ObservationOutcome::Succeeded)) => {
                            event.relative_order(current) == Some(Less)
                        }
                        _ => false,
                    }
            })
        })
}
