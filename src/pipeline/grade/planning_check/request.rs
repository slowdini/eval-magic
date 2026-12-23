//! Verify the interval from a matched request to its linked decision or turn end.

use std::cmp::Ordering::{Greater, Less};

use crate::core::{
    ObservationActor, ObservationEvent, ObservationKind, ObservationOrder, ObservationOutcome,
    Observations,
};

use super::prefix::{Prefix, clean_through, confirmed_edit, missing_coverage};
use super::{Candidate, Rounds, reference};

pub(super) fn request_and_wait(
    observations: &Observations,
    rounds: &Rounds<'_>,
    request_index: usize,
) -> Candidate {
    let request = &observations.events[request_index];
    if let Prefix::Mutated(edit) = clean_through(observations, rounds, request_index) {
        return Candidate::Refuted(edit);
    }
    if request.order != ObservationOrder::Known || request.line.is_none() {
        return Candidate::Unknown(format!(
            "The request has no source order at {}.",
            reference(observations, request_index)
        ));
    }

    let stops: Vec<_> = observations
        .events
        .iter()
        .enumerate()
        .filter(|(_, event)| {
            request.relative_order(event) != Some(Greater) && could_stop(request, event)
        })
        .collect();
    let mut proved_clean = None;
    let mut unresolved = None;
    for &(index, stop) in &stops {
        if request.relative_order(stop) != Some(Less) || !confirmed_stop(request, stop) {
            continue;
        }
        if stop.kind == ObservationKind::Reply
            && observations
                .events
                .iter()
                .enumerate()
                .any(|(other_index, other)| {
                    other_index != request_index
                        && matches!(
                            other.kind,
                            ObservationKind::Question | ObservationKind::AssistantMessage
                        )
                        && matches!(
                            other.actor,
                            ObservationActor::Agent | ObservationActor::Unknown
                        )
                        && other.interaction_id == stop.interaction_id
                        && other.relative_order(stop) != Some(Greater)
                        && could_stop(other, stop)
                        && !same_native_request(request, other)
                })
        {
            unresolved.get_or_insert_with(|| {
                format!(
                    "The decision at {} has an ambiguous request link.",
                    reference(observations, index)
                )
            });
            continue;
        }
        match clean_through(observations, rounds, index) {
            Prefix::Clean => {
                if proved_clean.is_none_or(|earlier| {
                    stop.relative_order(&observations.events[earlier]) == Some(Less)
                }) {
                    proved_clean = Some(index);
                }
            }
            Prefix::Unknown(reason) => {
                unresolved.get_or_insert(reason);
            }
            Prefix::Mutated(_) => {}
        }
    }
    if let Some(stop) = proved_clean {
        return Candidate::Witness(Some(stop));
    }

    for (index, edit) in observations.events.iter().enumerate() {
        if !confirmed_edit(edit) || request.relative_order(edit) != Some(Less) {
            continue;
        }
        // A possible earlier decision can shorten the interval. An intact
        // prefix ending at the effect proves a violation even if the turn
        // later breaks before its terminal record.
        let terminal_gap = missing_coverage(
            rounds,
            ObservationKind::TurnEnd,
            request.round,
            request.round,
            Some(edit),
        );
        let reply_gap = request.interaction_id.as_ref().and_then(|_| {
            missing_coverage(
                rounds,
                ObservationKind::Reply,
                request.round,
                edit.round,
                Some(edit),
            )
        });
        if terminal_gap.is_none()
            && reply_gap.is_none()
            && stops
                .iter()
                .all(|(_, stop)| edit.relative_order(stop) == Some(Less))
        {
            return Candidate::Refuted(index);
        }
        if let Some(reason) = terminal_gap.or(reply_gap) {
            unresolved.get_or_insert_with(|| {
                format!(
                    "{reason} A project edit was observed at {}.",
                    reference(observations, index)
                )
            });
        }
    }
    Candidate::Unknown(format!(
        "The wait from {} is unresolved. {}",
        reference(observations, request_index),
        unresolved.unwrap_or_else(|| {
            "No confirmed, clean stop has a reliable order relative to the request.".into()
        }),
    ))
}

fn could_stop(request: &ObservationEvent, event: &ObservationEvent) -> bool {
    use ObservationKind::{Reply, TurnEnd};
    use ObservationOutcome::*;
    let compatible = |a: Option<&str>, b: Option<&str>| a.zip(b).is_none_or(|(a, b)| a == b);
    if !compatible(request.session_id.as_deref(), event.session_id.as_deref()) {
        return false;
    }
    match event.kind {
        TurnEnd => {
            event.round == request.round
                && compatible(request.turn_id.as_deref(), event.turn_id.as_deref())
                && matches!(event.outcome, None | Some(Completed | Succeeded | Unknown))
        }
        Reply => {
            (event.round != request.round
                || compatible(request.turn_id.as_deref(), event.turn_id.as_deref()))
                && (answers_for_the_user(event) || event.actor == ObservationActor::Unknown)
                && compatible(
                    request.interaction_id.as_deref(),
                    event.interaction_id.as_deref(),
                )
                && matches!(
                    event.outcome,
                    None | Some(Approved | Rejected | Completed | Unknown)
                )
        }
        _ => false,
    }
}

fn confirmed_stop(request: &ObservationEvent, event: &ObservationEvent) -> bool {
    use ObservationOutcome::*;
    match event.kind {
        ObservationKind::TurnEnd => matches!(event.outcome, Some(Completed | Succeeded)),
        ObservationKind::Reply => {
            answers_for_the_user(event)
                && request
                    .interaction_id
                    .as_deref()
                    .is_some_and(|id| !id.is_empty())
                && request.interaction_id == event.interaction_id
                && matches!(event.outcome, Some(Approved | Rejected | Completed))
        }
        _ => false,
    }
}

/// A responder simulates the user, so its reply is as good as theirs.
fn answers_for_the_user(event: &ObservationEvent) -> bool {
    matches!(
        event.actor,
        ObservationActor::User | ObservationActor::Responder
    )
}

/// Whether one reply answers both: they are the same request recorded twice, or questions asked in
/// one call.
fn same_native_request(request: &ObservationEvent, other: &ObservationEvent) -> bool {
    let same_id = |a: &Option<String>, b: &Option<String>| {
        a.as_deref().is_some_and(|id| !id.is_empty()) && a == b
    };
    request.round == other.round
        && request.source == other.source
        && request.kind == other.kind
        && request.session_id == other.session_id
        && request.turn_id == other.turn_id
        && request.block == other.block
        && (same_id(&request.source_id, &other.source_id) && request.text == other.text
            || same_id(&request.call_id, &other.call_id) && request.line == other.line)
}
