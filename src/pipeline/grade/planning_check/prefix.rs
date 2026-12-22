//! Project effects and coverage in a prefix of the captured conversation.

use std::cmp::Ordering::{Greater, Less};

use crate::adapters::capture_capabilities::serialized_name;
use crate::core::{
    ObservationActor, ObservationEvent, ObservationKind, ObservationOrder, ObservationOutcome,
    ObservationScope, ObservationSource, Observations, SignalCoverageStatus,
};

use super::{Rounds, reference};

pub(super) enum Prefix {
    Clean,
    Mutated(usize),
    Unknown(String),
}

pub(super) fn confirmed_edit(event: &ObservationEvent) -> bool {
    event.kind == ObservationKind::ProjectChange
        && event.scope == Some(ObservationScope::Project)
        && matches!(
            event.outcome,
            Some(ObservationOutcome::Succeeded | ObservationOutcome::Completed)
        )
}

pub(super) fn first_confirmed_edit(observations: &Observations) -> Option<usize> {
    observations
        .events
        .iter()
        .enumerate()
        .filter(|(_, event)| confirmed_edit(event))
        .reduce(|(prior, first), (later, candidate)| {
            if candidate.relative_order(first) == Some(Less) {
                (later, candidate)
            } else {
                (prior, first)
            }
        })
        .map(|(index, _)| index)
}

/// A projected effect at a native completion position is bounded by the unique
/// call start. A direct effect report has its own position.
fn effect_start<'a>(
    effect: &'a ObservationEvent,
    events: &'a [ObservationEvent],
) -> Option<&'a ObservationEvent> {
    let completion = events.iter().any(|event| {
        event.kind == ObservationKind::ToolResult
            && event.round == effect.round
            && event.source == effect.source
            && event.call_id == effect.call_id
            && event.line.is_some()
            && (event.line, event.block) == (effect.line, effect.block)
    });
    if !completion {
        return Some(effect);
    }
    let id = effect.call_id.as_deref()?;
    let mut starts = events.iter().filter(|event| {
        event.kind == ObservationKind::ToolCall
            && event.round == effect.round
            && event.source == effect.source
            && event.call_id.as_deref() == Some(id)
    });
    starts
        .next()
        .filter(|start| starts.next().is_none() && start.relative_order(effect) == Some(Less))
}

pub(super) fn clean_through(
    observations: &Observations,
    rounds: &Rounds<'_>,
    boundary: usize,
) -> Prefix {
    let anchor = &observations.events[boundary];
    let mut ambiguity = None;
    for (index, event) in observations.events.iter().enumerate() {
        if event.kind != ObservationKind::ProjectChange
            || event.round > anchor.round
            || matches!(
                event.scope,
                Some(ObservationScope::Plan | ObservationScope::Other)
            )
            || event.outcome == Some(ObservationOutcome::Denied)
        {
            continue;
        }
        if confirmed_edit(event) && event.relative_order(anchor) == Some(Less) {
            return Prefix::Mutated(index);
        }
        if effect_start(event, &observations.events)
            .is_none_or(|start| start.relative_order(anchor) != Some(Greater))
        {
            ambiguity.get_or_insert_with(|| {
                format!(
                    "The possible project effect at {} has an unresolved outcome or ordering.",
                    reference(observations, index)
                )
            });
        }
    }
    if anchor.order != ObservationOrder::Known
        || (anchor.line.is_none()
            && !(anchor.source == ObservationSource::Runner
                && anchor.kind == ObservationKind::PlanApproved
                && anchor.actor == ObservationActor::Runner
                && anchor.initiator == Some(ObservationActor::Runner)
                && anchor.conversation_ordinal.is_some()))
    {
        return Prefix::Unknown(format!(
            "The project boundary has no source order at {}.",
            reference(observations, boundary)
        ));
    }
    ambiguity
        .or_else(|| {
            missing_coverage(
                rounds,
                ObservationKind::ProjectChange,
                1,
                anchor.round,
                Some(anchor),
            )
        })
        .map_or(Prefix::Clean, Prefix::Unknown)
}

pub(super) fn missing_coverage(
    rounds: &Rounds<'_>,
    kind: ObservationKind,
    first: u32,
    last: u32,
    boundary: Option<&ObservationEvent>,
) -> Option<String> {
    let mut expected = first;
    for (&number, round) in rounds.range(first..=last) {
        if number != expected {
            return Some(format!("Round {expected} has no coverage record."));
        }
        if let Some(reason) = missing_signal(
            *round,
            number,
            kind,
            boundary.filter(|event| event.round == number),
        ) {
            return Some(reason);
        }
        if number == last {
            return None;
        }
        expected += 1;
    }
    Some(format!("Round {expected} has no coverage record."))
}

pub(super) fn missing_signal(
    round: Option<&crate::core::ObservationRound>,
    number: u32,
    kind: ObservationKind,
    boundary: Option<&ObservationEvent>,
) -> Option<String> {
    let coverage = round.and_then(|round| round.coverage.get(&kind));
    let gap = match coverage.map(|coverage| coverage.status) {
        Some(SignalCoverageStatus::Complete) => return None,
        Some(SignalCoverageStatus::Gap { reason }) => {
            let coverage = coverage?;
            if let (Some(source), Some(line), Some(boundary)) =
                (coverage.source, coverage.from_line, boundary)
            {
                let mut start =
                    ObservationEvent::new(number, source, kind, ObservationActor::Unknown);
                start.order = ObservationOrder::Known;
                start.line = Some(line);
                start.block = coverage.from_block;
                if boundary.relative_order(&start) == Some(Less) {
                    return None;
                }
            }
            format!("has a {} gap", serialized_name(reason))
        }
        Some(SignalCoverageStatus::Unsupported) => "is unsupported".into(),
        None => "has no coverage record".into(),
    };
    let position = coverage
        .and_then(|coverage| {
            Some(format!(
                " at {} line {}",
                serialized_name(coverage.source?),
                coverage.from_line?
            ))
        })
        .unwrap_or_default();
    Some(format!(
        "Round {number} {} {gap}{position}.",
        serialized_name(kind)
    ))
}
