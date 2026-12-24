//! Plan-mode guidance shared by dispatch prompt assembly.
//!
//! A harness's own planning mode already tells the agent how it presents a
//! plan, and each one says something different — Claude Code points at
//! `~/.claude/plans`, OpenCode's `plan` agent says nothing of the kind. These
//! lines are the part eval-magic can rely on everywhere: the agent closes its
//! planning turn with the whole plan, so the driver has a plan to save as
//! `outputs/plan.md` whatever the harness does.

use crate::core::PlanMode;

/// A native Codex proposal ends this Plan turn. The runner reviews it
/// before sending the next turn and selecting its mode.
pub(super) fn push_codex_instructions(lines: &mut Vec<String>) {
    lines.push(
        "- In Plan mode, read and explore the task environment, but do not edit files.".to_string(),
    );
    lines.push(
        "- Ask any necessary questions first. End this turn with one complete plan in a <proposed_plan> block and wait for the user's decision."
            .to_string(),
    );
}

/// `interactive` is whether a plan the agent presents inside its session gets an
/// answer there. It then has a real approval step to take, and is told to take
/// it rather than to end its turn.
pub(super) fn push_instructions(lines: &mut Vec<String>, plan_mode: PlanMode, interactive: bool) {
    if plan_mode.is_off() {
        return;
    }
    lines.push(
        "- This session starts in the harness's planning mode: read and explore the task environment, but do not edit files."
            .to_string(),
    );
    if interactive {
        lines.push(
            "- When your plan is complete, present it for approval the way the planning mode provides. If you are asked for changes, revise the plan and present it again."
                .to_string(),
        );
        lines.push(
            "- Once the plan is approved, implement it in this same session. Do not implement anything before that."
                .to_string(),
        );
        return;
    }
    lines.push(
        "- End this turn with your complete plan as your final message — the whole plan text, not a summary of it and not a pointer to where it lives."
            .to_string(),
    );
    lines.push(
        if plan_mode.implements_the_plan() {
            "- You will be told when the plan is approved; implement it in this same session then."
        } else {
            "- The plan is the deliverable: this task ends once you have presented it, and there is nothing to implement."
        }
        .to_string(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two lines every planning round gets, whatever the harness and
    /// whatever follows the plan.
    #[test]
    fn both_plan_shapes_ask_for_the_whole_plan_in_the_final_message() {
        for plan_mode in [PlanMode::PlanThenAct, PlanMode::PlanOnly] {
            let mut lines = Vec::new();
            push_instructions(&mut lines, plan_mode, false);
            let rendered = lines.join("\n");
            assert!(
                rendered.contains("planning mode"),
                "{plan_mode:?}: {rendered}"
            );
            assert!(
                rendered.contains("do not edit files"),
                "{plan_mode:?}: {rendered}"
            );
            assert!(
                rendered.contains("complete plan as your final message"),
                "{plan_mode:?}: {rendered}"
            );
        }
    }

    /// What follows the plan is the one thing the two shapes disagree on, and
    /// the agent is told which it is so it does not sit waiting for an approval
    /// that never comes.
    #[test]
    fn each_shape_says_what_follows_the_plan() {
        let mut then_act = Vec::new();
        push_instructions(&mut then_act, PlanMode::PlanThenAct, false);
        let then_act = then_act.join("\n");
        assert!(then_act.contains("approved"), "{then_act}");
        assert!(!then_act.contains("nothing to implement"), "{then_act}");

        let mut plan_only = Vec::new();
        push_instructions(&mut plan_only, PlanMode::PlanOnly, false);
        let plan_only = plan_only.join("\n");
        assert!(plan_only.contains("nothing to implement"), "{plan_only}");
        assert!(!plan_only.contains("approved"), "{plan_only}");
    }

    /// Ending the turn with the plan, as the other evals are told to, would skip
    /// the approval an interactive eval is about.
    #[test]
    fn an_interactive_eval_is_told_to_present_its_plan_and_go_on() {
        let mut lines = Vec::new();
        push_instructions(&mut lines, PlanMode::PlanThenAct, true);
        let rendered = lines.join("\n");
        assert!(rendered.contains("present it for approval"), "{rendered}");
        assert!(
            rendered.contains("implement it in this same session"),
            "{rendered}"
        );
        assert!(!rendered.contains("final message"), "{rendered}");
    }

    /// An eval outside plan mode contributes nothing, so its prompt is
    /// byte-identical to what it was before this module existed.
    #[test]
    fn a_non_plan_mode_eval_contributes_nothing() {
        let mut lines = Vec::new();
        push_instructions(&mut lines, PlanMode::Off, true);
        assert!(lines.is_empty());
    }
}
