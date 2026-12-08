use super::validate_evals_config;
use serde_json::{Value, json};

fn base() -> Value {
    json!({
        "skill_name": "demo",
        "codebase": { "path": "." },
        "evals": [
            {
                "id": "e1",
                "prompt": "do the thing",
                "expected_output": "the thing is done"
            }
        ]
    })
}

fn error_of(config: &Value) -> String {
    validate_evals_config(config, "evals.json")
        .unwrap_err()
        .to_string()
}

#[test]
fn a_blank_baseline_check_command_is_rejected_at_config_and_eval_level() {
    let mut config = base();
    config["baseline_check"] = json!({ "command": "   " });
    let err = error_of(&config);
    assert!(
        err.contains("baseline_check: command must contain non-whitespace text"),
        "error was: {err}"
    );

    let mut config = base();
    config["evals"][0]["baseline_check"] = json!({ "command": "\t\n" });
    let err = error_of(&config);
    assert!(
        err.contains("eval 'e1', baseline_check: command must contain non-whitespace text"),
        "error was: {err}"
    );
}

#[test]
fn a_zero_timeout_is_rejected_by_the_schema() {
    let mut config = base();
    config["baseline_check"] = json!({ "command": "true", "timeout_seconds": 0 });
    let err = error_of(&config);
    assert!(
        err.contains("baseline_check/timeout_seconds"),
        "error was: {err}"
    );
}

#[test]
fn an_unknown_key_in_baseline_check_is_rejected() {
    let mut config = base();
    config["baseline_check"] = json!({ "command": "true", "expect_exit_code": 1 });
    assert!(validate_evals_config(&config, "evals.json").is_err());

    let mut config = base();
    config["evals"][0]["baseline_check"] = json!({ "command": "true", "env": {} });
    assert!(validate_evals_config(&config, "evals.json").is_err());
}

#[test]
fn a_config_default_and_an_eval_override_are_accepted() {
    let mut config = base();
    config["baseline_check"] = json!({ "command": "npm run lint", "timeout_seconds": 90 });
    config["evals"][0]["baseline_check"] = json!({ "command": "npm run typecheck" });

    let parsed = validate_evals_config(&config, "evals.json").unwrap();

    let default = parsed.baseline_check.as_ref().unwrap();
    assert_eq!(default.command, "npm run lint");
    assert_eq!(default.timeout_seconds, Some(90));
    let own = parsed.evals[0].baseline_check.as_ref().unwrap();
    assert_eq!(own.command, "npm run typecheck");
    assert_eq!(own.timeout_seconds, None);
}
