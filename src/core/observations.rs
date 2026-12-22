//! Ordered evidence from a run and the coverage of each captured signal.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Number;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observations {
    pub reader: ObservationReaderInfo,
    pub events: Vec<ObservationEvent>,
    pub rounds: Vec<ObservationRound>,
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
