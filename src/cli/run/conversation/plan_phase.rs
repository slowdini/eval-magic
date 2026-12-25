//! The planning phase of a plan-mode session.
//!
//! The driver in [`super`] runs the rounds; this decides, after each round the
//! agent spent in the harness's plan mode, whether it has presented its plan
//! (approve it and switch to act mode), asked something (answer and stay in
//! plan mode), or neither (stop).

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::adapters::descriptor::PlanFileSection;
use crate::adapters::{ToolResultOutcome, TranscriptSummary};
use crate::core::{
    ConversationStopReason, PlanSignal, ResponderOutcome, ResponderPolicy, TurnOrigin,
};
use crate::sandbox::{is_write_tool, path_arg, resolve_path};

use super::turn_plan::{Consulting, NextTurn, next_from_verdict};

/// What the runner says to approve a plan. Fixed, so the transition from
/// planning to implementation is identical in every run and both arms.
pub(super) const PLAN_APPROVAL_PROMPT: &str = "The plan is approved. Implement it now.";

/// A plan the agent has presented, and what marked it as presented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PresentedPlan {
    pub(super) text: String,
    pub(super) signal: PlanSignal,
}

/// What follows a plan-mode round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PlanDecision {
    /// Approve the plan and continue the session in act mode.
    Approve(PresentedPlan),
    /// Answer the agent and stay in plan mode.
    Answer {
        text: String,
        origin: Option<TurnOrigin>,
    },
    /// Halt and record why. A normal outcome, not a failure.
    Stop {
        reason: ConversationStopReason,
        responder: Option<ResponderOutcome>,
    },
}

/// The last confirmed plan target, provided the round establishes its bytes.
pub(super) fn plan_file_written(
    summary: &TranscriptSummary,
    plan_file: &PlanFileSection,
    home: &Path,
    eval_root: &Path,
) -> Option<PresentedPlan> {
    let root = resolve_path(&plan_file.expanded_root(home).to_string_lossy(), eval_root);
    let text = replay(summary, &root, eval_root, &plan_file.content_field, |_| {
        None
    })
    .into_values()
    .filter(|revision| revision.last_confirmed.is_some())
    .max_by_key(|revision| revision.last_confirmed)?
    .text?;
    Some(PresentedPlan {
        text,
        signal: PlanSignal::PlanFile,
    })
}

/// A path with at least one attempted effect that the harness did not reject.
pub(super) struct PlanRevision {
    /// Verified latest bytes, or uncertainty about the current contents.
    pub(super) text: Option<String>,
    pub(super) starts_with_full_write: bool,
    pub(super) plain_path: bool,
    last_confirmed: Option<u32>,
    pub(super) verified: Vec<u32>,
    pub(super) gap: Option<u32>,
    result_boundary: u32,
    first_result_boundary: u32,
}

