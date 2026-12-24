//! The private round driver must never launch Codex from a stale dispatch.

use std::fs;

use serde_json::json;

use crate::helpers::skill_eval;

#[test]
fn codex_round_checks_the_attempt_before_launching_codex() {
    let dir = tempfile::TempDir::new().unwrap();
    let cell = dir.path().canonicalize().unwrap();
    fs::write(
        cell.join("round.json"),
        json!({
            "cell": cell, "attempt_id": "old", "round": 1,
            "cwd": cell, "prompt": "do not run"
        })
        .to_string(),
    )
    .unwrap();
    skill_eval()
        .current_dir(&cell)
        .args(["codex-round", "--config", "round.json"])
        .assert()
        .failure()
        .stdout("")
        .stderr(predicates::str::contains("no active capture attempt"));
}
