use super::validate_evals_config;
use crate::core::{Assertion, MutationChange};
use serde_json::{Value, json};

fn base() -> Value {
    json!({
        "skill_name": "demo",
        "codebase": { "path": "." },
        "evals": [{
            "id": "e1",
            "prompt": "do the thing",
            "expected_output": "the thing is done"
        }]
    })
}

/// A config whose only assertion is the given `mutation_check`.
fn with_mutation_check(check: Value) -> Value {
    let mut config = base();
    config["evals"][0]["assertions"] = json!([check]);
    config
}

fn mutation_check(mutant: Value) -> Value {
    json!({
        "id": "catches",
        "type": "mutation_check",
        "command": "cargo test --quiet",
        "mutant": mutant
    })
}

fn replace(destination: &str, source: &str) -> Value {
    json!({ "replace": { destination: source } })
}

fn error_for(config: &Value) -> String {
    validate_evals_config(config, "evals.json")
        .unwrap_err()
        .to_string()
}

#[test]
fn accepts_a_mutation_check_with_a_replace_mutant_a_reference_a_timeout_and_a_weight() {
    let mut check = mutation_check(replace("src/pager.rs", "mutants/off-by-one/pager.rs"));
    check["reference"] = replace("src/pager.rs", "reference/pager.rs");
    check["timeout_seconds"] = json!(600);
    check["weight"] = json!(0.1);

    let parsed = validate_evals_config(&with_mutation_check(check), "evals.json").unwrap();

    let Assertion::MutationCheck(check) = &parsed.evals[0].assertions.as_ref().unwrap()[0] else {
        panic!("expected a mutation_check");
    };
    assert_eq!(check.id, "catches");
    assert_eq!(check.timeout_seconds, Some(600));
    assert_eq!(check.weight, Some(0.1));
    let MutationChange::Replace { replace } = &check.mutant else {
        panic!("expected a replace mutant");
    };
    assert_eq!(replace["src/pager.rs"], "mutants/off-by-one/pager.rs");
    assert!(check.reference.is_some());
}

#[test]
fn rejects_a_mutation_check_without_a_mutant() {
    let mut check = mutation_check(json!({}));
    check.as_object_mut().unwrap().remove("mutant");

    // The schema's `oneOf` reports the assertion that matched no variant rather
    // than the missing property, so the error points at the assertion itself.
    let error = error_for(&with_mutation_check(check));

    assert!(
        error.contains("/evals/0/assertions/0"),
        "error was: {error}"
    );
    assert!(error.contains("mutation_check"), "error was: {error}");
}

#[test]
fn rejects_an_empty_replace_map() {
    for role in ["mutant", "reference"] {
        let mut check = mutation_check(replace("src/lib.rs", "mutants/bad.rs"));
        check[role] = json!({ "replace": {} });

        let error = error_for(&with_mutation_check(check));

        assert!(error.contains("replace"), "{role}: {error}");
    }
}

#[test]
fn rejects_a_mutation_check_field_it_does_not_define() {
    for (field, value) in [
        ("matrix", json!({ "TOOLCHAIN": ["stable"] })),
        ("setup_files", json!(["holdout/test.rs"])),
        ("env", json!({ "RUST_LOG": "debug" })),
        ("expect_exit_code", json!(0)),
    ] {
        let mut check = mutation_check(replace("src/lib.rs", "mutants/bad.rs"));
        check[field] = value;

        let error = error_for(&with_mutation_check(check));

        assert!(error.contains(field), "{field}: {error}");
    }
}

#[test]
fn rejects_a_mutation_check_timeout_of_zero_and_a_negative_weight() {
    let mut zero = mutation_check(replace("src/lib.rs", "mutants/bad.rs"));
    zero["timeout_seconds"] = json!(0);
    assert!(error_for(&with_mutation_check(zero)).contains("timeout_seconds"));

    let mut negative = mutation_check(replace("src/lib.rs", "mutants/bad.rs"));
    negative["weight"] = json!(-1);
    assert!(error_for(&with_mutation_check(negative)).contains("weight"));
}

#[test]
fn rejects_a_replace_destination_that_escapes_the_environment() {
    for role in ["mutant", "reference"] {
        for destination in ["/etc/passwd", "../outside.rs", "src/../../outside.rs"] {
            let mut check = mutation_check(replace("src/lib.rs", "mutants/bad.rs"));
            check[role] = replace(destination, "mutants/bad.rs");

            let error = error_for(&with_mutation_check(check));

            assert!(
                error.contains(&format!(
                    "eval 'e1', mutation_check 'catches': {role} replace destination must be \
                     relative and stay within the task environment: {destination}"
                )),
                "{role} {destination}: {error}"
            );
        }
    }
}

