//! Plan-mode runs that ended before their plan was approved, rolled up for the validity warnings.
//!
//! Most such runs never attempted their task. The exception is an eval whose `interaction` policy
//! refuses every plan: stopping there is what it measures, and the threat is a run that went on.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::core::{
    ConversationEvent, ConversationRecord, ConversationStopReason, InteractionPolicy, PlanPolicy,
    SessionMode,
};

/// The fields of `dispatch.json` that name each eval's policy.
#[derive(Deserialize)]
struct Dispatch {
    tasks: Vec<DispatchedTask>,
}

#[derive(Deserialize)]
struct DispatchedTask {
    eval_id: String,
    #[serde(default)]
    interaction: Option<InteractionPolicy>,
}

#[derive(Debug, Default)]
struct RefusalSplit {
    stopped: usize,
    implemented: usize,
}

#[derive(Debug, Default)]
pub(super) struct PlanningRollup {
    /// The evals whose policy refuses every plan.
    refusing: HashSet<String>,
    never_implemented: HashMap<String, usize>,
    /// The runs of the refusing evals, by eval and condition.
    refused: BTreeMap<String, HashMap<String, RefusalSplit>>,
}

impl PlanningRollup {
    /// A manifest that is missing or cannot be read names no policy.
    pub(super) fn for_iteration(iteration_dir: &Path) -> Self {
        let tasks = fs::read(iteration_dir.join("dispatch.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Dispatch>(&raw).ok())
            .map_or_else(Vec::new, |dispatch| dispatch.tasks);
        let refuses = |task: &DispatchedTask| {
            task.interaction
                .as_ref()
                .is_some_and(|policy| matches!(policy.plan, PlanPolicy::Refuse {}))
        };
        Self {
            refusing: tasks
                .into_iter()
                .filter(refuses)
                .map(|task| task.eval_id)
                .collect(),
            ..Self::default()
        }
    }

    /// Count the run in `run_dir` if it started in plan mode. An unreadable record is the ingest
    /// stage's problem, so it is not counted.
    pub(super) fn record(&mut self, eval_id: &str, condition: &str, run_dir: &Path) {
        let Some(record) = fs::read(run_dir.join("conversation.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice::<ConversationRecord>(&raw).ok())
        else {
            return;
        };
        let started_planning = matches!(
            record.events.first(),
            Some(ConversationEvent::UserMessage {
                mode: Some(SessionMode::Plan),
                ..
            })
        );
        if !started_planning {
            return;
        }
        let implemented = record.plan.is_some();
        let refused = self.refusing.contains(eval_id)
            && record.stop_reason == Some(ConversationStopReason::PlanNotApproved);
        if !implemented && !refused {
            *self
                .never_implemented
                .entry(condition.to_string())
                .or_default() += 1;
        } else if self.refusing.contains(eval_id) {
            let split = self
                .refused
                .entry(eval_id.to_string())
                .or_default()
                .entry(condition.to_string())
                .or_default();
            split.stopped += usize::from(refused);
            split.implemented += usize::from(implemented);
        }
    }

    pub(super) fn validity_warnings(&self, conditions: &[String]) -> Vec<String> {
        let never_implemented = conditions.iter().filter_map(|condition| {
            let count = self.never_implemented.get(condition)?;
            Some(format!(
                "condition '{condition}' had {count} plan-mode run(s) that never reached \
                 implementation — the session ended while still planning, so their gradings are \
                 not comparable with a completed run's."
            ))
        });
        let split = self.refused.iter().filter_map(|(eval_id, by_condition)| {
            let any = |count: fn(&RefusalSplit) -> usize| {
                by_condition.values().any(|split| count(split) > 0)
            };
            if !any(|split| split.stopped) || !any(|split| split.implemented) {
                return None;
            }
            let counts = conditions
                .iter()
                .filter_map(|condition| {
                    let split = by_condition.get(condition)?;
                    Some(format!(
                        "{condition}: {} stopped, {} implemented",
                        split.stopped, split.implemented
                    ))
                })
                .collect::<Vec<_>>()
                .join("; ");
            Some(format!(
                "eval '{eval_id}' refuses every plan, but its `refuse` policy stopped only some \
                 runs ({counts}) — the others ended their planning turn without presenting a \
                 plan in the session, so the runner approved it and they went on. The two groups \
                 did different work, so their gradings are not comparable."
            ))
        });
        never_implemented.chain(split).collect()
    }
}
