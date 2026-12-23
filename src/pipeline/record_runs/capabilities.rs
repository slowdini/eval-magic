//! Compare prepared capabilities with attributable evidence for each launch.

use std::collections::BTreeSet;
use std::path::Path;

use crate::adapters::capture_capabilities::{
    CaptureCapabilities, LaunchCapabilities, serialized_name,
};
use crate::adapters::observations::{
    HostAbortSource, HostPermissionAbort, ObservationSupport, RoundLaunchFacts,
};
use crate::core::capture_attempt::CaptureTask;
use crate::core::{
    CoverageGapReason, ObservationEvent, ObservationKind, ObservationOutcome, ObservationRound,
    ObservationSource, Observations, SignalCoverageStatus, SwitchControl,
};

use super::observations::ObservationCapture;
use super::partial::{SelectedObservations, read_run, select_observations};

pub(super) fn annotate(
    expected: Option<&CaptureCapabilities>,
    observed: &mut ObservationCapture,
    active: &ObservationSupport,
    task: &CaptureTask,
) -> Vec<String> {
    let mut abort_warnings = Vec::new();
    for round in &mut observed.rounds {
        let facts = observed
            .launch_facts
            .iter()
            .find_map(|(number, facts)| (*number == round.round).then_some(facts));
        let events = || {
            observed
                .events
                .iter()
                .filter(|event| event.round == round.round)
        };
        let observed_agent_switch = events().any(|event| {
            event.kind == ObservationKind::ModeChange
                && matches!(
                    event.outcome,
                    None | Some(ObservationOutcome::Succeeded | ObservationOutcome::Completed)
                )
                && matches!(event.mode.as_deref(), Some("plan" | "act"))
                && crate::core::observations::agent_mode_change(event, &observed.events)
                    == Some(true)
        });
        let runtime = match (round.switch_control, observed_agent_switch) {
            (Some(SwitchControl::UserOnly), true) => Some(SwitchControl::Unknown),
            (_, true) => Some(SwitchControl::Agent),
            (control, false) => control,
        };
        let Some(expected) = expected.map(|expected| expected.for_phase(round.round > 1)) else {
            round.switch_control = runtime;
            continue;
        };
        let mut differences = BTreeSet::new();
        let abort = facts.and_then(|facts| facts.host_permission_abort);
        if let Some(abort) = abort {
            let difference = host_abort_difference(abort);
            abort_warnings.push(warning(task, round.round, &difference));
            differences.insert(difference);
        }
        let conflicting_roster = compare_roster(expected, facts, &mut differences);
        compare_mode(events(), &mut differences);
        compare_coverage(expected, round, active, &mut differences);
        round.switch_control = Some(match (runtime, expected.subject_switch) {
            (Some(actual), expected)
                if expected != SwitchControl::Unknown && actual != expected =>
            {
                SwitchControl::Unknown
            }
            (Some(actual), _) => actual,
            (None, _) if conflicting_roster || abort.is_some() => SwitchControl::Unknown,
            (None, expected) => expected,
        });
        round.capability_differences = differences.into_iter().collect();
    }
    abort_warnings
}

fn compare_roster(
    expected: &LaunchCapabilities,
    facts: Option<&RoundLaunchFacts>,
    differences: &mut BTreeSet<String>,
) -> bool {
    let Some(expected) = &expected.claude_roster else {
        return false;
    };
    let Some(inventory) = facts.and_then(|facts| facts.tool_inventory.as_ref()) else {
        return false;
    };
    let mut conflict = false;
    let mut compare = |tool: &str, offered: bool| {
        let seen = inventory.tools.contains(tool);
        if seen != offered && (seen || inventory.complete) {
            conflict = true;
            let expected = if offered { "offered" } else { "absent" };
            let actual = if seen { "offered" } else { "missing" };
            differences.insert(format!(
                "{tool} expected {expected}, observed {actual} (init line {})",
                inventory.line
            ));
        }
    };
    compare("EnterPlanMode", expected.enter_plan_mode_offered);
    for tool in &expected.offered_tools {
        compare(tool, true);
    }
    for tool in &expected.excluded_tools {
        compare(tool, false);
    }
    conflict
}

