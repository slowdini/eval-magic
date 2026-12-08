//! The per-condition usage rollup: tokens and cost by role, from `timing.json` and the judge and
//! responder captures.

use super::*;
use predicates::str::contains;
use serde_json::{Value, json};
use std::path::Path;

/// Create `dir` and write `claude-events.jsonl` with one `result` event: input 10, output 5,
/// cache write 0, cache read 100 (total 115), and the per-invocation cost when `cost` is given.
fn write_capture(dir: &Path, cost: Option<f64>) {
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

/// The agent's `timing.json` figures: total 125, input 100, cache read 5, output 20.
fn agent_timing(cost: f64) -> Value {
    json!({
        "total_tokens": 125,
        "usage": {
            "input_tokens": 100, "cache_write_tokens": 0, "cache_read_tokens": 5,
            "output_tokens": 20, "cost_usd": cost
        }
    })
}

fn usage_of(benchmark: &Value, condition: &str) -> Value {
    benchmark["run_summary"][condition]["usage"].clone()
}

#[test]
fn aggregate_rolls_up_agent_judge_and_responder_usage_by_condition() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    let with_skill = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    write_grading_in(&with_skill, 1.0);
    write_timing_in(&with_skill, agent_timing(0.25));
    write_capture(&with_skill.join("judge-responses/j1"), Some(0.5));
    write_capture(&with_skill.join("judge-responses/j2"), Some(0.25));
    fs::write(with_skill.join("judge-responses/j1.json"), "{}").unwrap();
    write_capture(&with_skill.join("responder/turn-1"), Some(0.25));
    let without_skill = layout::cell_dir(&iteration_dir, "e1", "without_skill");
    write_grading_in(&without_skill, 1.0);
    write_timing_in(&without_skill, agent_timing(0.25));

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    assert_eq!(
        usage_of(&benchmark, "with_skill"),
        json!({
            "agent": {
                "dispatches": 1, "unreported": 0, "total_tokens": 125, "input_tokens": 100,
                "cache_write_tokens": 0, "cache_read_tokens": 5, "output_tokens": 20,
                "cost_usd": 0.25
            },
            "judge": {
                "dispatches": 2, "unreported": 0, "total_tokens": 230, "input_tokens": 20,
                "cache_write_tokens": 0, "cache_read_tokens": 200, "output_tokens": 10,
                "cost_usd": 0.75
            },
            "responder": {
                "dispatches": 1, "unreported": 0, "total_tokens": 115, "input_tokens": 10,
                "cache_write_tokens": 0, "cache_read_tokens": 100, "output_tokens": 5,
                "cost_usd": 0.25
            }
        })
    );
    let without = usage_of(&benchmark, "without_skill");
    assert_eq!(
        without.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["agent"]
    );
}

#[test]
fn aggregate_omits_usage_when_nothing_was_dispatched_or_recorded() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    write_grading(&iteration_dir, "with_skill", 1.0);
    write_grading(&iteration_dir, "without_skill", 1.0);

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    for condition in ["with_skill", "without_skill"] {
        assert!(
            benchmark["run_summary"][condition]
                .as_object()
                .unwrap()
                .get("usage")
                .is_none(),
            "{condition} has no usage key"
        );
    }
}

#[test]
fn aggregate_counts_the_judges_of_an_ungraded_run() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    let with_skill = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    write_capture(&with_skill.join("judge-responses/j1"), Some(0.25));
    write_grading(&iteration_dir, "without_skill", 1.0);

    agg_cmd(&cwd, &skill_dir).assert().success();

    let benchmark = read_benchmark(&iteration_dir);
    assert_eq!(benchmark["missing_gradings"], 1);
    let usage = usage_of(&benchmark, "with_skill");
    assert_eq!(usage["judge"]["dispatches"], 1);
    assert_eq!(usage["judge"]["cost_usd"], 0.25);
}

