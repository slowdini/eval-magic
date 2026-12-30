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
    /// Why this launch cannot run interactive evals. `None` when it can.
    pub interaction_gap: Option<String>,
}

impl PreparedCapture {
    /// `interactive` is whether a selected eval has an `interaction` setting.
    pub(super) fn resolve(
        ctx: &RunContext,
        opts: &RunOptions<'_>,
        interactive: bool,
    ) -> Result<Self, RunError> {
        let info = harness_info()
            .find(|info| info.label == ctx.harness.name())
            .expect("the selected harness is registered");
        let mut frozen = info.value.clone();
        if opts.codex_git_writes {
            super::super::codex_git::configure_agents(&mut frozen);
        }
        let mut effective: HarnessDescriptor = serde_json::from_value(frozen.clone())?;
        effective.dispatch.env.clone_from(&opts.agent_env);
        let capabilities = if opts.codex_git_writes {
            CaptureCapabilities::private_codex(&effective)
        } else {
            let ordinary = CaptureCapabilities::resolve_effective(&info, &effective);
            if interactive {
                ordinary
            } else {
                ordinary.without_interactive()
            }
        };
        let selector_gaps = effective
            .transcript
            .iter()
            .flat_map(|transcript| transcript.planning_selector_gaps())
            .collect();
        Ok(Self {
            frozen,
            capabilities,
            selector_gaps,
            interaction_gap: effective.interaction_support().err(),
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
        let scripted_plan = eval.has_scripted_plan();
        let may_resume = eval.plan_mode.implements_the_plan()
            || eval.responder.is_some()
            || eval.turns.as_ref().is_some_and(|turns| !turns.is_empty());
        let launches = capture
            .capabilities
            .for_task(eval.interaction.is_some())
            .expect("an interactive eval is refused where no host can answer it");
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
                let launch = launches.for_phase(resumed);
                for route in &check.any_of {
                    let required = route.requirements();
                    use ObservationKind::{ProjectChange, Reply, TurnEnd};
                    let support = |kind: ObservationKind| {
                        let signal = launch.signals.get(&kind);
                        if capture.selector_gaps.contains(&kind)
                            || signal.is_some_and(|signal| match (signal.source.as_str(), kind) {
                                (
                                    "runner plan record" | "codex-app-server",
                                    ObservationKind::PlanApproved,
                                ) => !scripted_plan && !eval.plan_mode.implements_the_plan(),
                                (
                                    "runner plan record" | "codex-app-server",
                                    ObservationKind::PlanPresented,
                                ) => !scripted_plan && !eval.plan_mode.starts_in_plan_mode(),
                                _ => false,
                            })
                        {
                            CaptureSupport::Unavailable
                        } else {
                            signal.map_or(CaptureSupport::Unknown, |signal| signal.support)
                        }
                    };
                    let unavailable = |kind| {
                        matches!(
                            support(kind),
                            CaptureSupport::Unavailable | CaptureSupport::TextOnly
                        )
                    };
                    let lacks_source = if absence {
                        required.signals.iter().copied().any(unavailable)
                    } else {
                        required.signals.iter().copied().all(unavailable)
                    };
                    let lacks_prefix =
                        required.requires_clean_history && unavailable(ProjectChange);
                    let lacks_stop =
                        required.requires_stop && [Reply, TurnEnd].into_iter().all(unavailable);
                    let signals: Vec<_> = required
                        .signals
                        .iter()
                        .copied()
                        .chain(required.requires_clean_history.then_some(ProjectChange))
                        .chain(
                            [Reply, TurnEnd]
                                .into_iter()
                                .filter(|_| required.requires_stop),
                        )
                        .collect();
                    let reason = if required.requires_agent_switch
                        && launch.subject_switch == SwitchControl::UserOnly
                    {
                        "is excluded because the user controls switching"
                    } else if required.requires_user_switch
                        && launch.subject_switch == SwitchControl::Agent
                    {
                        "is excluded because the agent controls switching"
                    } else if lacks_source || lacks_prefix || lacks_stop {
                        missing = true;
                        if signals
                            .iter()
                            .any(|kind| capture.selector_gaps.contains(kind))
                        {
                            "is unavailable because the flat mapping lacks planning attribution selectors"
                        } else {
                            "is unavailable for this launch"
                        }
                    } else {
                        possible = true;
                        if signals
                            .iter()
                            .any(|&kind| support(kind) == CaptureSupport::Unknown)
                        {
                            "has unknown capture support"
                        } else if (required.requires_agent_switch || required.requires_user_switch)
                            && launch.subject_switch == SwitchControl::Unknown
                        {
                            "has unknown eligibility because switch control is unknown"
                        } else {
                            continue;
                        }
                    };
                    let kinds = signals
                        .iter()
                        .map(|&kind| serialized_name(kind))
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
