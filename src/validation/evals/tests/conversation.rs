//! Scripted turns, responders and plan modes.

use super::*;

#[test]
fn accepts_ordered_scripted_follow_up_turns() {
    let mut config = base();
    config["evals"][0]["turns"] = json!([
        {
            "prompt": "Which users are affected?",
            "deliver_when": "always"
        },
        {
            "prompt": "They are all in US timezones and this is a date-only field.",
            "deliver_when": "agent_asks",
            "agent_response_matches": "(?i)(time ?zone|date-only)"
        }
    ]);

    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    let turns = parsed.evals[0].turns.as_ref().unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].prompt, "Which users are affected?");
    assert_eq!(turns[0].deliver_when, crate::core::DeliverWhen::Always);
    assert_eq!(turns[1].deliver_when, crate::core::DeliverWhen::AgentAsks);
    assert_eq!(
        turns[1].agent_response_matches.as_deref(),
        Some("(?i)(time ?zone|date-only)")
    );
}

#[test]
fn rejects_invalid_scripted_turn_shapes() {
    for (turn, expected) in [
        (json!({"prompt": "", "deliver_when": "always"}), "prompt"),
        (
            json!({"prompt": "answer", "deliver_when": "sometimes"}),
            "deliver_when",
        ),
        (
            json!({
                "prompt": "answer",
                "deliver_when": "always",
                "agent_response_matches": "topic"
            }),
            "agent_response_matches",
        ),
        (
            json!({
                "prompt": "answer",
                "deliver_when": "agent_asks",
                "agent_response_matches": "("
            }),
            "agent_response_matches",
        ),
    ] {
        let mut config = base();
        config["evals"][0]["turns"] = json!([turn]);
        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{expected}: {error}");
    }
}

#[test]
fn accepts_an_eval_declaring_only_a_responder() {
    let mut config = base();
    config["evals"][0]["responder"] = json!({ "type": "llm", "max_turns": 3 });

    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    let responder = parsed.evals[0].responder.as_ref().unwrap();
    assert_eq!(responder.kind, crate::core::ResponderKind::Llm);
    assert_eq!(responder.max_turns, Some(3));
}

/// The two ways to drive a conversation are alternatives, not layers: a
/// scripted array says exactly what the user says, a responder derives it.
#[test]
fn rejects_responder_and_turns_together() {
    let mut config = base();
    config["evals"][0]["responder"] = json!({ "type": "llm" });
    config["evals"][0]["turns"] = json!([{ "prompt": "go on", "deliver_when": "always" }]);

    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();

    assert!(error.contains("responder"), "{error}");
    assert!(error.contains("turns"), "{error}");
}

/// A plan-only eval stops the moment its plan is presented, so scripted
/// follow-ups could never be delivered. Saying so beats silently dropping
/// turns the author wrote.
#[test]
fn rejects_plan_only_with_scripted_turns() {
    let mut config = base();
    config["evals"][0]["plan_mode"] = json!("plan_only");
    config["evals"][0]["turns"] = json!([{ "prompt": "go on", "deliver_when": "always" }]);

    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();

    assert!(error.contains("plan_only"), "{error}");
    assert!(error.contains("turns"), "{error}");
}

/// A responder is still welcome on a plan-only eval: it answers the agent's
/// questions during the planning phase, which is the phase that runs.
#[test]
fn accepts_plan_only_with_a_responder() {
    let mut config = base();
    config["evals"][0]["plan_mode"] = json!("plan_only");
    config["evals"][0]["responder"] = json!({ "type": "llm" });

    validate_evals_config(&config, "evals.json").expect("a plan-only eval may have a responder");
}

/// Plan-then-act still scripts follow-ups after the approval, so it keeps
/// working exactly as it did.
#[test]
fn accepts_plan_then_act_with_scripted_turns() {
    let mut config = base();
    config["evals"][0]["plan_mode"] = json!(true);
    config["evals"][0]["turns"] = json!([{ "prompt": "go on", "deliver_when": "always" }]);

    validate_evals_config(&config, "evals.json")
        .expect("a plan-then-act eval scripts turns after its approval");
}

