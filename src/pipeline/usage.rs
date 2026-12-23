//! Totals of the tokens and cost an iteration's dispatches reported, by role.
//!
//! [`collect_run_usage`] reads one run slot: the eval agent's `timing.json`, and the captured
//! event logs of every judge (`judge-responses/<verdict>/`) and responder (each directory in
//! `responder/`) dispatch. `aggregate` merges the slots of a condition into [`ConditionUsage`]. Collection
//! never fails and never prints: a log that is missing, unreadable or unparseable is a dispatch
//! that reported no usage, counted as `unreported` so a total can say it undercounts.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::adapters::HarnessAdapter;
use crate::core::{DispatchRole, TimingRecord, UsageTotals};

/// The usage one role's dispatches reported, summed.
///
/// A figure no dispatch reported is `None`, never zero.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RoleUsage {
    /// Dispatches counted for the role.
    pub dispatches: usize,
    /// Of those, dispatches with neither a token breakdown nor a token total.
    pub unreported: usize,
    /// Sum of the harness-normalized token totals the dispatches reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<i64>,
    /// Sums of the reported breakdown figures and cost.
    #[serde(flatten)]
    pub usage: UsageTotals,
}

impl RoleUsage {
    /// Count one dispatch with whatever it reported. An empty breakdown counts as absent; a
    /// dispatch with neither it nor a token total is `unreported` and adds no figure.
    fn record(&mut self, total_tokens: Option<i64>, usage: Option<&UsageTotals>) {
        self.dispatches += 1;
        let usage = usage.filter(|usage| !usage.is_empty());
        if total_tokens.is_none() && usage.is_none() {
            self.unreported += 1;
            return;
        }
        if let Some(tokens) = total_tokens {
            self.total_tokens = Some(self.total_tokens.unwrap_or(0).saturating_add(tokens));
        }
        if let Some(usage) = usage {
            self.usage.add(usage);
        }
    }

    /// Fold another role total into this one: counts add, and each figure adds with a figure
    /// only one side reported kept and one neither reported left absent.
    pub fn merge(&mut self, other: &RoleUsage) {
        self.dispatches += other.dispatches;
        self.unreported += other.unreported;
        self.total_tokens = match (self.total_tokens, other.total_tokens) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            (a, b) => a.or(b),
        };
        self.usage.add(&other.usage);
    }
}

/// Usage by role for one run slot. A role is present only when it has at least one dispatch.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RunUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<RoleUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge: Option<RoleUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub responder: Option<RoleUsage>,
}

/// A condition's usage is the merge of its runs' usage and has the same shape.
pub type ConditionUsage = RunUsage;

impl RunUsage {
    /// Whether no role has a dispatch.
    pub fn is_empty(&self) -> bool {
        self.agent.is_none() && self.judge.is_none() && self.responder.is_none()
    }

    /// The usage of one role, when it has any dispatch.
    pub fn role(&self, role: DispatchRole) -> Option<&RoleUsage> {
        match role {
            DispatchRole::Agent => self.agent.as_ref(),
            DispatchRole::Judge => self.judge.as_ref(),
            DispatchRole::Responder => self.responder.as_ref(),
        }
    }

    /// Fold another run's usage into this one, role by role.
    pub fn merge(&mut self, other: &RunUsage) {
        merge_role(&mut self.agent, &other.agent);
        merge_role(&mut self.judge, &other.judge);
        merge_role(&mut self.responder, &other.responder);
    }

    /// One warning, in agent, judge, responder order, for each role with a dispatch that reported
    /// no usage, saying that the condition's totals undercount. Operational, not a threat to the
    /// comparison, so it is printed with the stage's other warnings and never stored in an
    /// artifact.
    pub fn unreported_warnings(&self, condition: &str) -> Vec<String> {
        [
            DispatchRole::Agent,
            DispatchRole::Judge,
            DispatchRole::Responder,
        ]
        .into_iter()
        .filter_map(|role| {
            let usage = self.role(role).filter(|usage| usage.unreported > 0)?;
            Some(format!(
                "condition '{condition}': {} of {} {} dispatch(es) reported no usage; usage \
                 totals undercount",
                usage.unreported,
                usage.dispatches,
                role.label()
            ))
        })
        .collect()
    }

    /// Every role's cost limited to six decimal places, so float summation noise never reaches an
    /// artifact. Applied once, to a finished total.
    pub fn rounded(mut self) -> RunUsage {
        for role in [&mut self.agent, &mut self.judge, &mut self.responder]
            .into_iter()
            .flatten()
        {
            role.usage.cost_usd = role.usage.cost_usd.map(round6);
        }
        self
    }
}