fn compare_mode<'a>(
    events: impl Iterator<Item = &'a ObservationEvent> + Clone,
    differences: &mut BTreeSet<String>,
) {
    let requested = events.clone().find(|event| {
        event.source == ObservationSource::Runner && event.kind == ObservationKind::UserMessage
    });
    let reported = events.filter(|event| {
        event.source == ObservationSource::Transcript && event.kind == ObservationKind::InitialMode
    });
    let mut unique = reported.filter_map(|event| {
        let mode = event.mode.as_deref()?;
        matches!(mode, "plan" | "act").then_some((mode, event.line, event.block))
    });
    if let (Some(requested), Some((actual, line, block))) = (requested, unique.next())
        && unique.all(|(mode, _, _)| mode == actual)
    {
        let expected = requested.mode.as_deref().unwrap_or("act");
        if expected != actual {
            let source = position("transcript", line, block);
            differences.insert(format!(
                "initial_mode expected {expected}, observed {actual} ({source})"
            ));
        }
    }
}

fn compare_coverage(
    expected: &LaunchCapabilities,
    observed: &ObservationRound,
    active: &ObservationSupport,
    differences: &mut BTreeSet<String>,
) {
    for (&kind, signal) in &expected.signals {
        if !signal.transcript {
            continue;
        }
        let name = serialized_name(kind);
        if !active.kinds.contains(&kind) {
            differences.insert(format!(
                "{name} expected direct, observed unsupported (current reader)"
            ));
        } else if let Some(coverage) = observed.coverage.get(&kind)
            && let SignalCoverageStatus::Gap { reason } = coverage.status
        {
            if kind == ObservationKind::ToolCall
                && reason == CoverageGapReason::Uncorrelated
                && signal.source == "transcript.extract.tools"
                && !active.owners.contains_key(&kind)
            {
                continue;
            }
            let reason = serialized_name(reason);
            let source = position("transcript", coverage.from_line, coverage.from_block);
            differences.insert(format!(
                "{name} expected direct, observed {reason} coverage ({source})"
            ));
        }
    }
}

fn host_abort_difference(abort: HostPermissionAbort) -> String {
    let origin = match abort.source {
        HostAbortSource::Transcript => "transcript",
        HostAbortSource::Stderr => "stderr",
    };
    let source = position(origin, Some(abort.line), abort.block);
    format!("permission request expected none, observed host abort ({source})")
}

fn position(source: &str, line: Option<u32>, block: Option<u32>) -> String {
    match (line, block) {
        (Some(line), Some(block)) => format!("{source} line {line} block {block}"),
        (Some(line), None) => format!("{source} line {line}"),
        _ => source.to_owned(),
    }
}

pub(crate) fn warnings(task: &CaptureTask, observations: &Observations) -> Vec<String> {
    observations
        .rounds
        .iter()
        .flat_map(|round| {
            round
                .capability_differences
                .iter()
                .map(|difference| warning(task, round.round, difference))
        })
        .collect()
}

pub(crate) fn slot_warnings(cell: &Path, task: &CaptureTask) -> Vec<String> {
    let run = read_run(&cell.join("run.json")).ok();
    let observed = match select_observations(cell, run.as_ref()).ok() {
        Some(SelectedObservations::Full(run))
            if task == &CaptureTask::new(&run.eval_id, &run.condition, run.run_index) =>
        {
            run.observations
                .as_ref()
                .map(|observed| warnings(task, observed))
        }
        Some(SelectedObservations::Partial(partial)) if task == &partial.task => {
            Some(warnings(task, &partial.observations))
        }
        _ => None,
    };
    observed.unwrap_or_default()
}

fn warning(task: &CaptureTask, round: u32, difference: &str) -> String {
    let run = task
        .run_index
        .map(|run| format!("/run-{run}"))
        .unwrap_or_default();
    let phase = if round == 1 { "initial" } else { "resume" };
    format!(
        "{}/{}{run} round {round} {phase}: {difference}",
        task.eval_id, task.condition
    )
}
