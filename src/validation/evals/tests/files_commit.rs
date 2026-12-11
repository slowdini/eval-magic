//! The files_commit field: message, author, date and keys.

use super::*;

/// `base()` with an overlay file and a `files_commit` that every case below
/// then breaks one key of.
fn with_files_commit() -> Value {
    let mut config = base();
    config["evals"][0]["files"] = json!(["TASK.md"]);
    config["evals"][0]["files_commit"] = json!({
        "message": "refactor(cart): extract discount calculation",
        "author": "Priya Raman <priya@example.com>",
        "date": "2026-03-02T16:40:00Z"
    });
    config
}

fn files_commit_error(config: &Value) -> String {
    validate_evals_config(config, "evals.json")
        .unwrap_err()
        .to_string()
}

#[test]
fn accepts_a_files_commit_beside_files() {
    let parsed = validate_evals_config(&with_files_commit(), "evals.json").unwrap();
    let files_commit = parsed.evals[0].files_commit.as_ref().unwrap();
    assert_eq!(
        files_commit.message,
        "refactor(cart): extract discount calculation"
    );
}

#[test]
fn rejects_files_commit_without_files() {
    let mut config = with_files_commit();
    config["evals"][0].as_object_mut().unwrap().remove("files");
    let error = files_commit_error(&config);
    assert!(
        error.contains("eval 'e1': files_commit needs files"),
        "{error}"
    );

    config["evals"][0]["files"] = json!([]);
    let error = files_commit_error(&config);
    assert!(error.contains("files_commit needs files"), "{error}");
}

#[test]
fn rejects_a_blank_or_nul_files_commit_message() {
    for message in ["   ", "a\u{0}b"] {
        let mut config = with_files_commit();
        config["evals"][0]["files_commit"]["message"] = json!(message);
        let error = files_commit_error(&config);
        assert!(
            error.contains("files_commit.message"),
            "{message:?}: {error}"
        );
    }
}

#[test]
fn rejects_a_files_commit_author_that_is_not_name_and_email() {
    for author in ["Priya Raman", "Priya <p>"] {
        let mut config = with_files_commit();
        config["evals"][0]["files_commit"]["author"] = json!(author);
        let error = files_commit_error(&config);
        assert!(error.contains("files_commit.author"), "{author}: {error}");
        assert!(error.contains("'Name <email>'"), "{author}: {error}");
        assert!(error.contains(&format!("{author:?}")), "{author}: {error}");
    }
}

#[test]
fn rejects_a_files_commit_date_that_is_not_whole_second_rfc3339() {
    for date in [
        "2026-03-02",
        "2026-03-02T16:40:00",
        "2026-03-02T16:40:00.5Z",
        "2026-13-02T16:40:00Z",
    ] {
        let mut config = with_files_commit();
        config["evals"][0]["files_commit"]["date"] = json!(date);
        let error = files_commit_error(&config);
        assert!(error.contains("files_commit.date"), "{date}: {error}");
        assert!(error.contains(&format!("{date:?}")), "{date}: {error}");
    }
}

#[test]
fn accepts_a_files_commit_date_with_an_offset() {
    let mut config = with_files_commit();
    config["evals"][0]["files_commit"]["date"] = json!("2026-03-02T16:40:00-05:00");
    validate_evals_config(&config, "evals.json").unwrap();
}

#[test]
fn rejects_a_files_commit_with_a_missing_or_unknown_key() {
    let mut config = with_files_commit();
    config["evals"][0]["files_commit"]
        .as_object_mut()
        .unwrap()
        .remove("date");
    assert!(files_commit_error(&config).contains("date"));

    let mut config = with_files_commit();
    config["evals"][0]["files_commit"]["extra"] = json!(1);
    assert!(validate_evals_config(&config, "evals.json").is_err());
}
