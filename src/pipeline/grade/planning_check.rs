//! Grade typed planning outcomes from the captured facts and per-round coverage.

use std::{cmp::Ordering::Less, collections::BTreeMap};

use crate::adapters::capture_capabilities::serialized_name;
use crate::core::{
    AssertionPlanningCheck, AssertionResult, CheckUnverifiable, Grader, ObservationActor,
    ObservationEvent, ObservationKind, ObservationOutcome, ObservationRound, ObservationScope,
    Observations, PlanningRoute, SignalCoverageStatus, SwitchControl, TranscriptExpectation,
};

enum RouteFinding {
    Witness(usize),
    Absent,
    Unverifiable(String),
    Inapplicable,
}

pub(super) fn grade_planning_check(
    check: &AssertionPlanningCheck,
    observations: Option<&Observations>,
) -> AssertionResult {
    let (found, evidence) = match observations {
        Some(observations) => evaluate_union(check, observations),
        None => (
            None,
            "Captured planning observations are unavailable.".into(),
        ),
    };
    let expect_present = check.expect != Some(TranscriptExpectation::Absent);
    AssertionResult {
        id: check.id.clone(),
        passed: found == Some(expect_present),
        evidence,
        confidence: Some(1.0),
        grader: Some(Grader::PlanningCheck),
        weight: None,
        unverifiable: found
            .is_none()
            .then_some(CheckUnverifiable::EvidenceIncomplete),
    }
}

fn evaluate_union(
    check: &AssertionPlanningCheck,
    observations: &Observations,
) -> (Option<bool>, String) {
    let mut rounds = BTreeMap::new();
    for round in &observations.rounds {
        rounds
            .entry(round.round)
            .and_modify(|record| *record = None)
            .or_insert(Some(round));
    }
    for event in &observations.events {
        rounds.entry(event.round).or_insert(None);
    }
    if let Some(round) = observations.final_message_round {
        rounds.entry(round).or_insert(None);
    }

    let mut complete = false;
    let mut gap = None;
    for route in &check.any_of {
        let outcome = route.requirements().outcome;
        match evaluate_route(route, observations, &rounds) {
            RouteFinding::Witness(index) => {
                return (
                    Some(true),
                    format!("Observed {outcome} at {}.", reference(observations, index)),
                );
            }
            RouteFinding::Unverifiable(reason) => {
                gap.get_or_insert_with(|| format!("{outcome} is unverifiable. {reason}"));
            }
            RouteFinding::Absent => complete = true,
            RouteFinding::Inapplicable => {}
        }
    }
    if let Some(reason) = gap {
        (None, reason)
    } else if complete {
        (
            Some(false),
            "Complete coverage recorded none of the applicable planning outcomes.".into(),
        )
    } else {
        (
            None,
            "No planning outcome applied to the observed rounds.".into(),
        )
    }
}

