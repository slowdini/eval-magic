//! Top-level evals config: skill trigger flags, files root, eval ids and the eval list.

use super::*;
use crate::core::SkillTrigger;

#[test]
fn accepts_a_boolean_skill_should_trigger() {
    let mut config = base();
    config["evals"][0]["skill_should_trigger"] = json!(false);
    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    assert_eq!(
        parsed.evals[0].skill_should_trigger,
        Some(SkillTrigger::NotExpected)
    );
}

#[test]
fn a_null_skill_should_trigger_parses_as_observed() {
    let mut config = base();
    config["skill_name"] = json!(["demo", "helper"]);
    config["evals"][0]["skill_should_trigger"] = json!(null);
    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    assert_eq!(
        parsed.evals[0].skill_should_trigger,
        Some(SkillTrigger::Observed)
    );
    assert_eq!(parsed.evals[0].skill_trigger(), SkillTrigger::Observed);

    let round_trip = serde_json::to_value(&parsed).unwrap();
    assert!(round_trip["evals"][0]["skill_should_trigger"].is_null());
    assert!(
        round_trip["evals"][0]
            .as_object()
            .unwrap()
            .contains_key("skill_should_trigger")
    );
    let reparsed = validate_evals_config(&round_trip, "evals.json").unwrap();
    assert_eq!(reparsed, parsed);
}

#[test]
fn a_true_skill_should_trigger_parses_as_expected() {
    let mut config = base();
    config["evals"][0]["skill_should_trigger"] = json!(true);
    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    assert_eq!(
        parsed.evals[0].skill_should_trigger,
        Some(SkillTrigger::Expected)
    );
}

#[test]
fn a_single_skill_treatment_rejects_an_observed_eval() {
    let mut config = base();
    config["evals"][0]["skill_should_trigger"] = json!(null);
    let err = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains(
            "eval 'e1': skill_should_trigger: null records which skills fire, so it needs a multi-skill treatment (skill_name as a list)"
        ),
        "error was: {err}"
    );
}

#[test]
fn accepts_evals_with_no_skill_should_trigger() {
    let config = base();
    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    assert_eq!(parsed.skill_name, "demo");
    assert_eq!(parsed.evals[0].skill_should_trigger, None);
}

#[test]
fn rejects_an_empty_files_root() {
    let mut config = base();
    config["evals"][0]["files_root"] = json!("");

    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();

    assert!(error.contains("files_root"), "error was: {error}");
}

#[test]
fn rejects_a_non_boolean_skill_should_trigger() {
    let mut config = base();
    config["evals"][0]["skill_should_trigger"] = json!("false");
    let err = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(err.contains("skill_should_trigger"), "error was: {err}");
}

#[test]
fn rejects_a_non_kebab_case_id() {
    let mut config = base();
    config["evals"][0]["id"] = json!("Not Kebab");
    assert!(validate_evals_config(&config, "evals.json").is_err());
}

#[test]
fn rejects_duplicate_eval_ids() {
    let mut config = base();
    let dup = config["evals"][0].clone();
    config["evals"] = json!([dup.clone(), dup]);
    let err = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(err.contains("duplicate"), "error was: {err}");
}

#[test]
fn rejects_an_empty_evals_array() {
    let mut config = base();
    config["evals"] = json!([]);
    assert!(validate_evals_config(&config, "evals.json").is_err());
}
