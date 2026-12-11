//! Top-level evals config: skill trigger flags, files root, eval ids and the eval list.

use super::*;

#[test]
fn accepts_a_boolean_skill_should_trigger() {
    let mut config = base();
    config["evals"][0]["skill_should_trigger"] = json!(false);
    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    assert_eq!(parsed.evals[0].skill_should_trigger, Some(false));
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
