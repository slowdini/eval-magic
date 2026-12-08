use super::*;
use serde_json::{Value, json};

fn eval_from(value: Value) -> Eval {
    let mut base = json!({"id": "e1", "prompt": "p", "expected_output": "o"});
    base.as_object_mut()
        .unwrap()
        .extend(value.as_object().unwrap().clone());
    serde_json::from_value(base).unwrap()
}

fn config_with(setup: Option<Value>, evals: Vec<Eval>) -> EvalsConfig {
    let mut config = json!({"skill_name": "s", "evals": evals});
    if let Some(setup) = setup {
        config["setup"] = setup;
    }
    serde_json::from_value(config).unwrap()
}

#[test]
fn setup_for_prefers_the_eval_over_the_config_default() {
    let eval = eval_from(json!({"setup": {"command": "own"}}));
    let config = config_with(Some(json!({"command": "default"})), vec![eval.clone()]);

    assert_eq!(config.setup_for(&eval).unwrap().command, "own");
}

#[test]
fn setup_for_falls_back_to_the_config_default() {
    let eval = eval_from(json!({}));
    let config = config_with(Some(json!({"command": "default"})), vec![eval.clone()]);

    assert_eq!(config.setup_for(&eval).unwrap().command, "default");
    let bare = config_with(None, vec![eval.clone()]);
    assert!(bare.setup_for(&eval).is_none());
}
