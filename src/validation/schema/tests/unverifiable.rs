//! The `unverifiable` marker and its tallies in the grading and command-check schemas.

use super::{SchemaName, Value, json, validate_against_schema, weighted_grading};

/// A grading whose one binary result carries `kind` and `passed`.
fn unverifiable_grading(kind: &str, passed: bool) -> Value {
    json!({
        "assertion_results": [{
            "id": "suite-green",
            "passed": passed,
            "evidence": "command timed out after 600s",
            "confidence": 1.0,
            "grader": "command_check",
            "unverifiable": kind
        }],
        "summary": {
            "passed": 0,
            "failed": 1,
            "total": 1,
            "pass_rate": 0.0,
            "unverifiable": 1
        }
    })
}

fn grading_error(data: &Value) -> bool {
    let result: Result<Value, _> =
        validate_against_schema(SchemaName::Grading, data, "grading.json");
    result.is_err()
}

#[test]
fn grading_schema_accepts_an_unverifiable_binary_result_and_summary_tally() {
    for kind in [
        "timed_out",
        "could_not_run",
        "inconclusive",
        "evidence_incomplete",
    ] {
        let data = unverifiable_grading(kind, false);
        let result: Result<Value, _> =
            validate_against_schema(SchemaName::Grading, &data, "grading.json");
        assert!(result.is_ok(), "{kind} should validate: {result:?}");
    }

    // A sampled summary carries the same tally.
    let mut sampled = weighted_grading(json!(1), json!(1));
    sampled["assertion_results"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id": "suite-green",
            "passed": false,
            "evidence": "command timed out after 600s",
            "grader": "command_check",
            "unverifiable": "timed_out"
        }));
    sampled["summary"] = json!({
        "total": 3,
        "pass_rate": 0.5,
        "vote_proportion": 0.5,
        "pass_power_k": 0.5,
        "unverifiable": 1
    });
    let result: Result<Value, _> =
        validate_against_schema(SchemaName::Grading, &sampled, "grading.json");
    assert!(result.is_ok(), "{result:?}");

    // The tally is omitted when nothing is unverifiable, so a zero is not a valid spelling.
    let mut zero = unverifiable_grading("timed_out", false);
    zero["summary"]["unverifiable"] = json!(0);
    assert!(grading_error(&zero));

    // A meta result may carry the marker too.
    assert!(!grading_error(&unverifiable_meta_grading(false)));
}

/// A grading with no assertion results and one meta result that carries a marker.
fn unverifiable_meta_grading(passed: bool) -> Value {
    json!({
        "assertion_results": [],
        "summary": {"passed": 0, "failed": 0, "total": 0, "pass_rate": 0.0},
        "meta_results": [{
            "id": "__skill_invoked",
            "passed": passed,
            "evidence": "no transcript",
            "unverifiable": "evidence_incomplete"
        }]
    })
}

#[test]
fn grading_schema_rejects_an_unverifiable_result_that_passed() {
    // Each result with `passed: false` is valid, so the invariant is the cause.
    assert!(!grading_error(&unverifiable_grading("timed_out", false)));
    assert!(grading_error(&unverifiable_grading("timed_out", true)));

    assert!(!grading_error(&unverifiable_meta_grading(false)));
    assert!(grading_error(&unverifiable_meta_grading(true)));
}

#[test]
fn grading_schema_rejects_an_unknown_unverifiable_kind() {
    assert!(!grading_error(&unverifiable_grading("timed_out", false)));
    assert!(grading_error(&unverifiable_grading("flaky", false)));
}

/// A command-check result with one `cells` entry, both as given.
fn command_check_result(root: Value, cell: Value) -> Value {
    let mut result = json!({
        "id": "suite-green",
        "passed": false,
        "evidence": "0/1 matrix cells passed",
        "expected_exit_code": 0,
        "actual_exit_code": null,
        "stdout": "",
        "stderr": "",
        "cells": [{
            "env": {"NODE": "20"},
            "passed": false,
            "evidence": "command timed out after 600s",
            "actual_exit_code": null,
            "stdout": "",
            "stderr": ""
        }]
    });
    result
        .as_object_mut()
        .unwrap()
        .extend(root.as_object().unwrap().clone());
    result["cells"][0]
        .as_object_mut()
        .unwrap()
        .extend(cell.as_object().unwrap().clone());
    result
}

fn command_check_rejects(data: &Value) -> bool {
    let result: Result<Value, _> =
        validate_against_schema(SchemaName::CommandCheck, data, "suite-green.json");
    result.is_err()
}

#[test]
fn command_check_schema_accepts_an_unverifiable_result_and_cell() {
    for kind in ["timed_out", "could_not_run"] {
        let data =
            command_check_result(json!({"unverifiable": kind}), json!({"unverifiable": kind}));
        let result: Result<Value, _> =
            validate_against_schema(SchemaName::CommandCheck, &data, "suite-green.json");
        assert!(result.is_ok(), "{kind} should validate: {result:?}");
    }
    // A command check can only record these two kinds.
    let data = command_check_result(json!({"unverifiable": "evidence_incomplete"}), json!({}));
    assert!(command_check_rejects(&data));
}

#[test]
fn command_check_schema_rejects_an_unverifiable_result_that_passed() {
    let valid = command_check_result(
        json!({"unverifiable": "timed_out"}),
        json!({"unverifiable": "timed_out"}),
    );
    assert!(!command_check_rejects(&valid));

    let mut passed_result = valid.clone();
    passed_result["passed"] = json!(true);
    assert!(command_check_rejects(&passed_result));

    let mut passed_cell = valid;
    passed_cell["cells"][0]["passed"] = json!(true);
    assert!(command_check_rejects(&passed_cell));
}
