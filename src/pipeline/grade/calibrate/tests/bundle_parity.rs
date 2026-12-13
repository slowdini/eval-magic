//! A calibration bundle must read like a real run's: a judge that looks closely should find no
//! section, label or line that only one of the two has. The differences that remain are
//! documented in `docs/guides/calibration.md`, and the last tests here pin them as such.

use super::*;

/// The headings of a bundle (`## ` and `### ` lines, whole) and the labels of its bullets
/// (`- Label:` lines, up to the colon). A comparison of these ignores values and evidence text, so
/// the fixtures below keep their text free of lines that start with `#` or `- `.
fn shape(bundle: &str) -> Vec<String> {
    bundle
        .lines()
        .filter_map(|line| {
            if line.starts_with("## ") || line.starts_with("### ") {
                return Some(line.to_string());
            }
            let (label, _) = line.strip_prefix("- ")?.split_once(':')?;
            Some(format!("- {label}"))
        })
        .collect()
}

/// A calibration codebase entry in the shape `conditions.json` records: the flattened codebase
/// record plus the evals built from it.
fn codebase_use(evals: &[&str]) -> CodebaseUse {
    serde_json::from_value(json!({
        "kind": "git", "source": "https://example.test/service.git",
        "ref": "main", "revision": "abc123def456", "branch": "main",
        "exclude_skill_sources": false,
        "evals": evals
    }))
    .unwrap()
}

/// A fixture with two tool calls and a one-file patch.
fn two_calls_and_a_patch(env: &Env) {
    fs::write(
        env.fixtures.join("fix.patch"),
        concat!(
            "diff --git a/src/loop.rs b/src/loop.rs\n",
            "--- a/src/loop.rs\n",
            "+++ b/src/loop.rs\n",
            "@@ -1,1 +1,1 @@\n",
            "-let bound = 0;\n",
            "+let bound = 1;\n",
        ),
    )
    .unwrap();
    let mut body = fixture("review-loop", "finds-defect", 2, "The bound is off by one.");
    body["tool_invocations"] = json!([
        {"name": "Read", "args": {"file_path": "src/loop.rs"}, "result": "let bound = 0;"},
        {"name": "Bash", "args": {"command": "cargo test"}, "result": "test result: ok"}
    ]);
    body["patch_file"] = json!("fix.patch");
    env.write(FIXTURE_ID, body);
}

fn calibration_bundle(env: &Env, evals: &EvalsConfig) -> (PathBuf, String) {
    let plan = env.plan(evals);
    let cell = planned(&plan, FIXTURE_ID).cell_dir.clone();
    let bundle = fs::read_to_string(cell.join("judge-evidence.md")).unwrap();
    (cell, bundle)
}

/// The bundle `grade` would build for a real run of `review-loop` that read a file, ran the tests
/// and answered once, with the same diff as the calibration cell (which is used as the run
/// directory so both bundles read one `diff-scope.json` and one patch).
fn real_bundle(cell: &Path) -> EvidenceBundle {
    let record: RunRecord = serde_json::from_value(json!({
        "eval_id": "review-loop",
        "condition": "with_skill",
        "prompt": "Prompt of review-loop.",
        "files": [],
        "final_message": "The bound is off by one.",
        "tool_invocations": [
            {"name": "Read", "args": {"file_path": "src/loop.rs"},
             "ordinal": 1, "result": "let bound = 0;"},
            {"name": "Bash", "args": {"command": "cargo test"},
             "ordinal": 2, "result": "test result: ok"}
        ],
        "total_tokens": 4200,
        "duration_ms": 12345,
        "conversation": {
            "status": "completed",
            "delivered_followups": 0,
            "events": [
                {"type": "user_message", "ordinal": 0, "round": 1,
                 "text": "Prompt of review-loop."},
                {"type": "tool_invocation", "ordinal": 1, "round": 1,
                 "name": "Read", "args": {"file_path": "src/loop.rs"},
                 "result": "let bound = 0;"},
                {"type": "tool_invocation", "ordinal": 2, "round": 1,
                 "name": "Bash", "args": {"command": "cargo test"},
                 "result": "test result: ok"},
                {"type": "assistant_message", "ordinal": 3, "round": 1,
                 "text": "The bound is off by one."}
            ]
        },
        "codebase": {
            "kind": "git", "source": "https://example.test/service.git",
            "ref": "main", "revision": "abc123def456", "branch": "main",
            "exclude_skill_sources": false
        }
    }))
    .unwrap();
    // A real run's timing is on disk beside its record; the bundle must not mention it.
    fs::write(
        cell.join("timing.json"),
        r#"{"total_tokens": 4200, "duration_ms": 12345}"#,
    )
    .unwrap();
    build_evidence_bundle(
        &record,
        &cell.join("judge-run.json"),
        &cell.join("outputs"),
        &cell.join("judge-evidence.real.md"),
    )
    .unwrap()
}

