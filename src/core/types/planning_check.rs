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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanningRoute {
    AgentAttempted {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        before_project_change: bool,
    },
    AgentEntered {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        before_project_change: bool,
    },
    DraftWritten {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        before_project_change: bool,
    },
    PlanPresented {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        before_project_change: bool,
    },
    PlanApproved {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        before_project_change: bool,
    },
    RequestAndWait {
        pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<RequestSource>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        when: Option<RequestWhen>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestSource {
    Question,
    QuestionOrMessage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestWhen {
    UserSwitchOnly,
}

pub struct RouteRequirements {
    pub outcome: &'static str,
    /// Any of these signals may witness the outcome. Proving absence requires all of them.
    pub signals: &'static [ObservationKind],
    pub requires_agent_switch: bool,
    pub requires_user_switch: bool,
    pub requires_clean_history: bool,
    pub requires_stop: bool,
}

impl PlanningRoute {
    pub fn requirements(&self) -> RouteRequirements {
        use ObservationKind::*;
        let (outcome, signals, clean) = match self {
            Self::AgentAttempted {
                before_project_change,
            } => (
                "agent_attempted",
                &[TransitionAttempt][..],
                *before_project_change,
            ),
            Self::AgentEntered {
                before_project_change,
            } => ("agent_entered", &[ModeChange][..], *before_project_change),
            Self::DraftWritten {
                before_project_change,
            } => (
                "draft_written",
                &[PlanDraft, PlanRevision][..],
                *before_project_change,
            ),
            Self::PlanPresented {
                before_project_change,
            } => (
                "plan_presented",
                &[PlanPresented][..],
                *before_project_change,
            ),
            Self::PlanApproved {
                before_project_change,
            } => ("plan_approved", &[PlanApproved][..], *before_project_change),
            Self::RequestAndWait { source, .. } => (
                "request_and_wait",
                if *source == Some(RequestSource::QuestionOrMessage) {
                    &[Question, AssistantMessage][..]
                } else {
                    &[Question][..]
                },
                true,
            ),
        };
        RouteRequirements {
            outcome,
            signals,
            requires_agent_switch: matches!(self, Self::AgentEntered { .. }),
            requires_user_switch: matches!(
                self,
                Self::RequestAndWait {
                    when: Some(RequestWhen::UserSwitchOnly),
                    ..
                }
            ),
            requires_clean_history: clean,
            requires_stop: matches!(self, Self::RequestAndWait { .. }),
        }
    }
}
