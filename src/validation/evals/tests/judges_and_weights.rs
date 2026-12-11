//! LLM and rubric judge settings, and assertion weights.

use super::*;

#[test]
fn llm_judge_accepts_a_positive_sample_count() {
    let mut config = base();
    config["evals"][0]["assertions"] = json!([{
        "id": "quality",
        "type": "llm_judge",
        "rubric": "Is the implementation well designed?",
        "samples": 10
    }]);

    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    let Assertion::LlmJudge(judge) = &parsed.evals[0].assertions.as_ref().unwrap()[0] else {
        panic!("expected llm_judge assertion");
    };
    assert_eq!(judge.samples, Some(10));
}

fn rubric_assertion(levels: Value) -> Value {
    json!([{
        "id": "tested",
        "type": "rubric_judge",
        "question": "How well is the change tested?",
        "levels": levels
    }])
}

#[test]
fn rubric_judge_accepts_distinct_levels_in_any_order() {
    let mut config = base();
    config["evals"][0]["assertions"] = rubric_assertion(json!([
        {"points": 0, "criteria": "No tests."},
        {"points": 5, "criteria": "Edge cases covered."},
        {"points": 3, "criteria": "Happy path only."}
    ]));
    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    let Assertion::RubricJudge(rubric) = &parsed.evals[0].assertions.as_ref().unwrap()[0] else {
        panic!("expected rubric_judge assertion");
    };
    assert_eq!(rubric.point_range(), (0, 5));
}

#[test]
fn rubric_judge_rejects_duplicate_point_values() {
    let mut config = base();
    config["evals"][0]["assertions"] = rubric_assertion(json!([
        {"points": 1, "criteria": "Some tests."},
        {"points": 1, "criteria": "Other tests."}
    ]));
    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(error.contains("two levels award 1 points"), "{error}");
    assert!(error.contains("'tested'"), "{error}");
}

#[test]
fn rubric_judge_rejects_a_single_level_and_blank_criteria() {
    let mut config = base();
    config["evals"][0]["assertions"] =
        rubric_assertion(json!([{"points": 1, "criteria": "Tested."}]));
    assert!(validate_evals_config(&config, "evals.json").is_err());

    config["evals"][0]["assertions"] = rubric_assertion(json!([
        {"points": 1, "criteria": "Tested."},
        {"points": 0, "criteria": "   "}
    ]));
    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(error.contains("0-point level needs criteria"), "{error}");
}

#[test]
fn rubric_judge_rejects_negative_points() {
    let mut config = base();
    config["evals"][0]["assertions"] = rubric_assertion(json!([
        {"points": -1, "criteria": "Broke things."},
        {"points": 1, "criteria": "Tested."}
    ]));
    assert!(validate_evals_config(&config, "evals.json").is_err());
}

#[test]
fn llm_judge_rejects_zero_samples() {
    let mut config = base();
    config["evals"][0]["assertions"] = json!([{
        "id": "quality",
        "type": "llm_judge",
        "rubric": "Is the implementation well designed?",
        "samples": 0
    }]);

    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(error.contains("samples"), "error was: {error}");
}

/// One assertion of each pass/fail type, `weight` left for the caller to set.
fn pass_fail_assertions() -> [Value; 4] {
    [
        json!({"id": "t", "type": "transcript_check", "check": "tool_invocation_matches", "pattern": "cargo"}),
        json!({"id": "j", "type": "llm_judge", "rubric": "Is it well designed?"}),
        json!({"id": "c", "type": "command_check", "command": "cargo test"}),
        json!({"id": "d", "type": "diff_scope", "max_files_touched": 3}),
    ]
}

#[test]
fn accepts_a_weight_of_zero_or_more_on_the_four_pass_fail_types() {
    let mut config = base();
    let weighted: Vec<Value> = pass_fail_assertions()
        .into_iter()
        .zip([json!(0), json!(0.5), json!(1), json!(3)])
        .map(|(mut assertion, weight)| {
            assertion["weight"] = weight;
            assertion
        })
        .collect();
    config["evals"][0]["assertions"] = json!(weighted);

    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    let weights: Vec<Option<f64>> = parsed.evals[0]
        .assertions
        .as_ref()
        .unwrap()
        .iter()
        .map(Assertion::weight)
        .collect();
    assert_eq!(weights, [Some(0.0), Some(0.5), Some(1.0), Some(3.0)]);
}

#[test]
fn rejects_a_negative_weight() {
    let mut config = base();
    let assertion = |weight: i32| {
        json!([{
            "id": "c",
            "type": "command_check",
            "command": "cargo test",
            "weight": weight
        }])
    };
    // The same assertion with a non-negative weight is valid, so the weight is the cause.
    config["evals"][0]["assertions"] = assertion(0);
    validate_evals_config(&config, "evals.json").unwrap();

    config["evals"][0]["assertions"] = assertion(-1);
    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(error.contains("weight"), "error was: {error}");
}

#[test]
fn rejects_a_weight_on_a_rubric_judge() {
    let mut config = base();
    let mut rubric = rubric_assertion(json!([
        {"points": 0, "criteria": "Untested."},
        {"points": 1, "criteria": "Tested."}
    ]));
    // Without the weight the same rubric is valid, so the weight is the cause.
    config["evals"][0]["assertions"] = rubric.clone();
    validate_evals_config(&config, "evals.json").unwrap();

    rubric[0]["weight"] = json!(2);
    config["evals"][0]["assertions"] = rubric;
    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(error.contains("weight"), "error was: {error}");
}
