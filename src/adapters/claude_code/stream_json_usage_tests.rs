use super::tests::{usage, write_jsonl};
use crate::core::UsageTotals;
use serde_json::json;
use tempfile::TempDir;

#[test]
fn result_event_reports_the_usage_breakdown_and_its_per_invocation_cost() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "system", "subtype": "init"}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 10, "usage": usage(),
            "total_cost_usd": 9.0,
            "model_usage_since_last_result": {
                "claude-opus-4-8": {"costUSD": 0.25},
                "claude-haiku-4-5": {"costUSD": 0.5}
            }}),
        ],
    );

    let summary = super::parse_claude_stream_json_full(&path).unwrap();
    assert_eq!(
        summary.usage,
        Some(UsageTotals {
            input_tokens: Some(4932),
            cache_write_tokens: Some(8287),
            cache_read_tokens: Some(33490),
            output_tokens: Some(139),
            cost_usd: Some(0.75),
        }),
        "the cumulative total_cost_usd of 9.0 is ignored"
    );
}

#[test]
fn cost_is_absent_when_only_cumulative_figures_are_reported() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 10, "usage": usage(),
                "total_cost_usd": 0.5,
                "modelUsage": {"claude-opus-4-8": {"costUSD": 0.5}}}),
        ],
    );

    let usage = super::parse_claude_stream_json_full(&path)
        .unwrap()
        .usage
        .unwrap();
    assert_eq!(usage.input_tokens, Some(4932));
    assert_eq!(usage.cache_write_tokens, Some(8287));
    assert_eq!(usage.cache_read_tokens, Some(33490));
    assert_eq!(usage.output_tokens, Some(139));
    assert_eq!(usage.cost_usd, None);
}

#[test]
fn a_result_with_cost_but_no_token_usage_still_reports_the_cost() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    write_jsonl(
        &path,
        &[
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 10,
                "model_usage_since_last_result": {"claude-opus-4-8": {"costUSD": 0.25}}}),
        ],
    );

    let summary = super::parse_claude_stream_json_full(&path).unwrap();
    assert_eq!(
        summary.usage,
        Some(UsageTotals {
            cost_usd: Some(0.25),
            ..Default::default()
        })
    );
    assert_eq!(summary.total_tokens, None);
}

#[test]
fn resumed_captures_sum_to_the_cumulative_session_cost() {
    let dir = TempDir::new().unwrap();
    let turn_1 = dir.path().join("turn-1.jsonl");
    let turn_2 = dir.path().join("turn-2.jsonl");
    write_jsonl(
        &turn_1,
        &[
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Which?", "duration_ms": 1, "usage": usage(),
                "total_cost_usd": 0.25,
                "modelUsage": {"m": {"costUSD": 0.25}},
                "model_usage_since_last_result": {"m": {"costUSD": 0.25}}}),
        ],
    );
    write_jsonl(
        &turn_2,
        &[
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "Done", "duration_ms": 1, "usage": usage(),
                "total_cost_usd": 0.75,
                "modelUsage": {"m": {"costUSD": 0.75}},
                "model_usage_since_last_result": {"m": {"costUSD": 0.5}}}),
        ],
    );

    let mut session = super::parse_claude_stream_json_full(&turn_1)
        .unwrap()
        .usage
        .unwrap();
    session.add(
        &super::parse_claude_stream_json_full(&turn_2)
            .unwrap()
            .usage
            .unwrap(),
    );

    assert_eq!(
        session.cost_usd,
        Some(0.75),
        "per-invocation costs sum to turn 2's cumulative total_cost_usd"
    );
}