#[test]
fn rejects_a_replace_destination_under_root_git_metadata() {
    for destination in [
        ".git/config",
        ".git",
        "./.git/hooks/pre-commit",
        ".GIT/config",
    ] {
        let check = mutation_check(replace(destination, "mutants/bad.rs"));

        let error = error_for(&with_mutation_check(check));

        assert!(
            error.contains(&format!(
                "eval 'e1', mutation_check 'catches': mutant replace destination '{destination}' \
                 uses reserved runner-owned Git metadata (.git) at task root"
            )),
            "{destination}: {error}"
        );
    }
}

#[test]
fn rejects_a_replace_source_that_escapes_the_evals_directory() {
    for role in ["mutant", "reference"] {
        for source in ["/etc/passwd", "../outside.rs", "mutants/../../outside.rs"] {
            let mut check = mutation_check(replace("src/lib.rs", "mutants/bad.rs"));
            check[role] = replace("src/lib.rs", source);

            let error = error_for(&with_mutation_check(check));

            assert!(
                error.contains(&format!(
                    "eval 'e1', mutation_check 'catches': {role} replace source must be relative \
                     and stay within the skill's evals directory: {source}"
                )),
                "{role} {source}: {error}"
            );
        }
    }
}

#[test]
fn rejects_a_replace_source_under_root_git_metadata() {
    for source in [".git/config", ".GIT"] {
        let check = mutation_check(replace("src/lib.rs", source));

        let error = error_for(&with_mutation_check(check));

        assert!(
            error.contains(&format!(
                "eval 'e1', mutation_check 'catches': mutant replace source '{source}' uses \
                 reserved Git metadata (.git) at the root of the evals directory"
            )),
            "{source}: {error}"
        );
    }
}

fn patch(path: &str) -> Value {
    json!({ "patch": path })
}

#[test]
fn accepts_a_patch_mutant_and_a_patch_reference() {
    let mut check = mutation_check(patch("mutants/off-by-one.patch"));
    check["reference"] = patch("reference/pager.patch");

    let parsed = validate_evals_config(&with_mutation_check(check), "evals.json").unwrap();

    let Assertion::MutationCheck(check) = &parsed.evals[0].assertions.as_ref().unwrap()[0] else {
        panic!("expected a mutation_check");
    };
    assert_eq!(
        check.mutant,
        MutationChange::Patch {
            patch: "mutants/off-by-one.patch".to_string()
        }
    );
    assert_eq!(
        check.reference,
        Some(MutationChange::Patch {
            patch: "reference/pager.patch".to_string()
        })
    );
}

#[test]
fn rejects_a_change_with_both_replace_and_patch() {
    for role in ["mutant", "reference"] {
        let mut check = mutation_check(replace("src/lib.rs", "mutants/bad.rs"));
        check[role] = json!({
            "replace": { "src/lib.rs": "mutants/bad.rs" },
            "patch": "mutants/bad.patch"
        });

        let error = error_for(&with_mutation_check(check));

        assert!(error.contains("/evals/0/assertions/0"), "{role}: {error}");
    }
}

#[test]
fn rejects_an_empty_patch_path() {
    let error = error_for(&with_mutation_check(mutation_check(patch(""))));

    assert!(error.contains("/evals/0/assertions/0"), "{error}");
}

#[test]
fn rejects_a_patch_path_that_escapes_the_evals_directory() {
    for role in ["mutant", "reference"] {
        for path in [
            "/etc/passwd",
            "../outside.patch",
            "mutants/../../outside.patch",
        ] {
            let mut check = mutation_check(patch("mutants/bad.patch"));
            check[role] = patch(path);

            let error = error_for(&with_mutation_check(check));

            assert!(
                error.contains(&format!(
                    "eval 'e1', mutation_check 'catches': {role} patch must be relative and stay \
                     within the skill's evals directory: {path}"
                )),
                "{role} {path}: {error}"
            );
        }
    }
}

#[test]
fn rejects_a_patch_under_root_git_metadata() {
    for path in [".git/mutant.patch", ".GIT", "./.git/x.patch"] {
        let error = error_for(&with_mutation_check(mutation_check(patch(path))));

        assert!(
            error.contains(&format!(
                "eval 'e1', mutation_check 'catches': mutant patch '{path}' uses reserved Git \
                 metadata (.git) at the root of the evals directory"
            )),
            "{path}: {error}"
        );
    }
}

/// Swapping an agent-visible file for a mutant is the point of the assertion,
/// so unlike a held-out `setup_files` path it may overlap `files`.
#[test]
fn accepts_a_replace_destination_that_overlaps_an_agent_visible_file() {
    let mut config = with_mutation_check(mutation_check(replace("src/lib.rs", "mutants/bad.rs")));
    config["evals"][0]["files"] = json!(["src/lib.rs", "src"]);

    validate_evals_config(&config, "evals.json").unwrap();
}
