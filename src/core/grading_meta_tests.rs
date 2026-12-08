use super::*;
use serde_json::json;

#[test]
fn a_zero_unverifiable_count_is_omitted_and_a_nonzero_one_round_trips() {
    let determined = MetaSummary {
        passed: 1,
        failed: 0,
        total: 1,
        skill_invoked: Some(false),
        unverifiable: 0,
    };
    let value = serde_json::to_value(determined).unwrap();
    assert_eq!(
        value,
        json!({"passed": 1, "failed": 0, "total": 1, "skill_invoked": false})
    );

    let undetermined = MetaSummary {
        passed: 0,
        failed: 1,
        total: 1,
        skill_invoked: None,
        unverifiable: 1,
    };
    let value = serde_json::to_value(undetermined).unwrap();
    assert_eq!(
        value,
        json!({"passed": 0, "failed": 1, "total": 1, "skill_invoked": null, "unverifiable": 1})
    );
    assert_eq!(
        serde_json::from_value::<MetaSummary>(value).unwrap(),
        undetermined
    );
}

#[test]
fn a_meta_summary_written_before_the_count_existed_reads_as_zero() {
    let summary: MetaSummary = serde_json::from_value(
        json!({"passed": 1, "failed": 0, "total": 1, "skill_invoked": true}),
    )
    .unwrap();
    assert_eq!(summary.unverifiable, 0);
}
