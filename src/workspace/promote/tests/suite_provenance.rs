use super::*;

/// A run of a suite given by `--evals-dir`: two members, and the suite recorded beside them.
fn record_suite_run(f: &Fixture, suite: &Path) {
    let skills = f.skill_subdir.parent().unwrap();
    let member = |name: &str| {
        let path = skills.join(name).to_string_lossy().into_owned();
        serde_json::json!({
            "name": name, "kind": "path", "source": path, "resolved_path": path, "branch": "main"
        })
    };
    let first = skills.join("alpha").to_string_lossy().into_owned();
    let suite_path = suite.to_string_lossy().into_owned();
    let mut conditions: Value = serde_json::from_str(CONDITIONS_WITH_PROVENANCE).unwrap();
    conditions["skill_source"] = serde_json::json!({
        "kind": "path",
        "source": first,
        "resolved_path": first,
        "branch": "main",
        "skills": [member("alpha"), member("beta")],
        "suite": {
            "name": "plugin",
            "kind": "path",
            "source": suite_path,
            "resolved_path": suite_path,
            "revision": "0123456789abcdef",
            "branch": "main",
            "dirty": true
        }
    });
    write(
        &f.iteration_dir.join("conditions.json"),
        &serde_json::to_string(&conditions).unwrap(),
    );
    write(
        &f.iteration_dir.join("benchmark.json"),
        r#"{"delta":{"pass_rate":0}}"#,
    );
}

/// The baseline belongs to the suite the iteration measured, not to any skill, and the record
/// names the suite: no skill owns a suite given by `--evals-dir`.
#[test]
fn a_recorded_suite_receives_the_baseline_and_names_it() {
    let f = fixture(1);
    let suite = f
        .skill_subdir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("evals/plugin");
    fs::create_dir_all(&suite).unwrap();
    record_suite_run(&f, &suite);

    let result = promote_baseline(&opts(&f, 1)).unwrap();

    assert_eq!(result.baseline_dir, suite.join("baseline"));
    let provenance = fs::read_to_string(suite.join("baseline/BASELINE.md")).unwrap();
    assert!(
        provenance.starts_with("# Baseline — plugin\n"),
        "{provenance}"
    );
    assert!(
        provenance.contains(&format!(
            "| Eval suite | plugin: {} (0123456) — uncommitted changes were in what ran |",
            suite.display()
        )),
        "{provenance}"
    );
    assert!(
        provenance.contains("| Skill sources | alpha: "),
        "{provenance}"
    );
    let notes = fs::read_to_string(suite.join("baseline/NOTES.md")).unwrap();
    assert!(notes.starts_with("# Notes — plugin\n"), "{notes}");
    assert!(!f.skill_subdir.join("evals/baseline").exists());
}

/// As for a skill, a recorded suite that has since moved fails rather than writing the baseline
/// wherever the operator's flags point now.
#[test]
fn a_recorded_suite_that_no_longer_exists_fails_loudly() {
    let f = fixture(1);
    let suite = f.skill_subdir.parent().unwrap().join("moved-suite");
    record_suite_run(&f, &suite);

    let error = promote_baseline(&opts(&f, 1)).unwrap_err().to_string();

    assert!(error.contains(&suite.display().to_string()), "{error}");
    assert!(error.contains("suite"), "{error}");
    assert!(!f.skill_subdir.join("evals/baseline").exists());
}
