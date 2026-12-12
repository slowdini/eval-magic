use super::*;

/// A run with `--bootstrap` names the conditions the file reached; a run without one keeps the
/// provenance table exactly as it was, with no row for a setting that did not apply.
#[test]
fn names_the_bootstrap_scope_only_when_the_run_had_a_bootstrap() {
    for (scope, expected) in [
        (Some("treatment"), Some("| Bootstrap scope | treatment |")),
        (Some("all"), Some("| Bootstrap scope | all |")),
        (None, None),
    ] {
        let f = fixture(1);
        let mut conditions: Value = serde_json::from_str(CONDITIONS_WITH_PROVENANCE).unwrap();
        if let Some(scope) = scope {
            conditions["bootstrap_scope"] = Value::String(scope.to_string());
        }
        write(
            &f.iteration_dir.join("conditions.json"),
            &serde_json::to_string(&conditions).unwrap(),
        );
        write(
            &f.iteration_dir.join("benchmark.json"),
            r#"{"delta":{"pass_rate":0}}"#,
        );

        promote_baseline(&opts(&f, 1)).unwrap();

        let provenance =
            fs::read_to_string(f.skill_subdir.join("evals/baseline/BASELINE.md")).unwrap();
        match expected {
            Some(row) => assert!(provenance.contains(row), "{scope:?}: {provenance}"),
            None => assert!(
                !provenance.contains("Bootstrap scope"),
                "{scope:?}: {provenance}"
            ),
        }
    }
}
