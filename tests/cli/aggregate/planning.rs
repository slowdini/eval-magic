//! Runs whose session ended before the plan was approved, where the eval is about just that.

use super::*;
use serde_json::{Value, json};

/// An iteration whose runs all belong to one plan-mode eval with this `interaction.plan` policy.
/// Returns the planning warnings of its benchmark.
fn planning_warnings(plan_policy: Value, runs: [(&str, Value); 2]) -> Vec<String> {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    let tasks: Vec<Value> = runs
        .iter()
        .map(|(condition, _)| {
            json!({"eval_id": "e1", "condition": condition, "interaction": {"plan": plan_policy}})
        })
        .collect();
    fs::write(
        iteration_dir.join("dispatch.json"),
        json!({"tasks": tasks}).to_string(),
    )
    .unwrap();
    for (condition, conversation) in runs {
        write_grading(&iteration_dir, condition, 1.0);
        write_conversation(&iteration_dir, condition, conversation);
    }

    agg_cmd(&cwd, &skill_dir).assert().success();

    read_benchmark(&iteration_dir)["validity_warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|warning| warning.as_str().unwrap().to_string())
        .filter(|warning| warning.contains("plan"))
        .collect()
}

fn opening() -> Value {
    json!({"type": "user_message", "ordinal": 0, "round": 1, "text": "Add caching.", "mode": "plan"})
}

fn not_approved() -> Value {
    json!({
        "status": "stopped", "delivered_followups": 0, "stop_reason": "plan_not_approved",
        "stopped_before_followup": 1, "events": [opening()]
    })
}

fn implemented() -> Value {
    json!({
        "status": "completed", "delivered_followups": 1,
        "events": [
            opening(),
            {"type": "user_message", "ordinal": 1, "round": 2, "text": "Implement it now.",
             "origin": {"runner": "plan_approval"}, "mode": "act"}
        ],
        "plan": {"presented_in_round": 1, "approved_in_round": 2, "signal": "final_message"}
    })
}

fn timed_out() -> Value {
    json!({
        "status": "timed_out", "delivered_followups": 0, "timed_out_in_round": 1,
        "events": [opening()]
    })
}

#[test]
fn an_eval_that_refuses_every_plan_is_measured_as_intended() {
    let warnings = planning_warnings(
        json!({"type": "refuse"}),
        [
            ("with_skill", not_approved()),
            ("without_skill", not_approved()),
        ],
    );
    assert_eq!(warnings, Vec::<String>::new());
}

/// An agent that closes its planning turn with a message has its plan approved by the runner, so
/// it goes on where the others were stopped.
#[test]
fn aggregate_warns_when_only_some_runs_were_stopped_by_the_refusal() {
    let warnings = planning_warnings(
        json!({"type": "refuse"}),
        [
            ("with_skill", not_approved()),
            ("without_skill", implemented()),
        ],
    );
    let [warning] = &warnings[..] else {
        panic!("expected one warning: {warnings:?}");
    };
    for part in [
        "eval 'e1'",
        "`refuse`",
        "with_skill: 1 stopped, 0 implemented",
        "without_skill: 0 stopped, 1 implemented",
        "not comparable",
    ] {
        assert!(warning.contains(part), "{part}: {warning}");
    }
}

#[test]
fn a_run_that_the_refusal_did_not_stop_is_still_unfinished() {
    let refused_and_timed_out = planning_warnings(
        json!({"type": "refuse"}),
        [
            ("with_skill", timed_out()),
            ("without_skill", not_approved()),
        ],
    );
    let reply_limit = planning_warnings(
        json!({"type": "revise_once", "feedback": "Test it too."}),
        [
            ("with_skill", not_approved()),
            ("without_skill", implemented()),
        ],
    );
    for warnings in [refused_and_timed_out, reply_limit] {
        let [warning] = &warnings[..] else {
            panic!("expected one warning: {warnings:?}");
        };
        assert!(
            warning.contains("condition 'with_skill' had 1 plan-mode run(s)")
                && warning.contains("never reached implementation"),
            "{warning}"
        );
    }
}