#[test]
fn a_calibration_bundle_has_the_same_sections_and_labels_as_a_real_one() {
    let mut env = Env::new();
    env.codebases = vec![codebase_use(&["review-loop"])];
    two_calls_and_a_patch(&env);
    let (cell, calibration) = calibration_bundle(&env, &standard_evals());

    let real = real_bundle(&cell);

    assert_eq!(shape(&calibration), shape(&real.content));
}

#[test]
fn a_calibration_conversation_is_one_completed_round() {
    let mut env = Env::new();
    env.codebases = vec![codebase_use(&["review-loop"])];
    two_calls_and_a_patch(&env);

    let (_, bundle) = calibration_bundle(&env, &standard_evals());

    for expected in [
        "Status `completed`; 0 followup(s) delivered.",
        "round 1 user (event 0)",
        "[tool 1: Read] (round 1)",
        "[tool 2: Bash] (round 1)",
        "round 1 assistant (event 3)",
    ] {
        assert!(
            bundle.contains(expected),
            "missing {expected:?} in:\n{bundle}"
        );
    }
    for absent in ["one-shot run", "Timing", "unavailable ms"] {
        assert!(!bundle.contains(absent), "found {absent:?} in:\n{bundle}");
    }
}

/// The documented residual: a fixture has a patch but never the files it produced.
#[test]
fn a_calibration_bundle_still_has_no_final_file_contents_section() {
    let env = Env::new();
    two_calls_and_a_patch(&env);

    let (_, bundle) = calibration_bundle(&env, &standard_evals());

    assert!(
        !bundle.contains("Final contents of modified files"),
        "{bundle}"
    );
}

#[test]
fn an_eval_without_a_declared_codebase_gets_no_codebase_line() {
    let standard = standard_evals();
    let other_eval_only = vec![codebase_use(&["second-eval"])];
    for (label, codebases) in [("none", Vec::new()), ("another eval's", other_eval_only)] {
        let mut env = Env::new();
        env.codebases = codebases;
        two_calls_and_a_patch(&env);

        let (cell, bundle) = calibration_bundle(&env, &standard);

        assert!(
            !bundle.lines().any(|line| line.starts_with("- Codebase:")),
            "{label}: {bundle}"
        );
        let run: Value = read_json(&cell.join("run.json"));
        assert!(run.get("codebase").is_none(), "{label}: {run}");
    }
}

#[test]
fn an_eval_with_a_declared_codebase_records_it_on_the_run() {
    let mut env = Env::new();
    env.codebases = vec![
        codebase_use(&["second-eval"]),
        codebase_use(&["review-loop", "second-eval"]),
    ];
    two_calls_and_a_patch(&env);

    let (cell, bundle) = calibration_bundle(&env, &standard_evals());

    let codebase_line = bundle
        .lines()
        .find(|line| line.starts_with("- Codebase:"))
        .unwrap_or_else(|| panic!("no Codebase line in:\n{bundle}"));
    assert!(
        codebase_line.contains("https://example.test/service.git@main"),
        "{codebase_line}"
    );
    let run: Value = read_json(&cell.join("run.json"));
    assert_eq!(run["codebase"]["revision"], "abc123def456");
}
