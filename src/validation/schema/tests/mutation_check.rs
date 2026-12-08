//! The `mutation-check` result schema and the `mutation_check` grader in `grading.json`.

use super::{SchemaName, Value, json, validate_against_schema};

fn stage(exit_code: Value) -> Value {
    json!({ "exit_code": exit_code, "stdout": "", "stderr": "" })
}

fn killed() -> Value {
    json!({
        "id": "catches-off-by-one",
        "passed": true,
        "evidence": "mutant killed: the command exited 101 with the mutant applied",
        "reference": stage(json!(0)),
        "mutant": stage(json!(101)),
        "definition_digest": "a",
        "run_record_digest": "b",
        "sources_digest": "c"
    })
}

fn is_valid(data: &Value) -> bool {
    validate_against_schema::<Value>(SchemaName::MutationCheck, data, "mutation-check.json").is_ok()
}

#[test]
fn mutation_check_schema_accepts_a_killed_result_and_an_unverifiable_one() {
    assert!(is_valid(&killed()));

    for kind in ["timed_out", "could_not_run", "inconclusive"] {
        let mut result = killed();
        result["passed"] = json!(false);
        result["unverifiable"] = json!(kind);
        result["mutant"] = stage(json!(null));
        assert!(is_valid(&result), "{kind} should validate");
    }
}

#[test]
fn mutation_check_schema_rejects_an_unverifiable_result_that_passed() {
    let mut result = killed();
    result["unverifiable"] = json!("inconclusive");

    assert!(!is_valid(&result));
}

#[test]
fn mutation_check_schema_rejects_a_pass_without_a_mutant_record() {
    let mut result = killed();
    result.as_object_mut().unwrap().remove("mutant");

    assert!(!is_valid(&result));
}

#[test]
fn mutation_check_schema_rejects_missing_digests_and_unknown_fields() {
    for digest in ["definition_digest", "run_record_digest", "sources_digest"] {
        let mut result = killed();
        result.as_object_mut().unwrap().remove(digest);
        assert!(!is_valid(&result), "{digest} is required");
    }

    let mut result = killed();
    result["setup_digest"] = json!("d");
    assert!(!is_valid(&result));
}

#[test]
fn mutation_check_schema_rejects_the_evidence_incomplete_marker() {
    let mut result = killed();
    result["passed"] = json!(false);
    result["unverifiable"] = json!("evidence_incomplete");

    assert!(!is_valid(&result));
}

#[test]
fn grading_schema_accepts_the_mutation_check_grader() {
    let grading = json!({
        "assertion_results": [{
            "id": "catches-off-by-one",
            "passed": true,
            "evidence": "mutant killed: the command exited 101 with the mutant applied",
            "confidence": 1.0,
            "grader": "mutation_check",
            "weight": 0.1
        }],
        "summary": { "passed": 1, "failed": 0, "total": 1, "pass_rate": 1.0 }
    });

    validate_against_schema::<Value>(SchemaName::Grading, &grading, "grading.json").unwrap();
}

/// An `evals.json` whose one assertion is a `mutation_check` with the given `mutant`.
fn evals_with_mutant(mutant: Value) -> Value {
    json!({
        "skill_name": "demo",
        "codebase": { "path": "." },
        "evals": [{
            "id": "e1",
            "prompt": "p",
            "expected_output": "o",
            "assertions": [{
                "id": "catches",
                "type": "mutation_check",
                "command": "cargo test",
                "mutant": mutant
            }]
        }]
    })
}

#[test]
fn evals_schema_accepts_either_form_of_a_change_and_rejects_both_or_neither() {
    let accepted = |mutant: Value| {
        validate_against_schema::<Value>(
            SchemaName::Evals,
            &evals_with_mutant(mutant),
            "evals.json",
        )
        .is_ok()
    };

    assert!(accepted(
        json!({ "replace": { "src/a.rs": "mutants/a.rs" } })
    ));
    assert!(accepted(json!({ "patch": "mutants/a.patch" })));
    assert!(!accepted(json!({
        "replace": { "src/a.rs": "mutants/a.rs" },
        "patch": "mutants/a.patch"
    })));
    assert!(!accepted(json!({})));
    assert!(!accepted(json!({ "patch": "" })));
    assert!(!accepted(json!({ "patch": ["mutants/a.patch"] })));
    assert!(!accepted(json!({ "diff": "mutants/a.patch" })));
}
