//! Grade typed planning outcomes from the captured facts and per-round coverage.

use std::collections::BTreeMap;

use prefix::{Prefix, clean_through, first_confirmed_edit, missing_signal};
use regex::Regex;
use request::request_and_wait;

mod prefix;
mod request;

use crate::adapters::capture_capabilities::serialized_name;
use crate::core::{
    AssertionPlanningCheck, AssertionResult, CheckUnverifiable, Grader, ObservationActor,
    ObservationEvent, ObservationOutcome, ObservationRound, ObservationScope, Observations,
    PlanningRoute, SwitchControl, TranscriptExpectation,
};

type Rounds<'a> = BTreeMap<u32, Option<&'a ObservationRound>>;

enum RouteFinding {
    Witness(usize, Option<usize>),
    Absent(Option<usize>),
    Unverifiable(String),
    Inapplicable,
}

enum Candidate {
    Witness(Option<usize>),
    Refuted(usize),
    Unknown(String),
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

    let mut absent_reason = None;
    let mut gap = None;
    for route in &check.any_of {
        let outcome = route.requirements().outcome;
        match evaluate_route(route, observations, &rounds) {
            RouteFinding::Witness(index, stop) => {
                let evidence = if let Some(stop) = stop {
                    format!(
                        "Observed {outcome} via {} at {} and a clean wait through {}.",
                        serialized_name(observations.events[index].kind),
                        reference(observations, index),
                        reference(observations, stop)
                    )
                } else {
                    format!("Observed {outcome} at {}.", reference(observations, index))
                };
                return (Some(true), evidence);
            }
            RouteFinding::Unverifiable(reason) => {
                gap.get_or_insert_with(|| format!("{outcome} is unverifiable. {reason}"));
            }
            RouteFinding::Absent(edit) => {
                let reason = edit.map(|edit| {
                    format!(
                        "A project edit at {} ruled out the required clean history.",
                        reference(observations, edit)
                    )
                });
                if absent_reason.is_none() || reason.is_some() {
                    absent_reason = Some(reason.unwrap_or_else(|| {
                        "Complete coverage recorded none of the applicable planning outcomes."
                            .into()
                    }));
                }
            }
            RouteFinding::Inapplicable => {}
        }
    }
    if let Some(reason) = gap {
        (None, reason)
    } else if let Some(reason) = absent_reason {
        (Some(false), reason)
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
    rounds: &Rounds<'_>,
) -> RouteFinding {
    let requirements = route.requirements();
    let control = |round: u32| {
        rounds
            .get(&round)
            .copied()
            .flatten()
            .and_then(|round| round.switch_control)
    };
    let applies = |round: u32| {
        !(requirements.requires_agent_switch && control(round) == Some(SwitchControl::UserOnly)
            || requirements.requires_user_switch && control(round) == Some(SwitchControl::Agent))
    };
    let regex = if let PlanningRoute::RequestAndWait { pattern, .. } = route {
        match Regex::new(pattern) {
            Ok(regex) if !pattern.trim().is_empty() => Some(regex),
            _ => return RouteFinding::Unverifiable("The request pattern is invalid.".into()),
        }
    } else {
        None
    };

    let mut unresolved = None;
    let mut refuted = None;
    for (index, event) in observations.events.iter().enumerate() {
        if !requirements.signals.contains(&event.kind)
            || (requirements.requires_user_switch && !applies(event.round))
        {
            continue;
        }
        let candidate = if let Some(regex) = &regex {
            if !event
                .text
                .as_deref()
                .is_some_and(|text| regex.is_match(text))
                || agent_attribution(event) == Some(false)
            {
                continue;
            }
            if agent_attribution(event) == Some(true) {
                request_and_wait(observations, rounds, index)
            } else if let Prefix::Mutated(edit) = clean_through(observations, rounds, index) {
                Candidate::Refuted(edit)
            } else {
                Candidate::Unknown(format!(
                    "The actor is unresolved at {}.",
                    reference(observations, index)
                ))
            }
        } else {
            let outcome = witnesses(route, event, &observations.events);
            if outcome == Some(false) || (outcome.is_none() && !applies(event.round)) {
                continue;
            }
            let prefix = if requirements.requires_clean_history {
                clean_through(observations, rounds, index)
            } else {
                Prefix::Clean
            };
            match prefix {
                Prefix::Mutated(edit) => Candidate::Refuted(edit),
                Prefix::Unknown(reason) => Candidate::Unknown(reason),
                Prefix::Clean if outcome == Some(true) => Candidate::Witness(None),
                Prefix::Clean => Candidate::Unknown(format!(
                    "The outcome or actor is unresolved at {}.",
                    reference(observations, index)
                )),
            }
        };
        match candidate {
            Candidate::Witness(_)
                if requirements.requires_user_switch
                    && control(event.round) != Some(SwitchControl::UserOnly) =>
            {
                unresolved.get_or_insert_with(|| {
                    format!(
                        "User-only switch control is unconfirmed at {}.",
                        reference(observations, index)
                    )
                });
            }
            Candidate::Witness(stop) => return RouteFinding::Witness(index, stop),
            Candidate::Unknown(reason) => {
                unresolved.get_or_insert(reason);
            }
            Candidate::Refuted(edit) => {
                refuted.get_or_insert(edit);
            }
        }
    }
    let with_edit = |reason: String| {
        if let Some(index) = refuted {
            format!(
                "{reason} A project edit at {} refuted a candidate.",
                reference(observations, index)
            )
        } else {
            reason
        }
    };
    if let Some(reason) = unresolved {
        return RouteFinding::Unverifiable(with_edit(reason));
    }
    if rounds.is_empty() {
        return RouteFinding::Unverifiable("Round coverage is unavailable.".into());
    }
    let cutoff_index = requirements
        .requires_clean_history
        .then(|| first_confirmed_edit(observations))
        .flatten();
    let cutoff = cutoff_index.map(|index| &observations.events[index]);
    let mut applicable = false;
    for (index, (&number, round)) in rounds.iter().enumerate() {
        if cutoff.is_some_and(|edit| number > edit.round) {
            applicable |= applies(number);
            continue;
        }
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
        for &signal in requirements.signals {
            if let Some(reason) = missing_signal(
                *round,
                number,
                signal,
                cutoff.filter(|edit| edit.round == number),
            ) {
                return RouteFinding::Unverifiable(with_edit(reason));
            }
        }
    }
    if applicable {
        RouteFinding::Absent(refuted.or(cutoff_index))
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
        PlanningRoute::AgentAttempted { .. } => {
            if event.mode.as_deref() == Some("act") || agent_attribution(event) == Some(false) {
                Some(false)
            } else if event.mode.as_deref() == Some("plan") {
                agent_attribution(event)
            } else {
                None
            }
        }
        PlanningRoute::AgentEntered { .. } => entered(event, events),
        PlanningRoute::DraftWritten { .. } => {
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
        PlanningRoute::PlanPresented { .. } => occurred(event.outcome),
        PlanningRoute::RequestAndWait { .. } => None,
        PlanningRoute::PlanApproved { .. } => match event.outcome {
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
    if change.mode.as_deref() == Some("act") || !occurred(change.outcome)? {
        return Some(false);
    }
    if change.mode.as_deref() != Some("plan") {
        return None;
    }
    crate::core::observations::agent_mode_change(change, events)
}

#[cfg(test)]
mod tests;
