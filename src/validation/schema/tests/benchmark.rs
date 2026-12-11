use super::{SchemaName, Value, json, validate_against_schema};

fn benchmark_with_assertion_count(passed: i64, n: i64) -> Value {
    json!({
        "generated": "2026-06-08T00:00:00.000Z",
        "mode": "new-skill",
        "conditions_compared": ["with_skill", "without_skill"],
        "missing_gradings": 0,
        "validity_warnings": [],
        "run_summary": {},
        "assertions": {
            "case-a": {
                "behavior": {
                    "with_skill": { "passed": passed, "n": n }
                }
            }
        },
        "delta": {
            "direction": "with_skill - without_skill",
            "pass_rate": 0.0,
            "duration_ms": 0.0,
            "total_tokens": 0.0
        }
    })
}

#[test]
fn assertion_counts_require_an_observed_sample() {
    let benchmark = benchmark_with_assertion_count(0, 0);
    let result: Result<Value, _> =
        validate_against_schema(SchemaName::Benchmark, &benchmark, "benchmark.json");

    assert!(result.is_err(), "zero-sample cells must be omitted");
}

#[test]
fn assertion_counts_reject_negative_passes() {
    let benchmark = benchmark_with_assertion_count(-1, 1);
    let result: Result<Value, _> =
        validate_against_schema(SchemaName::Benchmark, &benchmark, "benchmark.json");

    assert!(result.is_err(), "passed counts cannot be negative");
}

fn benchmark_with_cases(cases: Value) -> Value {
    let mut benchmark = benchmark_with_assertion_count(1, 1);
    benchmark["cases"] = cases;
    benchmark
}

fn validates(benchmark: &Value) -> bool {
    let result: Result<Value, _> =
        validate_against_schema(SchemaName::Benchmark, benchmark, "benchmark.json");
    result.is_ok()
}

#[test]
fn cases_are_accepted_and_reject_unknown_fields() {
    let cell = json!({ "pass_rate": { "mean": 0.75, "stddev": 0.25, "n": 2 } });
    let benchmark = benchmark_with_cases(json!({ "e1": { "with_skill": cell } }));
    assert!(validates(&benchmark), "a valid case cell must validate");

    let mut extra = benchmark.clone();
    extra["cases"]["e1"]["with_skill"]["vote_proportion"] =
        json!({ "mean": 0.5, "stddev": 0.0, "n": 1 });
    assert!(!validates(&extra), "a case cell carries pass_rate only");
}

#[test]
fn a_case_cell_requires_pass_rate_stats() {
    let missing = benchmark_with_cases(json!({ "e1": { "with_skill": {} } }));
    assert!(!validates(&missing), "an empty cell has no pass_rate");

    let incomplete = benchmark_with_cases(json!({
        "e1": { "with_skill": { "pass_rate": { "mean": 0.75 } } }
    }));
    assert!(
        !validates(&incomplete),
        "pass_rate needs mean, stddev and n"
    );
}

#[test]
fn assertion_counts_accept_an_unverifiable_tally_and_reject_zero() {
    let with_tally = |unverifiable: i64| {
        let mut benchmark = benchmark_with_assertion_count(0, 2);
        benchmark["assertions"]["case-a"]["behavior"]["with_skill"]["unverifiable"] =
            json!(unverifiable);
        benchmark
    };
    assert!(
        validates(&with_tally(2)),
        "a cell may say how many of its results were unverifiable"
    );
    assert!(
        !validates(&with_tally(0)),
        "the tally is omitted when nothing is unverifiable"
    );
}

/// A valid benchmark whose `with_skill` summary carries `usage`.
fn benchmark_with_usage(usage: Value) -> Value {
    let stats = json!({ "mean": 0.0, "stddev": 0.0, "n": 1 });
    let mut benchmark = benchmark_with_assertion_count(1, 1);
    benchmark["run_summary"] = json!({
        "with_skill": {
            "pass_rate": stats,
            "duration_ms": stats,
            "total_tokens": stats,
            "usage": usage,
        }
    });
    benchmark
}

fn reported_role() -> Value {
    json!({
        "dispatches": 3, "unreported": 1, "total_tokens": 460000,
        "input_tokens": 300, "cache_write_tokens": 0, "cache_read_tokens": 15,
        "output_tokens": 60, "cost_usd": 0.75
    })
}

#[test]
fn a_condition_usage_rollup_validates() {
    let benchmark = benchmark_with_usage(json!({
        "agent": reported_role(),
        "judge": reported_role(),
        "responder": { "dispatches": 4, "unreported": 4 },
    }));
    assert!(validates(&benchmark), "all three roles, every figure");
}

#[test]
fn a_role_with_zero_dispatches_is_rejected() {
    let valid = benchmark_with_usage(json!({ "judge": reported_role() }));
    assert!(validates(&valid), "the control role validates");

    let mut role = reported_role();
    role["dispatches"] = json!(0);
    assert!(
        !validates(&benchmark_with_usage(json!({ "judge": role }))),
        "a role appears only when it has a dispatch"
    );
}

#[test]
fn an_unknown_usage_figure_is_rejected() {
    let valid = benchmark_with_usage(json!({ "judge": reported_role() }));
    assert!(validates(&valid), "the control role validates");

    let mut role = reported_role();
    role["cost"] = json!(1.0);
    assert!(
        !validates(&benchmark_with_usage(json!({ "judge": role }))),
        "a role carries only the named figures"
    );
}

#[test]
fn an_empty_usage_object_is_rejected() {
    let valid = benchmark_with_usage(json!({ "agent": reported_role() }));
    assert!(validates(&valid), "the control usage validates");

    assert!(
        !validates(&benchmark_with_usage(json!({}))),
        "usage is omitted when no role has a dispatch"
    );
}
