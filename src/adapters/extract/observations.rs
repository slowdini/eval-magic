//! Auxiliary observation mappings over individual JSONL records.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::adapters::observations::{LocatedObservation, ObservationGap, RoundObservations};
use crate::core::{
    CoverageGapReason, ObservationActor, ObservationEvent, ObservationKind, ObservationOrder,
    ObservationOutcome, ObservationSource, ObservationTimestamp, SwitchControl,
};

use super::{Where, matches, resolve};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ObservationMapping {
    pub kind: ObservationKind,
    #[serde(default, rename = "where", skip_serializing_if = "BTreeMap::is_empty")]
    r#where: Where,
    #[serde(flatten)]
    selectors: BTreeMap<Selector, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Selector {
    Mode,
    Actor,
    Phase,
    Outcome,
    Name,
    Text,
    Scope,
    Timestamp,
    SourceId,
    SessionId,
    TurnId,
    CallId,
    InteractionId,
    PlanId,
    SwitchControl,
}

impl ObservationMapping {
    pub(in crate::adapters) fn kind_name(&self) -> String {
        serialized_name(self.kind)
    }

    pub(in crate::adapters) fn captures_planning_attribution(&self, mappings: &[Self]) -> bool {
        let has = |mapping: &Self, selectors: &[Selector]| {
            selectors
                .iter()
                .all(|selector| mapping.selectors.contains_key(selector))
        };
        match self.kind {
            ObservationKind::TransitionAttempt => has(self, &[Selector::Mode, Selector::Actor]),
            ObservationKind::ModeChange => {
                has(self, &[Selector::CallId])
                    && mappings.iter().any(|mapping| {
                        mapping.kind == ObservationKind::TransitionAttempt
                            && has(
                                mapping,
                                &[Selector::Mode, Selector::Actor, Selector::CallId],
                            )
                    })
            }
            ObservationKind::Question => has(self, &[Selector::Actor]),
            ObservationKind::Reply => {
                has(
                    self,
                    &[Selector::Actor, Selector::Outcome, Selector::InteractionId],
                ) && mappings.iter().any(|mapping| {
                    mapping.kind == ObservationKind::Question
                        && has(mapping, &[Selector::Actor, Selector::InteractionId])
                })
            }
            _ => true,
        }
    }

    pub(in crate::adapters) fn reports_switch_control(&self) -> bool {
        self.selectors.contains_key(&Selector::SwitchControl)
    }

    pub(in crate::adapters) fn validate(&self) -> Result<(), String> {
        use ObservationKind::*;
        if self.reports_switch_control() && self.kind != InitialMode {
            return Err("switch_control is only valid on an initial_mode mapping".into());
        }
        let required: &[Selector] = match self.kind {
            UserMessage | AssistantMessage | ToolCall | ToolResult => {
                return Err(format!(
                    "{} is a primary observation kind",
                    self.kind_name()
                ));
            }
            InitialMode | ModeChange => &[Selector::Mode],
            TransitionAttempt => &[Selector::Name],
            TransitionOutcome | TurnEnd => &[Selector::Outcome],
            Question | Reply | PlanDraft | PlanRevision => &[Selector::Text],
            PlanApproved => &[Selector::Actor, Selector::Outcome],
            ProjectChange => &[Selector::Scope, Selector::Outcome],
            Acknowledgment | Wait | PlanPresented => &[],
        };
        for &field in required {
            if !self.selectors.contains_key(&field) {
                return Err(format!(
                    "{} requires {}",
                    self.kind_name(),
                    serialized_name(field)
                ));
            }
        }
        for path in self.r#where.keys().chain(self.selectors.values()) {
            if path.split('.').any(str::is_empty) {
                return Err(format!("dotted path {path:?} has an empty path segment"));
            }
        }
        Ok(())
    }

    pub(in crate::adapters) fn read(
        &self,
        record: &Value,
        round: u32,
        line: u32,
    ) -> Result<Option<(ObservationEvent, Option<SwitchControl>)>, ObservationGap> {
        if !matches(record, &self.r#where) {
            return Ok(None);
        }
        let actor = match self.kind {
            ObservationKind::InitialMode | ObservationKind::ModeChange => ObservationActor::Harness,
            _ => ObservationActor::Unknown,
        };
        let mut event =
            ObservationEvent::new(round, ObservationSource::Transcript, self.kind, actor);
        event.order = ObservationOrder::Known;
        event.line = Some(line);
        let gap = ObservationGap {
            reason: CoverageGapReason::Malformed,
            line: Some(line),
            block: None,
        };
        let mut control = None;
        for (&selector, path) in &self.selectors {
            if selector == Selector::SwitchControl {
                control = Some(
                    resolve(record, path)
                        .and_then(typed)
                        .unwrap_or(SwitchControl::Unknown),
                );
                continue;
            }
            let value = resolve(record, path).ok_or(gap)?;
            selector.apply(&mut event, value).ok_or(gap)?;
        }
        if self.kind == ObservationKind::PlanApproved
            && event.outcome != Some(ObservationOutcome::Approved)
        {
            return Err(gap);
        }
        Ok(Some((event, control)))
    }
}