fn evaluate_route(
    route: &PlanningRoute,
    observations: &Observations,
    rounds: &BTreeMap<u32, Option<&ObservationRound>>,
) -> RouteFinding {
    let requirements = route.requirements();
    let applies = |round: u32| {
        !requirements.requires_agent_switch
            || rounds
                .get(&round)
                .copied()
                .flatten()
                .and_then(|round| round.switch_control)
                != Some(SwitchControl::UserOnly)
    };
    let mut unresolved = None;
    for (index, event) in observations.events.iter().enumerate() {
        if requirements.signals.contains(&event.kind) {
            match witnesses(route, event, &observations.events) {
                Some(true) => return RouteFinding::Witness(index),
                None if applies(event.round) => {
                    unresolved.get_or_insert(index);
                }
                _ => {}
            }
        }
    }
    if let Some(index) = unresolved {
        return RouteFinding::Unverifiable(format!(
            "The outcome or actor is unresolved at {}.",
            reference(observations, index)
        ));
    }
    if rounds.is_empty() {
        return RouteFinding::Unverifiable("Round coverage is unavailable.".into());
    }
    let mut applicable = false;
    for (index, (&number, round)) in rounds.iter().enumerate() {
        if usize::try_from(number).ok() != Some(index + 1) {
            return RouteFinding::Unverifiable(format!(
                "Round {} has no coverage record.",
                index + 1
            ));
        }
        if !applies(number) {
            continue;
        }
        applicable = true;
        let Some(round) = round else {
            return RouteFinding::Unverifiable(format!(
                "Round {number} has no unique coverage record."
            ));
        };
        for signal in requirements.signals {
            let coverage = round.coverage.get(signal);
            let detail = match coverage.map(|coverage| coverage.status) {
                Some(SignalCoverageStatus::Complete) => continue,
                Some(SignalCoverageStatus::Gap { reason }) => {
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
            return RouteFinding::Unverifiable(format!(
                "Round {number} {} {detail}{position}.",
                serialized_name(signal)
            ));
        }
    }
    if applicable {
        RouteFinding::Absent
    } else {
        RouteFinding::Inapplicable
    }
}

fn reference(observations: &Observations, index: usize) -> String {
    let event = &observations.events[index];
    let source = serialized_name(event.source);
    let line = event
        .line
        .map(|line| format!(", line {line}"))
        .unwrap_or_default();
    let block = event
        .block
        .map(|block| format!(", block {block}"))
        .unwrap_or_default();
    format!(
        "events[{index}] (round {}, {source}{line}{block})",
        event.round
    )
}

/// A typed candidate either witnesses the route, contradicts it, or lacks a fact
/// needed to decide. Coverage determines what an absent candidate can establish.
fn witnesses(
    route: &PlanningRoute,
    event: &ObservationEvent,
    events: &[ObservationEvent],
) -> Option<bool> {
    use ObservationOutcome::*;
    match route {
        PlanningRoute::AgentAttempted {} => {
            if event.mode.as_deref() == Some("act") || agent_attribution(event) == Some(false) {
                Some(false)
            } else if event.mode.as_deref() == Some("plan") {
                agent_attribution(event)
            } else {
                None
            }
        }
        PlanningRoute::AgentEntered {} => entered(event, events),
        PlanningRoute::DraftWritten {} => {
            if !occurred(event.outcome)? {
                return Some(false);
            }
            let content = event
                .text
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty());
            let verified_revision = event.scope == Some(ObservationScope::Plan)
                && event
                    .plan_id
                    .as_deref()
                    .is_some_and(|id| !id.trim().is_empty())
                && event.outcome == Some(Succeeded);
            (content || verified_revision).then_some(true)
        }
        PlanningRoute::PlanPresented {} => occurred(event.outcome),
        PlanningRoute::PlanApproved {} => match event.outcome {
            Some(Approved) if event.actor != ObservationActor::Unknown => Some(true),
            Some(Rejected | Denied | Failed) => Some(false),
            _ => None,
        },
    }
}

fn occurred(outcome: Option<ObservationOutcome>) -> Option<bool> {
    use ObservationOutcome::*;
    match outcome {
        None | Some(Succeeded | Completed) => Some(true),
        Some(Failed | Denied | Rejected) => Some(false),
        Some(Approved | Unknown | Interrupted) => None,
    }
}

fn agent_attribution(event: &ObservationEvent) -> Option<bool> {
    use ObservationActor::*;
    match event.initiator.unwrap_or(event.actor) {
        Agent => Some(true),
        User | Runner | Responder => Some(false),
        Harness | Unknown => None,
    }
}

fn entered(change: &ObservationEvent, events: &[ObservationEvent]) -> Option<bool> {
    use ObservationKind::{TransitionAttempt, TransitionOutcome};
    use ObservationOutcome::{Denied, Failed, Rejected};

    if change.mode.as_deref() == Some("act")
        || matches!(
            change.initiator,
            Some(ObservationActor::User | ObservationActor::Runner | ObservationActor::Responder)
        )
    {
        return Some(false);
    }
    if !occurred(change.outcome)? {
        return Some(false);
    }
    if change.mode.as_deref() != Some("plan") {
        return None;
    }
    let related = |event: &ObservationEvent| {
        event.round == change.round
            && event.source == change.source
            && change
                .call_id
                .as_deref()
                .is_some_and(|id| event.call_id.as_deref() == Some(id))
            && change
                .session_id
                .as_ref()
                .zip(event.session_id.as_ref())
                .is_none_or(|(a, b)| a == b)
            && change
                .turn_id
                .as_ref()
                .zip(event.turn_id.as_ref())
                .is_none_or(|(a, b)| a == b)
    };
    if events.iter().any(|event| {
        related(event)
            && event.kind == TransitionOutcome
            && matches!(event.outcome, Some(Failed | Denied | Rejected))
    }) {
        return None;
    }
    if change.initiator == Some(ObservationActor::Agent) {
        return Some(true);
    }
    let mut attempts = events
        .iter()
        .filter(|event| related(event) && event.kind == TransitionAttempt);
    let attempt = attempts.next().filter(|_| attempts.next().is_none())?;
    if attempt.relative_order(change) != Some(Less) || attempt.mode.as_deref() != Some("plan") {
        return None;
    }
    agent_attribution(attempt)
}

#[cfg(test)]
mod tests;
