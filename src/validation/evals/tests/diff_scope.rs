//! Diff-scope thresholds and path patterns.

use super::*;

#[test]
fn accepts_diff_scope_with_either_or_both_thresholds() {
    for assertion in [
        json!({
            "id": "files",
            "type": "diff_scope",
            "max_files_touched": 1
        }),
        json!({
            "id": "lines",
            "type": "diff_scope",
            "max_lines_changed": 8
        }),
        json!({
            "id": "both",
            "type": "diff_scope",
            "max_files_touched": 1,
            "max_lines_changed": 8
        }),
    ] {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([assertion]);
        validate_evals_config(&config, "evals.json").unwrap();
    }
}

#[test]
fn rejects_diff_scope_without_a_threshold() {
    let mut config = base();
    config["evals"][0]["assertions"] = json!([{
        "id": "report-only",
        "type": "diff_scope"
    }]);
    let error = validate_evals_config(&config, "evals.json")
        .unwrap_err()
        .to_string();
    assert!(error.contains("diff_scope"), "{error}");
}

#[test]
fn accepts_diff_scope_with_path_rules_alone_or_with_counts() {
    for assertion in [
        json!({ "id": "a", "type": "diff_scope", "allowed_paths": ["skills/**"] }),
        json!({ "id": "f", "type": "diff_scope", "forbidden_paths": ["*.lock", "src/secrets/**"] }),
        json!({
            "id": "all",
            "type": "diff_scope",
            "max_files_touched": 5,
            "allowed_paths": ["skills/**"],
            "forbidden_paths": ["skills/**/private/**"]
        }),
    ] {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([assertion]);
        validate_evals_config(&config, "evals.json").unwrap();
    }
}

#[test]
fn rejects_unusable_diff_scope_path_patterns() {
    for (field, patterns, needle) in [
        ("allowed_paths", json!([]), "allowed_paths"),
        ("forbidden_paths", json!([]), "forbidden_paths"),
        ("allowed_paths", json!(["/etc/**"]), "absolute"),
        ("forbidden_paths", json!(["a/../b"]), ".."),
        ("allowed_paths", json!(["src/[a"]), "valid glob"),
        ("allowed_paths", json!([""]), "allowed_paths"),
        ("allowed_paths", json!("src/**"), "allowed_paths"),
    ] {
        let mut config = base();
        config["evals"][0]["assertions"] =
            json!([{ "id": "scope", "type": "diff_scope", field: patterns }]);
        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains(needle), "{field} {patterns}: {error}");
    }
}