/// A run either writes its own plan or is handed one. Declaring both asks
/// the agent to plan from scratch while holding a plan it was already given.
#[test]
fn rejects_plan_source_together_with_plan_mode() {
    let mut config = base();
    config["evals"][0]["plan_mode"] = json!(true);
    config["evals"][0]["plan_source"] = json!("plans/add-cache.md");

    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();

    assert!(error.contains("plan_source"), "{error}");
    assert!(error.contains("plan_mode"), "{error}");
}

/// A misspelled `plan_mode` is the schema's error to report, so the
/// exclusivity check must not claim the eval declared plan mode and mask it.
#[test]
fn an_unknown_plan_mode_spelling_is_reported_as_such_beside_a_plan_source() {
    let mut config = base();
    config["evals"][0]["plan_mode"] = json!("planning");
    config["evals"][0]["plan_source"] = json!("plans/add-cache.md");

    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();

    assert!(
        error.contains("plan_then_act") || error.contains("plan_only"),
        "the spelling is the problem to report: {error}"
    );
}

/// On its own, a plan source is an ordinary act-mode eval.
#[test]
fn accepts_a_plan_source_without_plan_mode() {
    let mut config = base();
    config["evals"][0]["plan_source"] = json!("plans/add-cache.md");

    validate_evals_config(&config, "evals.json").expect("an eval handed a plan runs in act mode");
}

/// A bound of zero would dispatch turn 1 and refuse to answer anything,
/// which is a one-shot eval written the long way round.
#[test]
fn rejects_a_zero_max_turns() {
    let mut config = base();
    config["evals"][0]["responder"] = json!({ "type": "llm", "max_turns": 0 });

    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();

    assert!(error.contains("max_turns"), "{error}");
}

#[test]
fn assistant_message_matches_accepts_a_responder_eval() {
    let mut config = base();
    config["evals"][0]["responder"] = json!({ "type": "llm" });
    config["evals"][0]["assertions"] = json!([{
        "id": "asked",
        "type": "transcript_check",
        "check": "assistant_message_matches",
        "pattern": "timezone"
    }]);

    validate_evals_config(&config, "evals.json").unwrap();
}

#[test]
fn rejects_an_empty_scripted_turns_array() {
    let mut config = base();
    config["evals"][0]["turns"] = json!([]);
    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(error.contains("turns"), "{error}");
}

#[test]
fn scripted_plan_mode_preserves_only_the_authored_selection() {
    let mut config = base();
    let eval = &mut config["evals"][0];
    eval["interaction"] = json!({});
    eval["plan_mode"] = json!(false);
    eval["turns"] = json!([
        {"prompt":"First clarify the scope.", "deliver_when":"always"},
        {"prompt":"Yes, please plan.", "deliver_when":"agent_asks",
         "agent_response_matches":"(?i)plan", "mode":"plan"}
    ]);
    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    let turns = serde_json::to_value(&parsed.evals[0].turns).unwrap();
    assert_eq!(turns, config["evals"][0]["turns"]);
}

#[test]
fn scripted_plan_mode_requires_one_interactive_planning_phase() {
    let plan = json!({"prompt":"Please plan.", "deliver_when":"always", "mode":"plan"});
    for (extra, expected) in [
        (json!({}), "interaction"),
        (json!({"interaction":{}, "plan_mode":true}), "plan_mode"),
        (
            json!({"interaction":{}, "plan_mode":"plan_then_act"}),
            "plan_mode",
        ),
        (
            json!({"interaction":{}, "plan_mode":"plan_only"}),
            "plan_mode",
        ),
        (
            json!({"interaction":{}, "plan_source":"plan.md"}),
            "plan_source",
        ),
        (json!({"interaction":{}, "turns":[plan, plan]}), "turns[1]"),
    ] {
        let mut config = base();
        let eval = &mut config["evals"][0];
        eval["turns"] = json!([plan]);
        eval.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let err = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("e1") && err.contains(expected),
            "{expected}: {err}"
        );
    }
}

#[test]
fn scripted_plan_mode_rejects_unknown_modes_including_default() {
    for mode in [
        json!("default"),
        json!("act"),
        json!("Plan"),
        json!(null),
        json!(true),
    ] {
        let mut config = base();
        let eval = &mut config["evals"][0];
        eval["interaction"] = json!({});
        eval["turns"] = json!([{"prompt":"Go.", "deliver_when":"always", "mode":mode}]);
        let err = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("mode"), "{mode}: {err}");
    }
}
