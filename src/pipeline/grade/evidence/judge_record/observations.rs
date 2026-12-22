//! Allowlisted observation evidence and record-local aliases for joins.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use crate::core::{
    ObservationActor, ObservationEvent, ObservationKind, ObservationOrder, ObservationOutcome,
    ObservationScope, ObservationSource, Observations, SignalCoverage,
};

#[derive(Serialize)]
pub(super) struct JudgeObservations<'a> {
    events: Vec<JudgeObservationEvent<'a>>,
    rounds: Vec<JudgeObservationRound<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    final_message_round: Option<u32>,
}

#[derive(Serialize)]
struct JudgeObservationRound<'a> {
    round: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    switch_control: Option<crate::core::SwitchControl>,
    coverage: &'a BTreeMap<ObservationKind, SignalCoverage>,
}

#[derive(Serialize)]
struct JudgeObservationEvent<'a> {
    round: u32,
    source: ObservationSource,
    order: ObservationOrder,
    kind: ObservationKind,
    actor: ObservationActor,
    #[serde(skip_serializing_if = "Option::is_none")]
    initiator: Option<ObservationActor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    block: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    conversation_ordinal: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interaction_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact_path: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phase: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<ObservationScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<ObservationOutcome>,
}

impl<'a> From<&'a Observations> for JudgeObservations<'a> {
    fn from(observations: &'a Observations) -> Self {
        Self::new(observations, None)
    }
}

impl<'a> JudgeObservations<'a> {
    pub(super) fn new(observations: &'a Observations, draft: Option<&ObservationEvent>) -> Self {
        let mut sources = HashMap::new();
        let mut turns = HashMap::new();
        let mut calls = HashMap::new();
        let mut interactions = HashMap::new();
        let mut plans = HashMap::new();
        let events = observations
            .events
            .iter()
            .map(|event| JudgeObservationEvent {
                round: event.round,
                source: event.source,
                order: event.order,
                kind: event.kind,
                actor: event.actor,
                initiator: event.initiator,
                line: event.line,
                block: event.block,
                conversation_ordinal: event.conversation_ordinal,
                source_id: alias(&mut sources, "source", event.source_id.as_deref()),
                turn_id: alias(&mut turns, "turn", event.turn_id.as_deref()),
                call_id: alias(&mut calls, "call", event.call_id.as_deref()),
                interaction_id: alias(
                    &mut interactions,
                    "interaction",
                    event.interaction_id.as_deref(),
                ),
                plan_id: alias(&mut plans, "plan", event.plan_id.as_deref()),
                artifact_path: draft
                    .filter(|draft| std::ptr::eq(event, *draft))
                    .map(|_| crate::pipeline::grade::judge_files::JUDGE_PLAN_FILE),
                phase: event.phase.as_deref(),
                mode: event.mode.as_deref(),
                name: event.name.as_deref(),
                text: event.text.as_deref(),
                scope: event.scope,
                outcome: event.outcome,
            })
            .collect();
        Self {
            events,
            rounds: observations
                .rounds
                .iter()
                .map(|round| JudgeObservationRound {
                    round: round.round,
                    switch_control: round.switch_control,
                    coverage: &round.coverage,
                })
                .collect(),
            final_message_round: observations.final_message_round,
        }
    }
}

/// Assign aliases in event order using a separate namespace for each kind of identifier.
fn alias<'a>(
    ids: &mut HashMap<&'a str, usize>,
    namespace: &str,
    raw: Option<&'a str>,
) -> Option<String> {
    let raw = raw?;
    let next = ids.len() + 1;
    let index = ids.entry(raw).or_insert(next);
    Some(format!("{namespace}-{index}"))
}