/// Replay verified effects on normalized plan targets. A full replacement
/// replaces an uncertain base once its execution is ordered after the earlier
/// effects. Cleanup can supply bytes from a previously verified round.
pub(super) fn replay(
    summary: &TranscriptSummary,
    root: &Path,
    eval_root: &Path,
    content_field: &str,
    base_text: impl Fn(&Path) -> Option<String>,
) -> BTreeMap<PathBuf, PlanRevision> {
    let mut revisions = BTreeMap::new();
    for invocation in &summary.tool_invocations {
        let outcome = summary.tool_outcome(invocation.ordinal);
        if outcome == ToolResultOutcome::Failed || !is_write_tool(&invocation.name) {
            continue;
        }
        let Some(args) = invocation.args.as_ref() else {
            continue;
        };
        let Some(raw_path) = path_arg(args) else {
            continue;
        };
        let path = resolve_path(raw_path, eval_root);
        if path == root || !path.starts_with(root) {
            continue;
        }
        let confirmed = outcome == ToolResultOutcome::Succeeded;
        let replacement = (!matches!(
            invocation.name.as_str(),
            "Edit" | "MultiEdit" | "NotebookEdit"
        ))
        .then(|| args.get(content_field).and_then(Value::as_str))
        .flatten();
        let plain_path = !Path::new(raw_path)
            .components()
            .any(|part| part == Component::ParentDir);
        let boundary = summary
            .tool_result_boundaries
            .get(&invocation.ordinal)
            .copied()
            .unwrap_or(0);
        let revision = revisions
            .entry(path.clone())
            .or_insert_with(|| PlanRevision {
                text: base_text(&path),
                starts_with_full_write: confirmed && replacement.is_some(),
                plain_path: true,
                last_confirmed: None,
                verified: Vec::new(),
                gap: None,
                result_boundary: 0,
                first_result_boundary: boundary,
            });
        revision.plain_path &= plain_path;
        if confirmed {
            revision.last_confirmed = Some(invocation.ordinal);
        }
        let overlaps = invocation.ordinal < revision.result_boundary;
        revision.result_boundary = revision.result_boundary.max(boundary);
        if invocation.ordinal < revision.first_result_boundary && overlaps {
            revision.starts_with_full_write = false;
        }
        revision.text = match (confirmed && !overlaps, replacement) {
            (true, Some(text)) => Some(text.to_string()),
            (true, None) => revision
                .text
                .take()
                .and_then(|text| apply_edits(text, args)),
            (false, _) => None,
        };
        if revision.text.is_some() && plain_path {
            revision.verified.push(invocation.ordinal);
        } else {
            revision.gap.get_or_insert(invocation.ordinal);
        }
    }
    revisions
}

fn apply_edits(mut content: String, args: &Value) -> Option<String> {
    match args.get("edits") {
        Some(edits) => {
            for edit in edits.as_array()? {
                apply_edit(&mut content, edit)?;
            }
        }
        None => apply_edit(&mut content, args)?,
    }
    Some(content)
}

/// Apply one string replacement in place. As in the harness, the target must
/// occur exactly once unless `replace_all` is set.
fn apply_edit(content: &mut String, edit: &Value) -> Option<()> {
    let old = edit.get("old_string").and_then(Value::as_str)?;
    let new = edit.get("new_string").and_then(Value::as_str)?;
    let replace_all = match edit.get("replace_all") {
        Some(flag) => flag.as_bool()?,
        None => false,
    };
    let occurrences = if old.is_empty() {
        0
    } else {
        content.matches(old).count()
    };
    if occurrences == 0 || (occurrences > 1 && !replace_all) {
        return None;
    }
    *content = if replace_all {
        content.replace(old, new)
    } else {
        content.replacen(old, new, 1)
    };
    Some(())
}

/// Decide what follows a plan-mode round. A presented plan is approved without
/// consulting anyone; otherwise the responder, when the eval has one, answers
/// the agent or judges the plan ready (`done`); with neither there is nothing
/// to approve and the run stops.
pub(super) fn decide(
    presented: Option<PresentedPlan>,
    responder: Option<&ResponderPolicy>,
    consulting: &Consulting<'_>,
) -> PlanDecision {
    let final_message = || consulting.consultation.message.to_string();
    if let Some(presented) = presented {
        return PlanDecision::Approve(presented);
    }
    let Some(policy) = responder else {
        // Nothing else can say the plan is ready, so the round's closing
        // message is it. The dispatch prompt asked the agent for exactly that,
        // which is what makes this a signal rather than a guess.
        return PlanDecision::Approve(PresentedPlan {
            text: final_message(),
            signal: PlanSignal::FinalMessage,
        });
    };
    match next_from_verdict(
        policy,
        consulting.synthesized.len() as u32,
        consulting.verdict(),
    ) {
        // A planning `done` approves the plan rather than ending the
        // conversation, so its outcome is deliberately not carried onto the
        // record: `plan.signal` names the responder as the approver, and the
        // consultation itself stays on disk under `responder/turn-<n>/`.
        NextTurn::Done { .. } => PlanDecision::Approve(PresentedPlan {
            text: final_message(),
            signal: PlanSignal::Responder,
        }),
        NextTurn::Stop { reason, responder } => PlanDecision::Stop { reason, responder },
        NextTurn::Deliver { text, origin, .. } => PlanDecision::Answer { text, origin },
    }
}