fn merge_role(total: &mut Option<RoleUsage>, other: &Option<RoleUsage>) {
    match (total.as_mut(), other) {
        (Some(total), Some(other)) => total.merge(other),
        (None, Some(other)) => *total = Some(other.clone()),
        (_, None) => {}
    }
}

fn round6(value: f64) -> f64 {
    (value * 1e6).round() / 1e6
}

/// The usage every dispatch of one run slot reported.
///
/// The eval agent is one dispatch when `<slot>/timing.json` exists, whatever number of rounds the
/// run took; a slot without that file counts no agent dispatch. Each immediate subdirectory of
/// `<slot>/judge-responses/` is one judge dispatch and each of `<slot>/responder/` one responder
/// dispatch, read from the events log the harness `adapter` names. Without an adapter the judge
/// and responder roles are skipped. A slot without `timing.json` or captures, such as a cell
/// directory, yields an empty result.
pub fn collect_run_usage(slot_dir: &Path, adapter: Option<&dyn HarnessAdapter>) -> RunUsage {
    RunUsage {
        agent: agent_usage(&slot_dir.join("timing.json")),
        judge: adapter.and_then(|adapter| {
            role_from_captures(&capture_dirs(&slot_dir.join("judge-responses")), adapter)
        }),
        responder: adapter.and_then(|adapter| {
            role_from_captures(&capture_dirs(&slot_dir.join("responder")), adapter)
        }),
    }
}

/// One agent dispatch from a run's `timing.json`; `None` when the file does not exist.
fn agent_usage(timing_path: &Path) -> Option<RoleUsage> {
    if !timing_path.exists() {
        return None;
    }
    let timing = fs::read_to_string(timing_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<TimingRecord>(&raw).ok());
    let mut role = RoleUsage::default();
    match timing {
        Some(timing) => role.record(timing.total_tokens.flatten(), timing.usage.as_ref()),
        None => role.record(None, None),
    }
    Some(role)
}

/// The immediate subdirectories of `parent`, sorted by name; empty when it cannot be read.
fn capture_dirs(parent: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    dirs
}

