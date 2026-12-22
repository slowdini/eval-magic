use serde_json::{Value, json};

#[test]
fn partial_schema_matches_run_observations() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("schema/partial-observations.schema.json");
    let partial: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let run: Value = serde_json::from_str(super::SchemaName::RunRecord.source()).unwrap();
    assert_eq!(
        partial["definitions"]["observations"],
        run["definitions"]["observations"]
    );
    for (name, definition) in partial["definitions"].as_object().unwrap() {
        assert_eq!(definition, &run["definitions"][name], "shared {name}");
    }
    let validator = jsonschema::validator_for(&partial).unwrap();
    let mut data = json!({
        "eval_id":"a","condition":"with_skill","attempt_id":"A",
        "reason":"missing_completion","events":[],
        "observations": {
            "attempt_id":"A",
            "reader":{"harness":"claude-code","version":"test","effective_digest":"now","events_filename":"claude-events.jsonl","primary":"claude-stream-json"},
            "events":[], "rounds":[]
        }
    });
    assert!(validator.is_valid(&data));
    for field in ["final_message", "duration_ms", "status", "conversation"] {
        data[field] = json!("fabricated");
        assert!(!validator.is_valid(&data), "{field}");
        data.as_object_mut().unwrap().remove(field);
    }
}