/// Codex permits bounded clarifications. Only a reviewed native item can open
/// implementation, even when a responder considers the prose sufficient.
pub(super) fn codex_decision(
    review: Option<PlanDecision>,
    responder: Option<&ResponderPolicy>,
    consulting: &Consulting<'_>,
) -> PlanDecision {
    if let Some(decision) = review {
        return decision;
    }
    if responder.is_some() && !consulting.consultation.message.trim().is_empty() {
        match decide(None, responder, consulting) {
            PlanDecision::Approve(_) => {}
            other => return other,
        }
    }
    PlanDecision::Stop {
        reason: ConversationStopReason::PlanNotPresented,
        responder: None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::super::responder::{Consultation, Moment};
    use super::*;
    use crate::adapters::TranscriptSummary;
    use crate::adapters::descriptor::PlanFileSection;
    use crate::core::{PlanSignal, ToolInvocation};

    fn plan_file() -> PlanFileSection {
        PlanFileSection {
            root: "~/.claude/plans".into(),
            content_field: "content".into(),
        }
    }

    fn write(path: &str, content: Option<&str>, ordinal: u32) -> ToolInvocation {
        let mut args = json!({ "file_path": path });
        if let Some(content) = content {
            args["content"] = json!(content);
        }
        ToolInvocation {
            name: "Write".into(),
            args: Some(args),
            ordinal,
            result: None,
        }
    }

    fn edit(path: &str, old: &str, new: &str, replace_all: bool, ordinal: u32) -> ToolInvocation {
        ToolInvocation {
            name: "Edit".into(),
            args: Some(json!({
                "file_path": path,
                "old_string": old,
                "new_string": new,
                "replace_all": replace_all,
            })),
            ordinal,
            result: None,
        }
    }

    fn multi_edit(path: &str, edits: &[(&str, &str)], ordinal: u32) -> ToolInvocation {
        let edits: Vec<Value> = edits
            .iter()
            .map(|(old, new)| json!({ "old_string": old, "new_string": new }))
            .collect();
        ToolInvocation {
            name: "MultiEdit".into(),
            args: Some(json!({ "file_path": path, "edits": edits })),
            ordinal,
            result: None,
        }
    }

    fn rejected(mut invocation: ToolInvocation) -> ToolInvocation {
        invocation.result = Some(json!(
            "<tool_use_error>String to replace not found in file.</tool_use_error>"
        ));
        invocation
    }

    const PLAN: &str = "/Users/someone/.claude/plans/fix.md";

    fn presented(tool_invocations: Vec<ToolInvocation>) -> PresentedPlan {
        verify_plan(&summary(tool_invocations, "Summary of the plan.")).unwrap()
    }

    fn verify_plan(summary: &TranscriptSummary) -> Option<PresentedPlan> {
        plan_file_written(
            summary,
            &plan_file(),
            Path::new("/Users/someone"),
            Path::new("/env"),
        )
    }

    #[test]
    fn an_edit_after_the_write_is_replayed_onto_the_plan() {
        let plan = presented(vec![
            write(PLAN, Some("1. Update src/a.ts\n2. Test it\n"), 0),
            edit(PLAN, "src/a.ts", "src/app/a.ts", false, 1),
        ]);
        assert_eq!(plan.text, "1. Update src/app/a.ts\n2. Test it\n");
        assert_eq!(plan.signal, PlanSignal::PlanFile);
    }

    #[test]
    fn a_replace_all_edit_replaces_every_occurrence() {
        let plan = presented(vec![
            write(PLAN, Some("toggle-favourite then toggle-favourite\n"), 0),
            edit(PLAN, "favourite", "favorite", true, 1),
        ]);
        assert_eq!(plan.text, "toggle-favorite then toggle-favorite\n");
        assert_eq!(plan.signal, PlanSignal::PlanFile);
    }

    #[test]
    fn a_multi_edit_applies_its_edits_in_sequence() {
        let plan = presented(vec![
            write(PLAN, Some("1. TBD\n2. Audit rounding\n"), 0),
            multi_edit(
                PLAN,
                &[("TBD", "Add the badge"), ("2. Audit rounding\n", "")],
                1,
            ),
        ]);
        assert_eq!(plan.text, "1. Add the badge\n");
        assert_eq!(plan.signal, PlanSignal::PlanFile);
    }

    #[test]
    fn an_edit_the_harness_rejected_leaves_the_plan_unchanged() {
        let plan = presented(vec![
            write(PLAN, Some("1. Fix it\n"), 0),
            rejected(edit(PLAN, "missing", "never applied", false, 1)),
            edit(PLAN, "Fix it", "Fix it properly", false, 2),
        ]);
        assert_eq!(plan.text, "1. Fix it properly\n");
        assert_eq!(plan.signal, PlanSignal::PlanFile);
    }

    #[test]
    fn an_edit_that_cannot_be_replayed_leaves_no_verified_plan() {
        let summary = summary(
            vec![
                write(PLAN, Some("1. Fix it\n"), 0),
                edit(PLAN, "text the plan never contained", "new", false, 1),
            ],
            "Closing reply",
        );
        assert!(verify_plan(&summary).is_none());
    }

    #[test]
    fn an_ambiguous_single_edit_cannot_be_replayed() {
        let summary = summary(
            vec![
                write(PLAN, Some("a and a\n"), 0),
                edit(PLAN, "a", "b", false, 1),
            ],
            "Closing reply",
        );
        assert!(verify_plan(&summary).is_none());
    }

    #[test]
    fn an_edit_without_an_earlier_write_leaves_no_verified_plan() {
        let summary = summary(vec![edit(PLAN, "old", "new", false, 0)], "Closing reply");
        assert!(verify_plan(&summary).is_none());
    }

    #[test]
    fn rejected_second_path_keeps_verified_first_plan() {
        let plan = presented(vec![
            write(PLAN, Some("first"), 0),
            rejected(write(
                "/Users/someone/.claude/plans/other.md",
                Some("second"),
                1,
            )),
        ]);
        assert_eq!(plan.text, "first");
    }

    #[test]
    fn unconfirmed_revision_requires_confirmed_replacement() {
        let mut summary = summary(
            vec![
                write(PLAN, Some("first"), 0),
                edit(
                    "/Users/someone/.claude/plans/./fix.md",
                    "first",
                    "second",
                    false,
                    1,
                ),
                edit(PLAN, "second", "third", false, 2),
            ],
            "Closing reply",
        );
        summary.tool_outcomes.remove(&1);
        assert!(verify_plan(&summary).is_none());

        summary
            .tool_invocations
            .push(write(PLAN, Some("replacement"), 3));
        summary
            .tool_outcomes
            .insert(3, ToolResultOutcome::Succeeded);
        assert_eq!(verify_plan(&summary).unwrap().text, "replacement");
    }

    #[test]
    fn only_the_last_touched_plan_file_is_replayed() {
        let other = "/Users/someone/.claude/plans/other.md";
        let plan = presented(vec![
            write(PLAN, Some("1. First plan\n"), 0),
            write(other, Some("1. Second plan\n"), 1),
            edit(PLAN, "First", "Revised first", false, 2),
            edit(other, "Second", "Revised second", false, 3),
        ]);
        assert_eq!(plan.text, "1. Revised second plan\n");
        assert_eq!(plan.signal, PlanSignal::PlanFile);
    }

    fn summary(tool_invocations: Vec<ToolInvocation>, final_text: &str) -> TranscriptSummary {
        let tool_outcomes = tool_invocations
            .iter()
            .map(|call| {
                (
                    call.ordinal,
                    if call.result.is_some() {
                        ToolResultOutcome::Failed
                    } else {
                        ToolResultOutcome::Succeeded
                    },
                )
            })
            .collect();
        TranscriptSummary {
            tool_outcomes,
            tool_result_boundaries: Default::default(),
            tool_invocations,
            events: Vec::new(),
            session_id: Some("s".into()),
            total_tokens: None,
            usage: None,
            duration_ms: None,
            final_text: Some(final_text.into()),
        }
    }

    #[test]
    fn a_root_with_a_leading_tilde_expands_to_the_home_directory() {
        let home = Path::new("/Users/someone");
        assert_eq!(
            plan_file().expanded_root(home),
            Path::new("/Users/someone/.claude/plans")
        );
        let absolute = PlanFileSection {
            root: "/var/plans".into(),
            content_field: "content".into(),
        };
        assert_eq!(absolute.expanded_root(home), Path::new("/var/plans"));
    }

    #[test]
    fn a_plan_file_write_this_round_presents_the_plan_with_its_content() {
        let home = Path::new("/Users/someone");
        let summary = summary(
            vec![write(
                "/Users/someone/.claude/plans/fix.md",
                Some("1. Fix it\n"),
                0,
            )],
            "Here is the plan.",
        );
        let presented = plan_file_written(&summary, &plan_file(), home, Path::new("/env"))
            .expect("the plan file write is the signal");
        assert_eq!(presented.text, "1. Fix it\n");
        assert_eq!(presented.signal, PlanSignal::PlanFile);
    }

    #[test]
    fn the_last_plan_file_write_wins() {
        let home = Path::new("/Users/someone");
        let summary = summary(
            vec![
                write("/Users/someone/.claude/plans/fix.md", Some("draft"), 0),
                write("/Users/someone/.claude/plans/fix.md", Some("final"), 1),
            ],
            "Done planning.",
        );
        let presented = plan_file_written(&summary, &plan_file(), home, Path::new("/env")).unwrap();
        assert_eq!(presented.text, "final");
    }

    #[test]
    fn a_write_elsewhere_is_not_a_plan() {
        let home = Path::new("/Users/someone");
        let summary = summary(
            vec![write("/env/notes.md", Some("not a plan"), 0)],
            "Which file?",
        );
        assert!(plan_file_written(&summary, &plan_file(), home, Path::new("/env")).is_none());
    }

    #[test]
    fn a_plan_file_write_without_content_leaves_no_verified_plan() {
        let home = Path::new("/Users/someone");
        let summary = summary(
            vec![write("/Users/someone/.claude/plans/fix.md", None, 0)],
            "The plan: fix it.",
        );
        assert!(plan_file_written(&summary, &plan_file(), home, Path::new("/env")).is_none());
    }

    /// A planning round of an eval without a responder.
    fn planning_round(final_message: &str) -> Consulting<'_> {
        Consulting {
            runtime: None,
            followup: 1,
            consultation: Consultation {
                task_prompt: "Add caching.",
                prior_replies: &[],
                message: final_message,
                moment: Moment::PlanningTurn,
            },
            synthesized: &[],
        }
    }

    #[test]
    fn codex_never_substitutes_prose_for_a_reviewed_proposal() {
        let round = planning_round("My plan looks ready. Implementing now.");
        assert!(matches!(
            codex_decision(None, None, &round),
            PlanDecision::Stop {
                reason: ConversationStopReason::PlanNotPresented,
                ..
            }
        ));
    }

    /// The last rung of the ladder. With no plan file to read and no responder
    /// to ask, the planning round's final message *is* the plan — the dispatch
    /// prompt told the agent to end the turn with it — so the run gets an
    /// inspectable `plan.md` instead of stopping empty-handed.
    #[test]
    fn without_a_plan_file_or_responder_the_final_message_is_the_plan() {
        let round = planning_round("1. Add an LRU.\n2. Test it.\n");
        let PlanDecision::Approve(approved) = decide(None, None, &round) else {
            panic!("the final message stands in for a plan file the harness never writes");
        };
        assert_eq!(approved.text, "1. Add an LRU.\n2. Test it.\n");
        assert_eq!(approved.signal, PlanSignal::FinalMessage);
    }

    #[test]
    fn a_presented_plan_is_approved_without_consulting_anyone() {
        let round = planning_round("Here is the plan.");
        let presented = PresentedPlan {
            text: "1. Fix it\n".into(),
            signal: PlanSignal::PlanFile,
        };
        let PlanDecision::Approve(approved) = decide(Some(presented), None, &round) else {
            panic!("a presented plan is approved");
        };
        assert_eq!(approved.text, "1. Fix it\n");
        assert_eq!(approved.signal, PlanSignal::PlanFile);
    }
}
