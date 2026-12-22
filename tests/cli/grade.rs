//! The `grade` subcommand — judge-task emission and `--finalize` folding.

use crate::helpers::{canonical_root, skill_eval, with_default_codebase};
use assert_cmd::Command;
use eval_magic::core::layout;
use predicates::prelude::*;
use predicates::str::contains;
use std::fs;

mod assertion_source;
mod blind_cell_paths;
mod finalize;
mod judge_tasks;
mod negative_invocation;
mod observed_invocation;
mod planning_check;
mod rubric;
mod sampling;
mod staged_read;
mod transcript_ordering;
mod warnings;

/// Write `<skill_sub>/SKILL.md` and `<skill_sub>/evals/evals.json`.
fn write_skill(skill_sub: &std::path::Path, skill_md: &str, evals: &serde_json::Value) {
    fs::create_dir_all(skill_sub.join("evals")).unwrap();
    fs::write(skill_sub.join("SKILL.md"), skill_md).unwrap();
    fs::write(
        skill_sub.join("evals").join("evals.json"),
        serde_json::to_string_pretty(&with_default_codebase(evals)).unwrap(),
    )
    .unwrap();
}

/// Run `grade` (optionally `--finalize`) for skill `mr-review`, iteration 1.
fn grade_cmd(cwd: &std::path::Path, skill_dir: &std::path::Path, harness: Option<&str>) -> Command {
    let mut cmd = skill_eval();
    cmd.current_dir(cwd)
        .arg("grade")
        .arg("--skill-dir")
        .arg(skill_dir)
        .arg("--skill")
        .arg("mr-review")
        .arg("--iteration")
        .arg("1");
    if let Some(h) = harness {
        cmd.arg("--harness").arg(h);
    }
    cmd
}

/// Finalize an `expect: absent` assertion against a recorded run whose
/// `conversation` is given, returning the assertion result and stdout.
fn finalize_absent(
    conversation: serde_json::Value,
    tool_invocations: serde_json::Value,
) -> (serde_json::Value, String) {
    transcript_ordering::finalize_transcript_check(
        serde_json::json!({"id": "never-stashed", "type": "transcript_check",
                           "check": "tool_invocation_matches", "pattern": "git stash",
                           "expect": "absent"}),
        conversation,
        tool_invocations,
    )
}

fn one_shot_conversation(status: &str) -> serde_json::Value {
    let mut conversation = serde_json::json!({
        "status": status, "delivered_followups": 0,
        "events": [
            {"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."},
            {"type": "assistant_message", "ordinal": 1, "round": 1, "text": "Fixed."}
        ]
    });
    if status == "timed_out" {
        conversation["timed_out_in_round"] = serde_json::json!(1);
    }
    conversation
}
