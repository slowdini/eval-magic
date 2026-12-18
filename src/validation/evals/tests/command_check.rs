//! Command-check assertions: timeout, exit codes, environment and setup paths.

use super::*;

#[test]
fn command_result_only_accepts_working_and_committed() {
    for mode in [
        json!("working"),
        json!("committed"),
        json!("root"),
        Value::Null,
        json!({"working": null}),
        json!(5),
    ] {
        let mut config = base();
        let assertion =
            json!({"id": "c", "type": "command_check", "command": "cargo test", "result": mode});
        config["evals"][0]["assertions"] = json!([assertion]);
        let typed = serde_json::from_value::<Assertion>(assertion.clone());
        let validated = validate_evals_config(&config, "evals.json");
        if mode == "working" || mode == "committed" {
            validated.unwrap();
            assert_eq!(serde_json::to_value(typed.unwrap()).unwrap(), assertion);
        } else {
            assert!(validated.is_err(), "{mode}");
            assert!(typed.is_err(), "{mode}");
        }
    }
}

#[test]
fn result_selection_is_specific_to_command_checks() {
    let mut config = base();
    config["evals"][0]["assertions"] = json!([{
        "id": "mutant", "type": "mutation_check", "command": "cargo test",
        "mutant": {"patch": "mutant.patch"}, "result": "working"
    }]);
    assert!(validate_evals_config(&config, "evals.json").is_err());
}

#[test]
fn accepts_command_check_with_optional_setup_stdout_and_exit_code() {
    let mut config = base();
    config["evals"][0]["assertions"] = json!([
        {
            "id": "default-exit",
            "type": "command_check",
            "command": "cargo test"
        },
        {
            "id": "full",
            "type": "command_check",
            "setup_files": ["holdout/test.rs"],
            "command": "cargo test --test holdout",
            "expect_exit_code": 2,
            "expect_stdout": "2 tests passed"
        }
    ]);

    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    let assertions = parsed.evals[0].assertions.as_ref().unwrap();
    let crate::core::Assertion::CommandCheck(defaulted) = &assertions[0] else {
        panic!("expected command_check");
    };
    assert_eq!(defaulted.expect_exit_code, 0);
    let crate::core::Assertion::CommandCheck(full) = &assertions[1] else {
        panic!("expected command_check");
    };
    assert_eq!(
        full.setup_files.as_deref(),
        Some(&["holdout/test.rs".into()][..])
    );
    assert_eq!(full.expect_exit_code, 2);
    assert_eq!(full.expect_stdout.as_deref(), Some("2 tests passed"));
}

#[test]
fn accepts_command_check_environment_and_matrix() {
    let mut config = base();
    config["evals"][0]["assertions"] = json!([{
        "id": "timezone-matrix",
        "type": "command_check",
        "command": "bun test",
        "env": {
            "CI": "1",
            "EMPTY": "",
            "TZ": "UTC"
        },
        "matrix": {
            "LOCALE": ["en_US", "de_DE"],
            "MODE": ["", "strict"],
            "TZ": ["UTC", "America/Los_Angeles"]
        }
    }]);

    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    let crate::core::Assertion::CommandCheck(check) =
        &parsed.evals[0].assertions.as_ref().unwrap()[0]
    else {
        panic!("expected command_check");
    };
    assert_eq!(check.env.as_ref().unwrap()["CI"], "1");
    assert_eq!(check.env.as_ref().unwrap()["EMPTY"], "");
    assert_eq!(check.matrix.as_ref().unwrap()["MODE"][0], "");
    assert_eq!(
        check.matrix.as_ref().unwrap()["TZ"],
        ["UTC", "America/Los_Angeles"]
    );
}

#[test]
fn accepts_command_check_timeout_and_unverifiable_exit_code() {
    let mut config = base();
    config["evals"][0]["assertions"] = json!([{
        "id": "suite-green",
        "type": "command_check",
        "command": "npm test --silent",
        "timeout_seconds": 600,
        "unverifiable_exit_code": 125
    }]);

    let parsed = validate_evals_config(&config, "evals.json").unwrap();
    let Assertion::CommandCheck(check) = &parsed.evals[0].assertions.as_ref().unwrap()[0] else {
        panic!("expected command_check");
    };
    assert_eq!(check.timeout_seconds, Some(600));
    assert_eq!(check.unverifiable_exit_code, Some(125));
}

#[test]
fn rejects_a_command_check_timeout_of_zero() {
    let mut config = base();
    let assertion = |timeout: u32| {
        json!([{
            "id": "c",
            "type": "command_check",
            "command": "cargo test",
            "timeout_seconds": timeout
        }])
    };
    // The same assertion with a positive timeout is valid, so the zero is the cause.
    config["evals"][0]["assertions"] = assertion(1);
    validate_evals_config(&config, "evals.json").unwrap();

    config["evals"][0]["assertions"] = assertion(0);
    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(error.contains("timeout_seconds"), "error was: {error}");
}

