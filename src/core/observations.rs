//! Ordered evidence from a run and the coverage of each captured signal.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Number;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observations {
    pub reader: ObservationReaderInfo,
    pub events: Vec<ObservationEvent>,
    pub rounds: Vec<ObservationRound>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_message_round: Option<u32>,
}

/// Provenance of the reader that produced the observations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationReaderInfo {
    pub harness: String,
    pub version: String,
    pub effective_digest: String,
    pub events_filename: String,
    pub primary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prepared_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observation_reader: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mapping_digest: Option<String>,
}

/// An observed fact. A round and line are one-based. A block and conversation ordinal
/// are zero-based. A tool call and its result may share a conversation ordinal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObservationEvent {
    pub round: u32,
    pub source: ObservationSource,
    pub order: ObservationOrder,
    pub kind: ObservationKind,
    pub actor: ObservationActor,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initiator: Option<ObservationActor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_ordinal: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interaction_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<ObservationTimestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<ObservationScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<ObservationOutcome>,
}

impl ObservationEvent {
    pub fn new(
        round: u32,
        source: ObservationSource,
        kind: ObservationKind,
        actor: ObservationActor,
    ) -> Self {
        Self {
            round,
            source,
            order: ObservationOrder::Unknown,
            kind,
            actor,
            initiator: None,
            line: None,
            block: None,
            conversation_ordinal: None,
            source_id: None,
            session_id: None,
            turn_id: None,
            call_id: None,
            interaction_id: None,
            plan_id: None,
            artifact_path: None,
            timestamp: None,
            phase: None,
            mode: None,
            name: None,
            text: None,
            scope: None,
            outcome: None,
        }
    }

    /// Strict precedence between observations. A round number bounds local uncertainty
    /// to that round. Within a round, only shared physical positions or the runner's
    /// opening turn (or its linked runner approval) before a positioned transcript event
    /// provide an ordering.
    pub fn relative_order(&self, other: &Self) -> Option<Ordering> {
        let strict = |order| (order != Ordering::Equal).then_some(order);
        if self.round != other.round {
            return strict(self.round.cmp(&other.round));
        }
        if self.order != ObservationOrder::Known || other.order != ObservationOrder::Known {
            return None;
        }
        let opens_round = |event: &Self| {
            event.source == ObservationSource::Runner
                && match event.kind {
                    ObservationKind::UserMessage => true,
                    ObservationKind::PlanApproved => {
                        event.actor == ObservationActor::Runner
                            && event.initiator == Some(ObservationActor::Runner)
                            && event.conversation_ordinal.is_some()
                    }
                    _ => false,
                }
        };
        let positioned_transcript =
            |event: &Self| event.source == ObservationSource::Transcript && event.line.is_some();
        if opens_round(self) && positioned_transcript(other) {
            return Some(Ordering::Less);
        }
        if opens_round(other) && positioned_transcript(self) {
            return Some(Ordering::Greater);
        }
        if self.source != other.source {
            return None;
        }
        match self.line?.cmp(&other.line?) {
            Ordering::Equal => strict(self.block?.cmp(&other.block?)),
            order => Some(order),
        }
    }
}

