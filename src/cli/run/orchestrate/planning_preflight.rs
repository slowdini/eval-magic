//! Check selected planning assertions before staging, using the launch
//! descriptor that dispatch will freeze.

use std::collections::BTreeSet;

use serde_json::Value;

use super::{RunError, RunOptions};
use crate::adapters::capture_capabilities::{CaptureCapabilities, CaptureSupport, serialized_name};
use crate::adapters::descriptor::HarnessDescriptor;
use crate::adapters::registry::harness_info;
use crate::core::{
    Assertion, Eval, ObservationKind, RunContext, SwitchControl, TranscriptExpectation,
};

pub(super) struct PreparedCapture {
    pub frozen: Value,
    pub capabilities: CaptureCapabilities,
    selector_gaps: BTreeSet<ObservationKind>,
}

impl PreparedCapture {
    pub(super) fn resolve(ctx: &RunContext, opts: &RunOptions<'_>) -> Result<Self, RunError> {
        let info = harness_info()
            .find(|info| info.label == ctx.harness.name())
            .expect("the selected harness is registered");
        let mut frozen = info.value.clone();
        if opts.codex_git_writes {
            super::super::codex_git::configure_agents(&mut frozen);
        }
        let mut effective: HarnessDescriptor = serde_json::from_value(frozen.clone())?;
        effective.dispatch.env.clone_from(&opts.agent_env);
        let capabilities = CaptureCapabilities::resolve_effective(&info, &effective);
        let selector_gaps = effective
            .transcript
            .iter()
            .flat_map(|transcript| transcript.planning_selector_gaps())
            .collect();
        Ok(Self {
            frozen,
            capabilities,
            selector_gaps,
        })
    }
}

pub(super) fn planning_preflight(
    evals: &[Eval],
    capture: &PreparedCapture,
    label: &str,
) -> Result<Vec<String>, RunError> {
    let mut warnings = Vec::new();
    for eval in evals {
        let may_resume = eval.plan_mode.implements_the_plan()
            || eval.responder.is_some()
            || eval.turns.as_ref().is_some_and(|turns| !turns.is_empty());
        for assertion in eval.assertions.iter().flatten() {
            let Assertion::PlanningCheck(check) = assertion else {
                continue;
            };
            let absence = check.expect == Some(TranscriptExpectation::Absent);
            let mut possible = false;
            let mut missing = false;
            let mut issues = Vec::new();
            for resumed in std::iter::once(false).chain(may_resume.then_some(true)) {
                let phase = if resumed { "resume" } else { "initial" };
                let launch = capture.capabilities.for_phase(resumed);
                for route in &check.any_of {
                    let required = route.requirements();
                    let signals: Vec<_> = required
                        .signals
                        .iter()
                        .map(|kind| {
                            let signal = launch.signals.get(kind);
                            let support = if capture.selector_gaps.contains(kind)
                                || signal.is_some_and(|signal| {
                                    signal.source == "runner plan record"
                                        && match kind {
                                            ObservationKind::PlanApproved => {
                                                !eval.plan_mode.implements_the_plan()
                                            }
                                            _ => !eval.plan_mode.starts_in_plan_mode(),
                                        }
                                }) {
                                CaptureSupport::Unavailable
                            } else {
                                signal.map_or(CaptureSupport::Unknown, |signal| signal.support)
                            };
                            (*kind, support)
                        })
                        .collect();
                    let unavailable = |(_, support): &(ObservationKind, CaptureSupport)| {
                        matches!(
                            support,
                            CaptureSupport::Unavailable | CaptureSupport::TextOnly
                        )
                    };
                    let lacks_coverage = if absence {
                        signals.iter().any(unavailable)
                    } else {
                        signals.iter().all(unavailable)
                    };
                    let reason = if required.requires_agent_switch
                        && launch.subject_switch == SwitchControl::UserOnly
                    {
                        "is excluded because the user controls switching"
                    } else if lacks_coverage {
                        missing = true;
                        if signals
                            .iter()
                            .any(|(kind, _)| capture.selector_gaps.contains(kind))
                        {
                            "is unavailable because the flat mapping lacks planning attribution selectors"
                        } else {
                            "is unavailable for this launch"
                        }
                    } else {
                        possible = true;
                        if signals
                            .iter()
                            .any(|(_, support)| *support == CaptureSupport::Unknown)
                        {
                            "has unknown capture support"
                        } else if required.requires_agent_switch
                            && launch.subject_switch == SwitchControl::Unknown
                        {
                            "has unknown eligibility because switch control is unknown"
                        } else {
                            continue;
                        }
                    };
                    let kinds = signals
                        .iter()
                        .map(|(kind, _)| serialized_name(*kind))
                        .collect::<Vec<_>>()
                        .join(", ");
                    issues.push(format!(
                        "eval '{}', planning_check '{}', {phase}: {kinds} ({}) {reason}. Choose a supported route or inspect eval-magic harness capabilities {label}.",
                        eval.id, check.id, required.outcome,
                    ));
                }
            }
            if (absence && missing) || (!absence && !possible) {
                return Err(RunError::msg(issues.join("\n")));
            }
            warnings.extend(issues);
        }
    }
    Ok(warnings)
}