#[test]
fn aggregate_sums_usage_over_every_run_of_a_multi_run_cell() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    let with_skill = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    for run in ["run-1", "run-2"] {
        let slot = with_skill.join(run);
        write_grading_in(&slot, 1.0);
        write_timing_in(&slot, agent_timing(0.25));
        write_capture(&slot.join("judge-responses/j1"), Some(0.25));
    }
    write_grading(&iteration_dir, "without_skill", 1.0);

    agg_cmd(&cwd, &skill_dir).assert().success();

    let usage = usage_of(&read_benchmark(&iteration_dir), "with_skill");
    assert_eq!(usage["agent"]["dispatches"], 2);
    assert_eq!(usage["agent"]["cost_usd"], 0.5);
    assert_eq!(usage["judge"]["dispatches"], 2);
    assert_eq!(usage["judge"]["cost_usd"], 0.5);
}

#[test]
fn aggregate_warns_but_does_not_invalidate_when_a_dispatch_reported_no_usage() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    let with_skill = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    write_grading_in(&with_skill, 1.0);
    fs::create_dir_all(with_skill.join("judge-responses/j1")).unwrap();
    write_capture(&with_skill.join("judge-responses/j2"), Some(0.25));
    write_grading(&iteration_dir, "without_skill", 1.0);

    agg_cmd(&cwd, &skill_dir)
        .assert()
        .success()
        .stderr(contains(
            "condition 'with_skill': 1 of 2 judge dispatch(es) reported no usage; usage totals \
             undercount",
        ));

    let benchmark = read_benchmark(&iteration_dir);
    let warnings = benchmark["validity_warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .all(|warning| !warning.as_str().unwrap().contains("reported no usage")),
        "an accounting gap is not a validity warning: {warnings:?}"
    );
    let judge = &usage_of(&benchmark, "with_skill")["judge"];
    assert_eq!(judge["dispatches"], 2);
    assert_eq!(judge["unreported"], 1);
    assert_eq!(judge["total_tokens"], 115);
    assert_eq!(judge["cost_usd"], 0.25);
}

#[test]
fn aggregate_leaves_cost_out_when_no_dispatch_reported_one() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    new_skill_conditions(&iteration_dir, &skill_md);
    let with_skill = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    write_grading_in(&with_skill, 1.0);
    write_capture(&with_skill.join("judge-responses/j1"), None);
    write_grading(&iteration_dir, "without_skill", 1.0);

    agg_cmd(&cwd, &skill_dir).assert().success();

    let judge = usage_of(&read_benchmark(&iteration_dir), "with_skill")["judge"].clone();
    assert_eq!(judge["total_tokens"], 115);
    assert_eq!(judge["input_tokens"], 10);
    assert!(
        judge.get("cost_usd").is_none(),
        "no cost was reported: {judge}"
    );
}

#[test]
fn aggregate_counts_only_the_agent_when_no_harness_is_recorded() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_md, iteration_dir, cwd) = setup_agg(&root);
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [
                {"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md},
                {"name": "without_skill", "blind_key": "k-without_skill", "skill_path": null},
            ],
            "timestamp": "2026-06-08T00:00:00.000Z",
        }))
        .unwrap(),
    )
    .unwrap();
    let with_skill = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    write_grading_in(&with_skill, 1.0);
    write_timing_in(&with_skill, agent_timing(0.25));
    write_capture(&with_skill.join("judge-responses/j1"), Some(0.25));
    write_capture(&with_skill.join("responder/turn-1"), Some(0.25));
    write_grading(&iteration_dir, "without_skill", 1.0);

    agg_cmd(&cwd, &skill_dir).assert().success();

    let usage = usage_of(&read_benchmark(&iteration_dir), "with_skill");
    assert_eq!(
        usage.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["agent"]
    );
}

#[test]
fn aggregate_help_texts_name_the_usage_rollup() {
    for command in ["aggregate", "finalize", "promote-baseline", "teardown"] {
        skill_eval()
            .args([command, "--help"])
            .assert()
            .success()
            .stdout(contains("run_summary.<condition>.usage"));
    }
}