#[test]
fn rejects_an_unverifiable_exit_code_equal_to_the_expected_exit_code() {
    let mut config = base();
    let assertion = |unverifiable_exit_code: u32| {
        json!([{
            "id": "gate",
            "type": "command_check",
            "command": "run-gate",
            "expect_exit_code": 125,
            "unverifiable_exit_code": unverifiable_exit_code
        }])
    };
    // A different declared code is valid, so the equality is the cause.
    config["evals"][0]["assertions"] = assertion(126);
    validate_evals_config(&config, "evals.json").unwrap();

    config["evals"][0]["assertions"] = assertion(125);
    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(
            "eval 'e1', command_check 'gate': unverifiable_exit_code 125 equals \
             expect_exit_code; a command cannot both succeed and be unable to run"
        ),
        "error was: {error}"
    );
}

#[test]
fn rejects_invalid_command_check_environment_names_and_nul_values() {
    for (field, value) in [
        ("env", json!({ "BAD=NAME": "value" })),
        ("env", json!({ "GOOD_NAME": "bad\u{0}value" })),
        ("matrix", json!({ "BAD=NAME": ["value"] })),
        ("matrix", json!({ "GOOD_NAME": ["bad\u{0}value"] })),
    ] {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([{
            "id": "environment",
            "type": "command_check",
            "command": "true",
            field: value
        }]);

        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains(field), "{field}: {error}");
        assert!(error.contains("environment"), "{field}: {error}");
    }
}

#[test]
fn rejects_empty_or_duplicate_command_check_environment_collections() {
    for (field, value) in [
        ("env", json!({})),
        ("matrix", json!({})),
        ("matrix", json!({ "TZ": [] })),
        ("matrix", json!({ "TZ": ["UTC", "UTC"] })),
    ] {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([{
            "id": "environment",
            "type": "command_check",
            "command": "true",
            field: value
        }]);

        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains(field), "{field}: {error}");
    }
}

#[test]
fn rejects_non_string_command_check_environment_values() {
    for (field, value) in [
        ("env", json!({ "CI": 1 })),
        ("env", json!({ "CI": null })),
        ("matrix", json!({ "TZ": ["UTC", 1] })),
        ("matrix", json!({ "TZ": "UTC" })),
    ] {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([{
            "id": "environment",
            "type": "command_check",
            "command": "true",
            field: value
        }]);

        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains(field), "{field}: {error}");
    }
}

fn with_command_check(files: &[&str], setup_files: &[&str]) -> Value {
    let mut config = base();
    config["evals"][0]["files"] = json!(files);
    config["evals"][0]["assertions"] = json!([{
        "id": "held-out",
        "type": "command_check",
        "setup_files": setup_files,
        "command": "test -f holdout/test.txt"
    }]);
    config
}

#[test]
fn rejects_exact_visible_and_setup_file_overlap() {
    let config = with_command_check(&["holdout/test.txt"], &["holdout/test.txt"]);
    let err = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(err.contains("overlap"), "error was: {err}");
    assert!(err.contains("holdout/test.txt"), "error was: {err}");
}

#[test]
fn rejects_visible_directory_ancestor_of_setup_file() {
    let config = with_command_check(&["holdout"], &["holdout/test.txt"]);
    let err = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(err.contains("overlap"), "error was: {err}");
    assert!(err.contains("holdout"), "error was: {err}");
}

#[test]
fn rejects_setup_directory_ancestor_of_visible_file() {
    let config = with_command_check(&["src/main.rs"], &["src"]);
    let err = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(err.contains("overlap"), "error was: {err}");
    assert!(err.contains("src"), "error was: {err}");
}

#[test]
fn rejects_absolute_and_escaping_setup_paths() {
    for setup in ["/tmp/holdout.txt", "../holdout.txt", "holdout/../../escape"] {
        let config = with_command_check(&["src/main.rs"], &[setup]);
        let err = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("setup_files"), "{setup}: {err}");
        assert!(err.contains("relative"), "{setup}: {err}");
    }
}

#[test]
fn accepts_disjoint_visible_and_setup_paths() {
    let config = with_command_check(&["src/main.rs"], &["holdout/test.txt"]);
    validate_evals_config(&config, "evals.json").unwrap();
}

#[test]
fn rejects_setup_path_under_root_git_metadata() {
    for setup in [
        ".git/config",
        ".git",
        "./.git/hooks/pre-commit",
        ".GIT/config",
    ] {
        let config = with_command_check(&["src/main.rs"], &[setup]);
        let err = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("'e1'"), "{setup}: {err}");
        assert!(err.contains("'held-out'"), "{setup}: {err}");
        assert!(err.contains(setup), "{setup}: {err}");
        assert!(err.contains(".git"), "{setup}: {err}");
    }
}

#[test]
fn accepts_setup_paths_that_only_resemble_git_metadata() {
    for setup in [
        ".github/workflows/x.yml",
        "src/.gitkeep",
        "holdout/.git/config",
    ] {
        let config = with_command_check(&["src/main.rs"], &[setup]);
        validate_evals_config(&config, "evals.json")
            .unwrap_or_else(|error| panic!("{setup} should be accepted: {error}"));
    }
}
