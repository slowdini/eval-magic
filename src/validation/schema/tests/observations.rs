use super::{SchemaName, Value, json, valid_run_record, validate_against_schema};
use crate::core::RunRecord;

#[test]
fn observations_round_trip_and_reject_invalid_gaps() {
    let mut data = valid_run_record();
    data["observations"] = json!({
        "reader": {
            "harness": "test-harness",
            "version": "0.1.0",
            "effective_digest": "effective",
            "prepared_digest": "prepared",
            "events_filename": "events.jsonl",
            "primary": "extract",
            "observation_reader": "reader",
            "mapping_digest": "mapping"
        },
        "events": [
            {"round": 1, "source": "transcript", "line": 2, "block": 0, "order": "known",
             "kind": "tool_call", "actor": "agent", "conversation_ordinal": 1,
             "timestamp": 174000.5, "call_id": "a"},
            {"round": 1, "source": "transcript", "order": "unknown",
             "kind": "assistant_message", "actor": "agent", "text": "Checking.",
             "timestamp": "2026-12-22T00:00:00Z"},
            {"round": 1, "source": "transcript", "line": 5, "order": "known",
             "kind": "tool_result", "actor": "harness", "conversation_ordinal": 1,
             "call_id": "a", "scope": "project", "outcome": "failed"},
            {"round": 2, "source": "runner", "order": "known",
             "kind": "turn_end", "actor": "runner", "outcome": "completed"}
        ],
        "rounds": [
            {"round": 1, "coverage": {
                "tool_call": {"status": "complete"},
                "question": {"status": "unsupported"},
                "tool_result": {"status": "gap", "reason": "malformed",
                                "source": "transcript", "from_line": 6, "from_block": 0}
            }},
            {"round": 2, "coverage": {}}
        ],
        "final_message_round": 2
    });
    let typed: RunRecord =
        validate_against_schema(SchemaName::RunRecord, &data, "run.json").unwrap();
    assert_eq!(serde_json::to_value(typed).unwrap(), data);

    for (pointer, invalid) in [
        ("/observations/events/0/line", json!(0)),
        ("/observations/events/0/kind", json!("malformed")),
        ("/observations/events/0/timestamp", json!(true)),
        ("/observations/final_message_round", json!(0)),
        (
            "/observations/rounds/0/coverage/tool_result",
            json!({"status": "gap"}),
        ),
        (
            "/observations/rounds/0/coverage/tool_call",
            json!({"status": "complete", "reason": "missing"}),
        ),
        (
            "/observations/rounds/1/coverage",
            json!({"malformed": {"status": "complete"}}),
        ),
    ] {
        let mut rejected = data.clone();
        *rejected.pointer_mut(pointer).unwrap() = invalid;
        assert!(
            validate_against_schema::<Value>(SchemaName::RunRecord, &rejected, "run.json").is_err(),
            "accepted invalid value at {pointer}"
        );
    }
}

#[test]
fn old_run_omits_observations() {
    let data = valid_run_record();
    let typed: RunRecord =
        validate_against_schema(SchemaName::RunRecord, &data, "run.json").unwrap();
    assert_eq!(serde_json::to_value(typed).unwrap(), data);
}
