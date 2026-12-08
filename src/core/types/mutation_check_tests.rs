use super::*;
use serde_json::json;

fn sorted_keys(value: &serde_json::Value) -> Vec<&str> {
    let mut keys: Vec<&str> = value
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    keys
}

#[test]
fn a_mutation_check_round_trips_and_omits_unset_optionals() {
    let minimal: Assertion = serde_json::from_value(json!({
        "id": "catches-off-by-one",
        "type": "mutation_check",
        "command": "cargo test --quiet",
        "mutant": { "replace": { "src/pager.rs": "mutants/off-by-one/pager.rs" } }
    }))
    .unwrap();
    assert_eq!(
        sorted_keys(&serde_json::to_value(&minimal).unwrap()),
        ["command", "id", "mutant", "type"]
    );
    assert_eq!(minimal.weight(), None);

    let full_json = json!({
        "id": "catches-off-by-one",
        "type": "mutation_check",
        "command": "cargo test --quiet",
        "mutant": { "replace": { "src/pager.rs": "mutants/off-by-one/pager.rs" } },
        "reference": { "replace": { "src/pager.rs": "reference/pager.rs" } },
        "timeout_seconds": 600,
        "weight": 0.1
    });
    let full: Assertion = serde_json::from_value(full_json.clone()).unwrap();
    let Assertion::MutationCheck(check) = &full else {
        panic!("expected the mutation_check variant");
    };
    assert_eq!(check.timeout_seconds, Some(600));
    assert_eq!(full.weight(), Some(0.1));
    assert_eq!(serde_json::to_value(&full).unwrap(), full_json);
}

#[test]
fn a_mutation_change_serializes_as_a_bare_replace_object() {
    let change = MutationChange::Replace {
        replace: BTreeMap::from([("src/a.rs".to_string(), "mutants/a.rs".to_string())]),
    };

    assert_eq!(
        serde_json::to_value(&change).unwrap(),
        json!({ "replace": { "src/a.rs": "mutants/a.rs" } })
    );
}

#[test]
fn a_patch_change_round_trips_and_serializes_as_a_bare_patch_object() {
    let authored = json!({ "patch": "mutants/off-by-one.patch" });

    let change: MutationChange = serde_json::from_value(authored.clone()).unwrap();

    assert_eq!(
        change,
        MutationChange::Patch {
            patch: "mutants/off-by-one.patch".to_string()
        }
    );
    assert_eq!(serde_json::to_value(&change).unwrap(), authored);
}

#[test]
fn a_change_with_neither_key_fails_to_parse() {
    for authored in [json!({}), json!({ "diff": "mutants/a.patch" })] {
        assert!(
            serde_json::from_value::<MutationChange>(authored.clone()).is_err(),
            "{authored} must not parse as a change"
        );
    }
}

#[test]
fn the_mutation_check_grader_serializes_in_snake_case() {
    assert_eq!(
        serde_json::to_value(Grader::MutationCheck).unwrap(),
        json!("mutation_check")
    );
}
