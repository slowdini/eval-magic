//! Transcript ordering checks: expectations, write patterns and anchors.

use super::*;

#[test]
fn accepts_assistant_message_check_on_a_one_shot_eval() {
    let mut config = base();
    config["evals"][0]["assertions"] = json!([{
        "id": "asked",
        "type": "transcript_check",
        "check": "assistant_message_matches",
        "pattern": "timezone"
    }]);
    validate_evals_config(&config, "evals.json").unwrap();
}

#[test]
fn accepts_an_absent_expectation_on_both_check_kinds() {
    for check in ["tool_invocation_matches", "assistant_message_matches"] {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([{
            "id": "never",
            "type": "transcript_check",
            "check": check,
            "pattern": "git stash",
            "expect": "absent"
        }]);
        validate_evals_config(&config, "evals.json").unwrap();
    }
}

#[test]
fn rejects_an_absent_expectation_combined_with_must_precede() {
    for must_precede in ["completion_claim", "first_write", "any"] {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([{
            "id": "never",
            "type": "transcript_check",
            "check": "tool_invocation_matches",
            "pattern": "git stash",
            "expect": "absent",
            "must_precede": must_precede
        }]);
        let err = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("never"), "{err}");
        assert!(err.contains("must_precede"), "{err}");
        assert!(err.contains("absent"), "{err}");
    }
}

/// A `transcript_check` carrying `fields` beside `check` and `pattern`.
fn ordering_check(fields: Value) -> Value {
    let mut assertion = json!({
        "id": "ordered",
        "type": "transcript_check",
        "check": "tool_invocation_matches",
        "pattern": "cargo test",
    });
    for (key, value) in fields.as_object().unwrap() {
        assertion[key] = value.clone();
    }
    let mut config = base();
    config["evals"][0]["assertions"] = json!([assertion]);
    config
}

#[test]
fn rejects_an_absent_expectation_combined_with_must_follow_or_write_pattern() {
    for (field, value) in [("must_follow", "last_write"), ("write_pattern", "src/")] {
        let config = ordering_check(json!({"expect": "absent", field: value}));
        let err = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("ordered"), "{err}");
        assert!(err.contains(field), "{err}");
        assert!(err.contains("absent"), "{err}");
    }
}

#[test]
fn rejects_write_pattern_without_an_ordering_anchor() {
    for anchor in [
        json!({}),
        json!({"must_precede": "completion_claim"}),
        json!({"must_precede": "any"}),
    ] {
        let mut fields = anchor.clone();
        fields["write_pattern"] = json!("src/");
        let err = validate_evals_config(&ordering_check(fields), "evals.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("write_pattern"), "{anchor}: {err}");
        assert!(err.contains("ordered"), "{anchor}: {err}");
    }
}

#[test]
fn accepts_write_pattern_with_either_write_anchor() {
    for anchor in [
        json!({"must_precede": "first_write"}),
        json!({"must_follow": "last_write"}),
    ] {
        let mut fields = anchor.clone();
        fields["write_pattern"] = json!("(^|/)src/");
        validate_evals_config(&ordering_check(fields), "evals.json")
            .unwrap_or_else(|err| panic!("{anchor}: {err}"));
    }
}

#[test]
fn accepts_both_ordering_bounds_together() {
    let config = ordering_check(json!({
        "must_precede": "completion_claim",
        "must_follow": "last_write"
    }));
    validate_evals_config(&config, "evals.json").unwrap();
}

#[test]
fn rejects_an_invalid_write_pattern_regex() {
    let config = ordering_check(json!({"must_follow": "last_write", "write_pattern": "("}));
    let err = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(err.contains("write_pattern"), "{err}");
}

#[test]
fn rejects_an_unknown_must_follow_value() {
    let config = ordering_check(json!({"must_follow": "first_write"}));
    assert!(validate_evals_config(&config, "evals.json").is_err());
}

#[test]
fn rejects_an_unknown_expectation() {
    let mut config = base();
    config["evals"][0]["assertions"] = json!([{
        "id": "never",
        "type": "transcript_check",
        "check": "tool_invocation_matches",
        "pattern": "x",
        "expect": "sometimes"
    }]);
    assert!(validate_evals_config(&config, "evals.json").is_err());
}

#[test]
fn planning_check_rejects_empty_and_wrong_fields() {
    let mut config = base();
    let assertion = json!({
        "type": "planning_check", "id": "entry", "any_of": [{"outcome": "agent_entered"}],
        "expect": "absent", "weight": 0.5
    });
    config["evals"][0]["assertions"] = json!([assertion]);
    validate_evals_config(&config, "evals.json").unwrap();

    for routes in [
        json!([]),
        json!([{"outcome": "agent_entered", "before_project_change": "true"}]),
        json!([{"outcome": "agent_attempted", "pattern": "plan"}]),
        json!([{"outcome": "request_and_wait", "pattern": "switch", "expect": "absent"}]),
        json!([{"name": "agent_entered"}]),
    ] {
        config["evals"][0]["assertions"][0]["any_of"] = routes.clone();
        assert!(
            validate_evals_config(&config, "evals.json").is_err(),
            "{routes}"
        );
    }
}

#[test]
fn request_route_rejects_inapplicable_fields() {
    let mut config = base();
    let mut request = json!({"outcome":"request_and_wait","pattern":"(?i)switch to plan mode",
                             "source":"question_or_message","when":"user_switch_only"});
    let check = |routes: Value| json!([{"type":"planning_check","id":"entry","any_of":routes}]);
    config["evals"][0]["assertions"] = check(json!([
        {"outcome":"agent_entered","before_project_change":true}, request.clone()
    ]));
    validate_evals_config(&config, "evals.json").unwrap();

    for (field, bad) in [
        ("before_project_change", json!(true)),
        ("source", json!("message")),
        ("when", json!("any")),
        ("pattern", json!("  ")),
        ("pattern", json!("[")),
    ] {
        let mut invalid = request.clone();
        invalid[field] = bad;
        config["evals"][0]["assertions"] = check(json!([invalid]));
        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains("entry"), "{error}");
        if field == "pattern" {
            assert!(
                error.contains("planning_check") && error.contains("pattern"),
                "{error}"
            );
        }
    }
    request.as_object_mut().unwrap().remove("pattern");
    for route in [
        request,
        json!({"outcome":"draft_written","source":"question"}),
    ] {
        config["evals"][0]["assertions"] = check(json!([route]));
        assert!(validate_evals_config(&config, "evals.json").is_err());
    }
}
