//! The non-invocation check's result and rollup in the grading and benchmark schemas.

use super::{SchemaName, Value, json, validate_against_schema};

#[test]
fn grading_schema_accepts_an_unverifiable_meta_result_and_rejects_a_passing_one() {
    let grading = |passed: bool| {
        json!({
            "assertion_results": [],
            "meta_results": [{
                "id": "__skill_not_invoked",
                "passed": passed,
                "evidence": "unverifiable: cannot confirm non-invocation",
                "confidence": 1.0,
                "grader": "transcript_check",
                "unverifiable": "evidence_incomplete"
            }],
            "meta_summary": {
                "passed": 0, "failed": 1, "total": 1, "skill_invoked": null, "unverifiable": 1
            },
            "summary": { "passed": 0, "failed": 0, "total": 0, "pass_rate": 0.0 }
        })
    };
    let accepted: Result<Value, _> =
        validate_against_schema(SchemaName::Grading, &grading(false), "grading.json");
    assert!(accepted.is_ok(), "an unverifiable failure: {accepted:?}");
    let rejected: Result<Value, _> =
        validate_against_schema(SchemaName::Grading, &grading(true), "grading.json");
    assert!(rejected.is_err(), "unverifiable implies passed: false");
}

#[test]
fn benchmark_schema_accepts_skill_non_invocation() {
    let benchmark = json!({
        "generated": "2026-06-08T00:00:00.000Z",
        "mode": "new-skill",
        "conditions_compared": ["with_skill", "without_skill"],
        "missing_gradings": 0,
        "validity_warnings": [],
        "run_summary": {
            "with_skill": {
                "pass_rate": { "mean": 1.0, "stddev": 0.0, "n": 1 },
                "duration_ms": { "mean": 1000.0, "stddev": 0.0, "n": 1 },
                "total_tokens": { "mean": 5000.0, "stddev": 0.0, "n": 1 },
                "skill_non_invocation": { "n": 0, "rate": null, "unverifiable": 1 }
            },
            "without_skill": {
                "pass_rate": { "mean": 0.0, "stddev": 0.0, "n": 1 },
                "duration_ms": { "mean": 1000.0, "stddev": 0.0, "n": 1 },
                "total_tokens": { "mean": 3000.0, "stddev": 0.0, "n": 1 }
            }
        },
        "delta": { "direction": "with_skill - without_skill", "pass_rate": 1.0, "duration_ms": 0.0, "total_tokens": 2000.0 }
    });
    let r: Result<Value, _> =
        validate_against_schema(SchemaName::Benchmark, &benchmark, "benchmark.json");
    assert!(r.is_ok(), "benchmark should validate: {r:?}");

    let mut out_of_range = benchmark.clone();
    out_of_range["run_summary"]["with_skill"]["skill_non_invocation"]["rate"] = json!(1.5);
    let r: Result<Value, _> =
        validate_against_schema(SchemaName::Benchmark, &out_of_range, "benchmark.json");
    assert!(r.is_err(), "a rate above 1 must be rejected");
}