impl Selector {
    fn apply(self, event: &mut ObservationEvent, value: &Value) -> Option<()> {
        match self {
            Self::Mode => event.mode = Some(nonempty_string(value)?),
            Self::Actor => event.actor = typed(value)?,
            Self::Phase => event.phase = Some(nonempty_string(value)?),
            Self::Outcome => event.outcome = Some(typed(value)?),
            Self::Name => event.name = Some(nonempty_string(value)?),
            Self::Text => event.text = Some(nonempty_string(value)?),
            Self::Scope => event.scope = Some(typed(value)?),
            Self::Timestamp => {
                event.timestamp = Some(match value {
                    Value::Number(number) => ObservationTimestamp::Number(number.clone()),
                    _ => ObservationTimestamp::String(nonempty_string(value)?),
                });
            }
            Self::SourceId => event.source_id = Some(identifier(value)?),
            Self::SessionId => event.session_id = Some(identifier(value)?),
            Self::TurnId => event.turn_id = Some(identifier(value)?),
            Self::CallId => event.call_id = Some(identifier(value)?),
            Self::InteractionId => event.interaction_id = Some(identifier(value)?),
            Self::PlanId => event.plan_id = Some(identifier(value)?),
            Self::SwitchControl => return None,
        }
        Some(())
    }
}

fn nonempty_string(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn identifier(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) if number.is_i64() || number.is_u64() => Some(number.to_string()),
        _ => nonempty_string(value),
    }
}

fn typed<T: DeserializeOwned>(value: &Value) -> Option<T> {
    value.as_str()?;
    T::deserialize(value).ok()
}

fn serialized_name(value: impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => name,
        _ => unreachable!("observation names serialize as strings"),
    }
}

impl super::ExtractSpec {
    pub(in crate::adapters) fn primary_positions(
        &self,
        record: &Value,
        round: u32,
        line: u32,
        summary_index: &mut usize,
        output: &mut RoundObservations,
    ) {
        use ObservationActor::{Agent, Harness};
        use ObservationKind::{AssistantMessage, ToolCall, ToolResult};

        let event = |kind, actor| {
            let mut event =
                ObservationEvent::new(round, ObservationSource::Transcript, kind, actor);
            event.line = Some(line);
            event.order = ObservationOrder::Known;
            event
        };
        let add = |output: &mut RoundObservations, event, index| {
            output.events.push(LocatedObservation {
                event,
                summary_index: Some(index),
            });
        };
        let malformed = ObservationGap {
            reason: CoverageGapReason::Malformed,
            line: Some(line),
            block: None,
        };
        match super::select_assistant(self, record) {
            Ok(Some(text)) => {
                let mut message = event(AssistantMessage, Agent);
                message.text = Some(text.to_owned());
                add(output, message, *summary_index);
                *summary_index += 1;
            }
            Ok(None) => {}
            Err(()) => output.add_gap(AssistantMessage, malformed),
        }

        let Some(tools) = &self.tools else { return };
        match super::select_tool(tools, record) {
            Ok(Some(item)) => {
                // The selected record locates the item but cannot place a separate call start.
                let mut call = event(ToolCall, Agent);
                call.order = ObservationOrder::Unknown;
                call.name = Some(item.name.to_owned());
                add(output, call, *summary_index);
                if item.result.is_some() {
                    let mut result = event(ToolResult, Harness);
                    result.name = Some(item.name.to_owned());
                    add(output, result, *summary_index);
                }
                *summary_index += 1;
                output.add_gap(
                    ToolCall,
                    ObservationGap {
                        reason: CoverageGapReason::Uncorrelated,
                        line: None,
                        block: None,
                    },
                );
            }
            Ok(None) => {}
            Err(()) => {
                output.add_gap(ToolCall, malformed);
                if !tools.result_coalesce.is_empty() {
                    output.add_gap(ToolResult, malformed);
                }
            }
        }
    }
}
