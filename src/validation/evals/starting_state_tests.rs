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

fn with_state(state: Value) -> Value {
    let mut config = base();
    config["evals"][0]["starting_state"] = state;
    config
}

fn error_of(config: &Value) -> String {
    validate_evals_config(config, "evals.json")
        .unwrap_err()
        .to_string()
}

#[test]
fn a_branch_and_uncommitted_files_are_accepted() {
    let config = with_state(json!({
        "branch": "feature/shopping-list",
        "uncommitted_files": ["src/shopping/aggregate.ts", "notes/wip.md"]
    }));

    let parsed = validate_evals_config(&config, "evals.json").unwrap();

    let state = parsed.evals[0].starting_state.as_ref().unwrap();
    assert_eq!(state.branch.as_deref(), Some("feature/shopping-list"));
    assert_eq!(
        state.uncommitted_files.as_deref().unwrap(),
        ["src/shopping/aggregate.ts", "notes/wip.md"]
    );
}

#[test]
fn either_key_alone_is_accepted() {
    for state in [
        json!({ "branch": "wip" }),
        json!({ "uncommitted_files": ["notes/wip.md"] }),
    ] {
        validate_evals_config(&with_state(state.clone()), "evals.json")
            .unwrap_or_else(|error| panic!("{state}: {error}"));
    }
}

#[test]
fn a_blank_branch_is_rejected() {
    let err = error_of(&with_state(json!({ "branch": "   " })));
    assert!(
        err.contains("eval 'e1': starting_state.branch must be non-empty text"),
        "error was: {err}"
    );
}

#[test]
fn a_branch_starting_with_a_dash_is_rejected() {
    let err = error_of(&with_state(json!({ "branch": "-force" })));
    assert!(
        err.contains("eval 'e1': starting_state.branch \"-force\" must not start with '-'"),
        "error was: {err}"
    );
}

#[test]
fn an_empty_starting_state_is_rejected_by_the_schema() {
    let err = error_of(&with_state(json!({})));
    assert!(err.contains("starting_state"), "error was: {err}");
}

#[test]
fn an_empty_uncommitted_files_list_is_rejected_by_the_schema() {
    let err = error_of(&with_state(json!({ "uncommitted_files": [] })));
    assert!(
        err.contains("starting_state/uncommitted_files"),
        "error was: {err}"
    );
}

#[test]
fn an_empty_branch_string_is_rejected_by_the_schema() {
    let err = error_of(&with_state(json!({ "branch": "" })));
    assert!(err.contains("starting_state/branch"), "error was: {err}");
}

#[test]
fn an_unknown_key_in_starting_state_is_rejected() {
    let config = with_state(json!({ "branch": "wip", "staged_files": ["a"] }));
    assert!(validate_evals_config(&config, "evals.json").is_err());
}

#[test]
fn starting_state_has_no_config_level_default() {
    let mut config = base();
    config["starting_state"] = json!({ "branch": "wip" });
    assert!(validate_evals_config(&config, "evals.json").is_err());
}

#[test]
fn an_absolute_or_escaping_uncommitted_path_is_rejected() {
    for path in ["/etc/x", "../x", "a/../../x"] {
        let err = error_of(&with_state(json!({ "uncommitted_files": [path] })));
        assert!(
            err.contains(&format!(
                "eval 'e1': starting_state.uncommitted_files path must be relative and stay within the task environment: {path}"
            )),
            "{path}: {err}"
        );
    }
}

#[test]
fn an_uncommitted_path_in_dot_git_is_rejected() {
    let err = error_of(&with_state(json!({ "uncommitted_files": [".git/config"] })));
    assert!(
        err.contains(
            "eval 'e1': starting_state.uncommitted_files path '.git/config' uses reserved runner-owned Git metadata (.git) at task root"
        ),
        "error was: {err}"
    );
}

#[test]
fn an_uncommitted_path_that_overlaps_files_is_rejected() {
    let mut equal = with_state(json!({ "uncommitted_files": ["TASK.md"] }));
    equal["evals"][0]["files"] = json!(["TASK.md"]);
    let err = error_of(&equal);
    assert!(
        err.contains(
            "eval 'e1': starting_state.uncommitted_files path 'TASK.md' and files path 'TASK.md' overlap; a file is either committed in the overlay or left uncommitted, not both"
        ),
        "error was: {err}"
    );

    let mut inside = with_state(json!({ "uncommitted_files": ["notes"] }));
    inside["evals"][0]["files"] = json!(["notes/a.md"]);
    let err = error_of(&inside);
    assert!(
        err.contains("overlap; a file is either committed in the overlay or left uncommitted"),
        "a declared directory containing an overlay file: {err}"
    );
}

#[test]
fn an_uncommitted_path_that_overlaps_command_check_setup_files_is_rejected() {
    let mut config = with_state(json!({ "uncommitted_files": ["holdout/test.txt"] }));
    config["evals"][0]["assertions"] = json!([{
        "id": "held-out",
        "type": "command_check",
        "setup_files": ["holdout/test.txt"],
        "command": "test -f holdout/test.txt"
    }]);

    let err = error_of(&config);

    assert!(
        err.contains("held-out setup paths must be disjoint from agent-visible files"),
        "error was: {err}"
    );
}
