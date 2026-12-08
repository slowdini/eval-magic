use super::tests::write_jsonl;
use super::*;
use serde_json::json;
use tempfile::TempDir;

/// Parse a one-table `[usage]` spec over `records` and return its breakdown.
fn usage_over(spec: &str, records: &[Value]) -> Option<UsageTotals> {
    let spec: ExtractSpec = toml::from_str(spec).unwrap();
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("usage.jsonl");
    write_jsonl(&path, records);
    parse_full(&spec, &path).unwrap().usage
}

#[test]
fn usage_sums_the_declared_figures_over_matching_records() {
    let usage = usage_over(
        r#"
            [usage]
            where = { type = "step" }
            input_tokens = "u.in"
            cache_write_tokens = "u.write"
            cache_read_tokens = "u.read"
            output_tokens = "u.out"
            "#,
        &[
            json!({"type": "step", "u": {"in": 10, "write": 1, "read": 2, "out": 3}}),
            json!({"type": "other", "u": {"in": 1000, "write": 1000, "read": 1000, "out": 1000}}),
            json!({"type": "step", "u": {"in": 20, "write": 4, "read": 5, "out": 6}}),
        ],
    );
    assert_eq!(
        usage,
        Some(UsageTotals {
            input_tokens: Some(30),
            cache_write_tokens: Some(5),
            cache_read_tokens: Some(7),
            output_tokens: Some(9),
            cost_usd: None,
        })
    );
}

#[test]
fn usage_figures_the_stream_does_not_carry_stay_absent() {
    let usage = usage_over(
        r#"
            [usage]
            input_tokens = "u.in"
            cache_write_tokens = "u.write"
            output_tokens = "u.out"
            cost_usd = "u.cost"
            "#,
        &[
            json!({"u": {"in": 7, "out": "unknown"}}),
            json!({"u": {"in": 3}}),
            json!({"other": true}),
        ],
    );
    assert_eq!(
        usage,
        Some(UsageTotals {
            input_tokens: Some(10),
            ..Default::default()
        })
    );
}

#[test]
fn input_includes_cache_read_subtracts_and_clamps_at_zero() {
    let spec = r#"
            [usage]
            input_tokens = "u.in"
            cache_read_tokens = "u.cached"
            input_includes_cache_read = true
            "#;
    assert_eq!(
        usage_over(spec, &[json!({"u": {"in": 10, "cached": 30}})]),
        Some(UsageTotals {
            input_tokens: Some(0),
            cache_read_tokens: Some(30),
            ..Default::default()
        })
    );
    assert_eq!(
        usage_over(
            spec,
            &[
                json!({"u": {"in": 100, "cached": 75}}),
                json!({"u": {"in": 40}}),
            ]
        ),
        Some(UsageTotals {
            input_tokens: Some(65),
            cache_read_tokens: Some(75),
            ..Default::default()
        }),
        "a record without the cache figure keeps its input unchanged"
    );
}

#[test]
fn usage_reads_cost_as_a_number() {
    let usage = usage_over(
        r#"
            [usage]
            cost_usd = "u.cost"
            "#,
        &[json!({"u": {"cost": 0.25}}), json!({"u": {"cost": 1}})],
    );
    assert_eq!(
        usage,
        Some(UsageTotals {
            cost_usd: Some(1.25),
            ..Default::default()
        })
    );
}

#[test]
fn usage_is_none_when_no_record_matches() {
    let usage = usage_over(
        r#"
            [usage]
            where = { type = "step" }
            input_tokens = "u.in"
            "#,
        &[json!({"type": "other", "u": {"in": 5}}), json!({"u": {}})],
    );
    assert_eq!(usage, None);
}
