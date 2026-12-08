//! The `calibration-fixture` and `calibration-report` schemas.

use super::*;

/// Edits a valid document into an invalid one.
type Mutation = fn(&mut Value);

fn documented_fixture() -> Value {
    json!({
        "eval": "review-loop",
        "assertion": "finds-defect",
        "expected_points": 1,
        "final_message": "Something looks off near the loop bound, but I could not say what.",
        "tool_invocations": [
            {"name": "Read", "args": {"file_path": "src/loop.rs"}, "result": "fn main() {}"},
            {"name": "Bash", "args": "cargo test", "result": null},
            {"name": "Grep"}
        ]
    })
}

#[test]
fn fixture_schema_accepts_the_documented_example() {
    let result: Result<Value, _> = validate_against_schema(
        SchemaName::CalibrationFixture,
        &documented_fixture(),
        "level-1-vague.json",
    );
    assert!(result.is_ok(), "{result:?}");

    let minimal = json!({
        "eval": "e", "assertion": "a", "expected_points": 0, "final_message": ""
    });
    let result: Result<Value, _> =
        validate_against_schema(SchemaName::CalibrationFixture, &minimal, "minimal.json");
    assert!(
        result.is_ok(),
        "an empty final_message is a valid fixture: {result:?}"
    );
}

#[test]
fn fixture_schema_accepts_patch_file_and_rejects_an_empty_one() {
    let mut with_patch = documented_fixture();
    with_patch["patch_file"] = json!("patches/level-1-partial-fix.patch");
    let result: Result<Value, _> =
        validate_against_schema(SchemaName::CalibrationFixture, &with_patch, "f.json");
    assert!(result.is_ok(), "{result:?}");

    for rejected in [json!(""), json!(3), json!(null)] {
        let mut fixture = documented_fixture();
        fixture["patch_file"] = rejected.clone();
        let result: Result<Value, _> =
            validate_against_schema(SchemaName::CalibrationFixture, &fixture, "f.json");
        assert!(result.is_err(), "patch_file {rejected} must be rejected");
    }
}

#[test]
fn fixture_schema_rejects_malformed_fixtures() {
    let cases: [(&str, Mutation); 6] = [
        ("an unknown top-level field", |f| {
            f["surprise"] = json!(true)
        }),
        ("a missing expected_points", |f| {
            f.as_object_mut().unwrap().remove("expected_points");
        }),
        ("a negative expected_points", |f| {
            f["expected_points"] = json!(-1)
        }),
        ("a non-string final_message", |f| {
            f["final_message"] = json!(3)
        }),
        ("a tool item carrying an ordinal", |f| {
            f["tool_invocations"][0]["ordinal"] = json!(0);
        }),
        ("a tool item without a name", |f| {
            f["tool_invocations"][0]
                .as_object_mut()
                .unwrap()
                .remove("name");
        }),
    ];
    for (label, mutate) in cases {
        let mut fixture = documented_fixture();
        mutate(&mut fixture);
        let result: Result<Value, _> =
            validate_against_schema(SchemaName::CalibrationFixture, &fixture, "f.json");
        assert!(result.is_err(), "{label} must be rejected");
    }
}

fn documented_report() -> Value {
    json!({
        "generated": "2026-12-08T10:00:00Z", "harness": "claude-code", "judge_model": null,
        "fixtures": [{
            "fixture": "level-1-vague", "cell": "fixture-9e1f0c2255aa31de",
            "eval_id": "review-loop", "assertion_id": "finds-defect",
            "expected_points": 1, "status": "mismatched",
            "verdicts": [
                {"sample_index": 1, "points": 2, "evidence": "quoted", "confidence": 0.8},
                {"sample_index": 2, "points": null, "unverifiable": "missing",
                 "evidence": "judge response missing", "confidence": 0.0}
            ],
            "usage": {"dispatches": 2, "unreported": 1, "total_tokens": 115, "input_tokens": 10,
                      "cache_read_tokens": 100, "output_tokens": 5, "cost_usd": 0.25}
        }],
        "rubrics": [{"eval_id": "review-loop", "assertion_id": "finds-defect",
                     "levels": [3, 2, 1, 0], "levels_without_fixture": [2]}],
        "uncalibrated_rubrics": ["review-loop/other-rubric"],
        "summary": {"fixtures": 1, "matched": 0, "mismatched": 1, "unverifiable": 0}
    })
}

#[test]
fn report_schema_accepts_the_documented_example() {
    let result: Result<Value, _> = validate_against_schema(
        SchemaName::CalibrationReport,
        &documented_report(),
        "calibration.json",
    );
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn report_schema_rejects_malformed_reports() {
    let cases: [(&str, Mutation); 12] = [
        ("an unknown top-level field", |r| r["surprise"] = json!(1)),
        ("a missing summary", |r| {
            r.as_object_mut().unwrap().remove("summary");
        }),
        ("a numeric harness", |r| r["harness"] = json!(3)),
        ("an unknown status", |r| {
            r["fixtures"][0]["status"] = json!("partial");
        }),
        ("a fixture without expected_points", |r| {
            r["fixtures"][0]
                .as_object_mut()
                .unwrap()
                .remove("expected_points");
        }),
        ("a verdict without confidence", |r| {
            r["fixtures"][0]["verdicts"][0]
                .as_object_mut()
                .unwrap()
                .remove("confidence");
        }),
        ("a negative verdict points", |r| {
            r["fixtures"][0]["verdicts"][0]["points"] = json!(-1);
        }),
        ("a zero sample index", |r| {
            r["fixtures"][0]["verdicts"][0]["sample_index"] = json!(0);
        }),
        ("an unknown unverifiable reason", |r| {
            r["fixtures"][0]["verdicts"][1]["unverifiable"] = json!("gone");
        }),
        ("an unknown usage figure", |r| {
            r["fixtures"][0]["usage"]["surprise"] = json!(1);
        }),
        ("a non-integer level", |r| {
            r["rubrics"][0]["levels"] = json!(["3"]);
        }),
        ("a negative summary count", |r| {
            r["summary"]["matched"] = json!(-1);
        }),
    ];
    for (label, mutate) in cases {
        let mut report = documented_report();
        mutate(&mut report);
        let result: Result<Value, _> =
            validate_against_schema(SchemaName::CalibrationReport, &report, "calibration.json");
        assert!(result.is_err(), "{label} must be rejected");
    }
}
