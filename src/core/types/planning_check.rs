//! Authored planning outcomes and the signals needed to observe them.

use serde::{Deserialize, Serialize};

use super::TranscriptExpectation;
use crate::core::ObservationKind;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssertionPlanningCheck {
    pub id: String,
    pub any_of: Vec<PlanningRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<TranscriptExpectation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanningRoute {
    AgentAttempted {},
    AgentEntered {},
    DraftWritten {},
    PlanPresented {},
    PlanApproved {},
}

pub struct RouteRequirements {
    pub outcome: &'static str,
    /// Any of these signals may witness the outcome. Proving absence requires all of them.
    pub signals: &'static [ObservationKind],
    pub requires_agent_switch: bool,
}

impl PlanningRoute {
    pub fn requirements(&self) -> RouteRequirements {
        use ObservationKind::*;
        let (outcome, signals, requires_agent_switch) = match self {
            Self::AgentAttempted {} => ("agent_attempted", &[TransitionAttempt][..], false),
            Self::AgentEntered {} => ("agent_entered", &[ModeChange][..], true),
            Self::DraftWritten {} => ("draft_written", &[PlanDraft, PlanRevision][..], false),
            Self::PlanPresented {} => ("plan_presented", &[PlanPresented][..], false),
            Self::PlanApproved {} => ("plan_approved", &[PlanApproved][..], false),
        };
        RouteRequirements {
            outcome,
            signals,
            requires_agent_switch,
        }
    }
}