/// Attribute a reported mode change to a unique action in its source turn.
pub(crate) fn agent_mode_change(
    change: &ObservationEvent,
    events: &[ObservationEvent],
) -> Option<bool> {
    use ObservationActor::{Agent, Responder, Runner, User};
    use ObservationKind::{TransitionAttempt, TransitionOutcome};
    use ObservationOutcome::{Denied, Failed, Rejected};

    if matches!(change.initiator, Some(User | Runner | Responder)) {
        return Some(false);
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
    if change.initiator == Some(Agent) {
        return Some(true);
    }
    let mut attempts = events
        .iter()
        .filter(|event| related(event) && event.kind == TransitionAttempt);
    let attempt = attempts.next().filter(|_| attempts.next().is_none())?;
    if attempt.relative_order(change) != Some(Ordering::Less) || attempt.mode != change.mode {
        return None;
    }
    match attempt.initiator.unwrap_or(attempt.actor) {
        Agent => Some(true),
        User | Runner | Responder => Some(false),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ObservationTimestamp {
    String(String),
    Number(Number),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationSource {
    Runner,
    Transcript,
    Supplement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationOrder {
    Known,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationKind {
    UserMessage,
    AssistantMessage,
    ToolCall,
    ToolResult,
    InitialMode,
    TransitionAttempt,
    TransitionOutcome,
    ModeChange,
    Question,
    Acknowledgment,
    Reply,
    Wait,
    PlanDraft,
    PlanRevision,
    PlanPresented,
    PlanApproved,
    ProjectChange,
    TurnEnd,
}

impl ObservationKind {
    pub const ALL: &[Self] = &[
        Self::UserMessage,
        Self::AssistantMessage,
        Self::ToolCall,
        Self::ToolResult,
        Self::InitialMode,
        Self::TransitionAttempt,
        Self::TransitionOutcome,
        Self::ModeChange,
        Self::Question,
        Self::Acknowledgment,
        Self::Reply,
        Self::Wait,
        Self::PlanDraft,
        Self::PlanRevision,
        Self::PlanPresented,
        Self::PlanApproved,
        Self::ProjectChange,
        Self::TurnEnd,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationActor {
    Agent,
    Harness,
    User,
    Runner,
    Responder,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationScope {
    Project,
    Plan,
    Other,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationOutcome {
    Succeeded,
    Failed,
    Denied,
    Unknown,
    Approved,
    Rejected,
    Completed,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationRound {
    pub round: u32,
    /// A missing kind has unknown coverage.
    pub coverage: BTreeMap<ObservationKind, SignalCoverage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub switch_control: Option<SwitchControl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capability_differences: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchControl {
    Agent,
    UserOnly,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalCoverage {
    #[serde(flatten)]
    pub status: SignalCoverageStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<ObservationSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_block: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SignalCoverageStatus {
    Complete,
    Unsupported,
    Gap { reason: CoverageGapReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageGapReason {
    Missing,
    Malformed,
    Interrupted,
    Uncorrelated,
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use serde_json::json;

    use super::*;

    #[test]
    fn tied_and_cross_source_events_do_not_imply_order() {
        let base: ObservationEvent = serde_json::from_value(json!({
            "round": 1, "line": 2, "block": 0, "source": "transcript",
            "order": "known", "kind": "tool_call", "actor": "agent"
        }))
        .unwrap();
        let mut other = base.clone();
        other.conversation_ordinal = Some(1);
        assert_eq!(base.relative_order(&other), None);
        other.block = None;
        assert_eq!(base.relative_order(&other), None);
        other.block = Some(1);
        assert_eq!(base.relative_order(&other), Some(Ordering::Less));
        other.source = ObservationSource::Supplement;
        assert_eq!(base.relative_order(&other), None);
        other.source = ObservationSource::Transcript;
        other.line = Some(3);
        other.block = None;
        assert_eq!(base.relative_order(&other), Some(Ordering::Less));

        let mut opening = base.clone();
        opening.source = ObservationSource::Runner;
        opening.kind = ObservationKind::UserMessage;
        opening.line = None;
        assert_eq!(opening.relative_order(&other), Some(Ordering::Less));
        assert_eq!(other.relative_order(&opening), Some(Ordering::Greater));

        let mut approval = opening.clone();
        approval.kind = ObservationKind::PlanApproved;
        approval.actor = ObservationActor::Runner;
        approval.initiator = Some(ObservationActor::Runner);
        approval.conversation_ordinal = Some(3);
        assert_eq!(approval.relative_order(&other), Some(Ordering::Less));
        approval.conversation_ordinal = None;
        assert_eq!(approval.relative_order(&other), None);
        approval.kind = ObservationKind::PlanPresented;
        assert_eq!(approval.relative_order(&other), None);
        other.line = None;
        assert_eq!(opening.relative_order(&other), None);
        other.order = ObservationOrder::Unknown;
        assert_eq!(base.relative_order(&other), None);
        other.round = 2;
        assert_eq!(base.relative_order(&other), Some(Ordering::Less));
    }
}