/// One dispatch per capture directory; `None` when there are none.
fn role_from_captures(dirs: &[PathBuf], adapter: &dyn HarnessAdapter) -> Option<RoleUsage> {
    if dirs.is_empty() {
        return None;
    }
    let events_filename = adapter.cli_events_filename();
    let mut role = RoleUsage::default();
    for dir in dirs {
        let summary = events_filename
            .as_ref()
            .and_then(|filename| adapter.parse_cli_events_full(&dir.join(filename)).ok());
        match summary {
            Some(summary) => role.record(summary.total_tokens, summary.usage.as_ref()),
            None => role.record(None, None),
        }
    }
    Some(role)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::adapter_for;
    use crate::core::Harness;
    use serde_json::json;
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    fn claude() -> &'static dyn HarnessAdapter {
        adapter_for(Harness::resolve("claude-code").unwrap())
    }

    /// Write `<dir>/claude-events.jsonl` with one `result` event: input 10, output 5, cache write 0,
    /// cache read 100 (total 115), and the per-invocation cost when `cost` is given.
    fn write_result(dir: &Path, cost: Option<f64>) {
        fs::create_dir_all(dir).unwrap();
        let mut event = json!({
            "type": "result", "subtype": "success", "is_error": false, "result": "Done",
            "duration_ms": 10,
            "usage": {
                "input_tokens": 10, "output_tokens": 5,
                "cache_creation_input_tokens": 0, "cache_read_input_tokens": 100
            }
        });
        if let Some(cost) = cost {
            event["model_usage_since_last_result"] = json!({"claude-opus-4-8": {"costUSD": cost}});
        }
        fs::write(dir.join("claude-events.jsonl"), format!("{event}\n")).unwrap();
    }

    fn write_timing(slot: &Path, timing: serde_json::Value) {
        fs::write(slot.join("timing.json"), timing.to_string()).unwrap();
    }

    fn dispatches(role: Option<&RoleUsage>) -> (usize, usize) {
        let role = role.expect("role present");
        (role.dispatches, role.unreported)
    }

    #[test]
    fn a_slot_with_no_artifacts_reports_nothing() {
        let slot = TempDir::new().unwrap();
        assert!(collect_run_usage(slot.path(), Some(claude())).is_empty());
    }

    #[test]
    fn a_nonexistent_slot_reports_nothing() {
        let slot = TempDir::new().unwrap();
        let missing = slot.path().join("never-created");
        assert!(collect_run_usage(&missing, Some(claude())).is_empty());
    }

    #[test]
    fn agent_usage_comes_from_timing_json() {
        let slot = TempDir::new().unwrap();
        write_timing(
            slot.path(),
            json!({
                "total_tokens": 125,
                "usage": {
                    "input_tokens": 100, "cache_read_tokens": 5, "output_tokens": 20,
                    "cost_usd": 0.25
                }
            }),
        );

        let usage = collect_run_usage(slot.path(), Some(claude()));

        assert_eq!(
            usage.agent,
            Some(RoleUsage {
                dispatches: 1,
                unreported: 0,
                total_tokens: Some(125),
                usage: UsageTotals {
                    input_tokens: Some(100),
                    cache_write_tokens: None,
                    cache_read_tokens: Some(5),
                    output_tokens: Some(20),
                    cost_usd: Some(0.25),
                },
            })
        );
        assert!(usage.judge.is_none() && usage.responder.is_none());
    }

    #[test]
    fn a_timing_record_without_tokens_or_usage_is_one_unreported_dispatch() {
        let slot = TempDir::new().unwrap();
        write_timing(slot.path(), json!({"duration_ms": 1000}));

        let usage = collect_run_usage(slot.path(), Some(claude()));

        let agent = usage.agent.expect("agent role");
        assert_eq!((agent.dispatches, agent.unreported), (1, 1));
        assert_eq!(agent.total_tokens, None);
        assert!(agent.usage.is_empty());
    }

    #[test]
    fn a_timing_record_whose_tokens_are_unavailable_is_one_unreported_dispatch() {
        let slot = TempDir::new().unwrap();
        write_timing(
            slot.path(),
            json!({"total_tokens": null, "duration_ms": 1000}),
        );

        let usage = collect_run_usage(slot.path(), Some(claude()));

        assert_eq!(dispatches(usage.agent.as_ref()), (1, 1));
    }

    #[test]
    fn an_unparseable_timing_json_is_one_unreported_dispatch() {
        let slot = TempDir::new().unwrap();
        fs::write(slot.path().join("timing.json"), "{not json").unwrap();

        let usage = collect_run_usage(slot.path(), Some(claude()));

        assert_eq!(dispatches(usage.agent.as_ref()), (1, 1));
    }

    #[test]
    fn a_missing_timing_json_counts_no_agent_dispatch() {
        let slot = TempDir::new().unwrap();
        write_result(&slot.path().join("judge-responses/a"), Some(0.25));

        let usage = collect_run_usage(slot.path(), Some(claude()));

        assert!(usage.agent.is_none());
        assert!(usage.judge.is_some());
    }

    #[test]
    fn judge_captures_are_summed_and_only_directories_count() {
        let slot = TempDir::new().unwrap();
        let responses = slot.path().join("judge-responses");
        write_result(&responses.join("a"), Some(0.25));
        fs::create_dir_all(responses.join("b")).unwrap();
        fs::write(responses.join("a.json"), "{}").unwrap();

        let usage = collect_run_usage(slot.path(), Some(claude()));

        assert_eq!(
            usage.judge,
            Some(RoleUsage {
                dispatches: 2,
                unreported: 1,
                total_tokens: Some(115),
                usage: UsageTotals {
                    input_tokens: Some(10),
                    cache_write_tokens: Some(0),
                    cache_read_tokens: Some(100),
                    output_tokens: Some(5),
                    cost_usd: Some(0.25),
                },
            })
        );
    }

    #[test]
    fn responder_captures_are_summed_across_turns() {
        let slot = TempDir::new().unwrap();
        let responder = slot.path().join("responder");
        write_result(&responder.join("turn-1"), Some(0.25));
        write_result(&responder.join("turn-2"), Some(0.5));

        let usage = collect_run_usage(slot.path(), Some(claude()));

        let role = usage.responder.expect("responder role");
        assert_eq!((role.dispatches, role.unreported), (2, 0));
        assert_eq!(role.total_tokens, Some(230));
        assert_eq!(role.usage.cost_usd, Some(0.75));
        assert_eq!(role.usage.cache_read_tokens, Some(200));
    }

    #[test]
    fn a_capture_without_a_reported_cost_leaves_cost_absent() {
        let slot = TempDir::new().unwrap();
        write_result(&slot.path().join("judge-responses/a"), None);

        let usage = collect_run_usage(slot.path(), Some(claude()));

        let role = usage.judge.expect("judge role");
        assert_eq!(role.total_tokens, Some(115));
        assert_eq!(role.usage.input_tokens, Some(10));
        assert!(role.usage.cost_usd.is_none());
    }

    #[test]
    fn a_capture_with_an_unparseable_events_file_is_unreported() {
        let slot = TempDir::new().unwrap();
        let capture = slot.path().join("judge-responses/a");
        fs::create_dir_all(&capture).unwrap();
        fs::write(capture.join("claude-events.jsonl"), "not json at all\n").unwrap();

        let usage = collect_run_usage(slot.path(), Some(claude()));

        assert_eq!(dispatches(usage.judge.as_ref()), (1, 1));
    }

    #[test]
    fn without_an_adapter_the_judge_and_responder_roles_are_skipped() {
        let slot = TempDir::new().unwrap();
        write_timing(slot.path(), json!({"total_tokens": 125}));
        write_result(&slot.path().join("judge-responses/a"), Some(0.25));
        write_result(&slot.path().join("responder/turn-1"), Some(0.25));

        let usage = collect_run_usage(slot.path(), None);

        assert_eq!(dispatches(usage.agent.as_ref()), (1, 0));
        assert!(usage.judge.is_none() && usage.responder.is_none());
    }

    #[test]
    fn merge_adds_counts_and_keeps_absent_figures_absent() {
        let mut total = RoleUsage {
            dispatches: 1,
            unreported: 0,
            total_tokens: Some(100),
            usage: UsageTotals {
                input_tokens: Some(10),
                ..UsageTotals::default()
            },
        };
        total.merge(&RoleUsage {
            dispatches: 2,
            unreported: 1,
            total_tokens: None,
            usage: UsageTotals {
                input_tokens: Some(5),
                cost_usd: Some(0.5),
                ..UsageTotals::default()
            },
        });

        assert_eq!(
            total,
            RoleUsage {
                dispatches: 3,
                unreported: 1,
                total_tokens: Some(100),
                usage: UsageTotals {
                    input_tokens: Some(15),
                    cache_write_tokens: None,
                    cache_read_tokens: None,
                    output_tokens: None,
                    cost_usd: Some(0.5),
                },
            }
        );
    }

    #[test]
    fn run_usage_merge_combines_matching_roles_and_keeps_the_rest() {
        let role = |dispatches| RoleUsage {
            dispatches,
            ..RoleUsage::default()
        };
        let mut total = RunUsage {
            agent: Some(role(1)),
            judge: Some(role(2)),
            responder: None,
        };
        total.merge(&RunUsage {
            agent: Some(role(1)),
            judge: None,
            responder: Some(role(4)),
        });

        assert_eq!(dispatches(total.agent.as_ref()).0, 2);
        assert_eq!(dispatches(total.judge.as_ref()).0, 2);
        assert_eq!(dispatches(total.responder.as_ref()).0, 4);
    }

    #[test]
    fn rounded_limits_cost_to_six_decimal_places() {
        let usage = RunUsage {
            judge: Some(RoleUsage {
                dispatches: 1,
                usage: UsageTotals {
                    cost_usd: Some(0.1234567),
                    ..UsageTotals::default()
                },
                ..RoleUsage::default()
            }),
            ..RunUsage::default()
        }
        .rounded();

        assert_eq!(usage.judge.unwrap().usage.cost_usd, Some(0.123457));
    }

    #[test]
    fn unreported_warnings_name_each_role_with_a_gap_in_role_order() {
        let role = |dispatches, unreported| {
            Some(RoleUsage {
                dispatches,
                unreported,
                ..RoleUsage::default()
            })
        };
        let usage = RunUsage {
            agent: role(3, 0),
            judge: role(18, 1),
            responder: role(4, 4),
        };

        assert_eq!(
            usage.unreported_warnings("with_skill"),
            [
                "condition 'with_skill': 1 of 18 judge dispatch(es) reported no usage; usage \
                 totals undercount",
                "condition 'with_skill': 4 of 4 responder dispatch(es) reported no usage; usage \
                 totals undercount",
            ]
        );
        assert!(
            RunUsage::default()
                .unreported_warnings("with_skill")
                .is_empty()
        );
    }

    #[test]
    fn role_returns_the_matching_role() {
        let role = |dispatches| {
            Some(RoleUsage {
                dispatches,
                ..RoleUsage::default()
            })
        };
        let usage = RunUsage {
            agent: role(1),
            judge: role(2),
            responder: role(3),
        };

        assert_eq!(usage.role(DispatchRole::Agent), usage.agent.as_ref());
        assert_eq!(usage.role(DispatchRole::Judge), usage.judge.as_ref());
        assert_eq!(
            usage.role(DispatchRole::Responder),
            usage.responder.as_ref()
        );
        assert_eq!(usage.role(DispatchRole::Judge).unwrap().dispatches, 2);
    }

    #[test]
    fn run_usage_serializes_only_roles_that_have_dispatches() {
        let usage = RunUsage {
            judge: Some(RoleUsage {
                dispatches: 2,
                unreported: 1,
                total_tokens: Some(115),
                usage: UsageTotals::default(),
            }),
            ..RunUsage::default()
        };

        assert_eq!(
            serde_json::to_value(&usage).unwrap(),
            json!({"judge": {"dispatches": 2, "unreported": 1, "total_tokens": 115}})
        );
    }
}
