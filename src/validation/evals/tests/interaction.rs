//! The `interaction` opt-in: mid-session questions and plan approvals.

use super::*;
use crate::core::PlanPolicy;

fn with_interaction(interaction: Value) -> Value {
    let mut config = base();
    config["evals"][0]["interaction"] = interaction;
    config
}

fn rejection(config: &Value) -> String {
    validate_evals_config(config, "evals.json")
        .unwrap_err()
        .to_string()
}

#[test]
fn an_empty_interaction_opts_in_with_defaults() {
    let parsed = validate_evals_config(&with_interaction(json!({})), "evals.json").unwrap();
    let interaction = parsed.evals[0].interaction.as_ref().unwrap();

    assert!(interaction.answers.is_empty());
    assert_eq!(interaction.plan, PlanPolicy::Approve {});
    assert_eq!(interaction.max_replies(), 8);
    assert_eq!(
        validate_evals_config(&base(), "evals.json").unwrap().evals[0].interaction,
        None
    );
}

#[test]
fn accepts_scripted_answers_beside_turns_and_a_plan_revision() {
    let mut config = with_interaction(json!({
        "answers": [
            {"reply": "French please.", "question_matches": "(?i)language"},
            {"reply": "Formal."}
        ],
        "plan": {"type": "revise_once", "feedback": "Also print a second line."},
        "max_replies": 3
    }));
    config["evals"][0]["plan_mode"] = json!(true);
    config["evals"][0]["turns"] = json!([{"prompt": "go on", "deliver_when": "always"}]);

    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    let interaction = parsed.evals[0].interaction.as_ref().unwrap();
    assert_eq!(interaction.answers[0].reply, "French please.");
    assert_eq!(
        interaction.answers[0].question_matches.as_deref(),
        Some("(?i)language")
    );
    assert_eq!(interaction.answers[1].question_matches, None);
    assert_eq!(
        interaction.plan,
        PlanPolicy::ReviseOnce {
            feedback: "Also print a second line.".into()
        }
    );
    assert_eq!(interaction.max_replies(), 3);
}

#[test]
fn rejects_interactions_that_could_not_be_carried_out() {
    for (interaction, expected) in [
        (json!({"answers": [{"reply": " \n"}]}), "reply"),
        (
            json!({"answers": [{"reply": "Yes.", "question_matches": "("}]}),
            "question_matches",
        ),
        (
            json!({"plan": {"type": "revise_once", "feedback": "  "}}),
            "feedback",
        ),
        (json!({"plan": {"type": "revise_once"}}), "plan"),
        (
            json!({"plan": {"type": "approve", "feedback": "More."}}),
            "plan",
        ),
        (json!({"plan": {"type": "maybe"}}), "plan"),
        (json!({"max_replies": 0}), "max_replies"),
        (json!({"answer": []}), "answer"),
    ] {
        let error = rejection(&with_interaction(interaction.clone()));
        assert!(error.contains(expected), "{interaction}: {error}");
    }
}

/// Without a responder nobody could review the plan, so every plan would be declined.
#[test]
fn a_plan_reviewed_by_the_responder_needs_a_responder() {
    let mut config = with_interaction(json!({"plan": {"type": "ask_responder"}}));

    let error = rejection(&config);
    assert!(error.contains("ask_responder"), "{error}");
    assert!(error.contains("'responder'"), "{error}");

    config["evals"][0]["responder"] = json!({"type": "llm"});
    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    assert_eq!(
        parsed.evals[0].interaction.as_ref().unwrap().plan,
        PlanPolicy::AskResponder {}
    );
}

/// Approving a plan mid-session starts the implementation, which a plan-only eval must not do.
#[test]
fn rejects_interaction_on_a_plan_only_eval() {
    let mut config = with_interaction(json!({}));
    config["evals"][0]["plan_mode"] = json!("plan_only");

    let error = rejection(&config);
    assert!(error.contains("interaction"), "{error}");
    assert!(error.contains("plan_only"), "{error}");
}
