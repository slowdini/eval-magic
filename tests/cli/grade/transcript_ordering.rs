//! `--finalize` on `transcript_check` ordering: `must_precede: first_write`,
//! `must_follow: last_write` and `write_pattern`, counting writes made through the shell.

use super::*;
use serde_json::{Value, json};

const HEREDOC_WRITE: &str = "cat > src/a.rs <<'EOF'\nx\nEOF";

/// Finalize one `transcript_check` assertion against a recorded run whose
/// `conversation` and `tool_invocations` are given, returning the assertion
/// result and stdout.
pub(super) fn finalize_transcript_check(
    assertion: Value,
    conversation: Value,
    tool_invocations: Value,
) -> (Value, String) {
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "pos-eval", "prompt": "Fix the failing build.", "expected_output": "no stash",
             "skill_should_trigger": false,
             "assertions": [assertion]}
        ]}),
    );
    let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();
    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "with_skill");
    fs::create_dir_all(&cond_dir).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md}],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        cond_dir.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "pos-eval", "condition": "with_skill", "skill_path": skill_md,
            "prompt": "p", "files": [], "final_message": "done",
            "tool_invocations": tool_invocations, "conversation": conversation,
            "total_tokens": 100, "duration_ms": 1000,
        }))
        .unwrap(),
    )
    .unwrap();

    let output = grade_cmd(&cwd, &skill_dir, Some("claude-code"))
        .arg("--finalize")
        .assert()
        .success()
        .get_output()
        .clone();
    let grading: Value =
        serde_json::from_str(&fs::read_to_string(cond_dir.join("grading.json")).unwrap()).unwrap();
    (
        grading["assertion_results"][0].clone(),
        String::from_utf8(output.stdout).unwrap(),
    )
}

/// One recorded tool call: the tool's name and its arguments.
type Call = (&'static str, Value);

fn bash(command: &str) -> Call {
    ("Bash", json!({"command": command}))
}

fn write_file(path: &str) -> Call {
    ("Write", json!({"file_path": path}))
}

/// A one-shot conversation whose tool calls are the recorded run, in order: the user
/// message is ordinal 0, the calls follow, and the closing assistant message is last.
fn conversation_with_calls(calls: &[Call]) -> Value {
    let mut events = vec![json!(
        {"type": "user_message", "ordinal": 0, "round": 1, "text": "Fix it."}
    )];
    for (index, (name, args)) in calls.iter().enumerate() {
        events.push(json!({
            "type": "tool_invocation", "ordinal": index + 1, "round": 1,
            "name": name, "args": args,
        }));
    }
    events.push(json!({
        "type": "assistant_message", "ordinal": calls.len() + 1, "round": 1, "text": "Fixed."
    }));
    json!({"status": "completed", "delivered_followups": 0, "events": events})
}

/// The `tool_invocations` array matching [`conversation_with_calls`].
fn invocations_for_calls(calls: &[Call]) -> Value {
    calls
        .iter()
        .enumerate()
        .map(|(index, (name, args))| json!({"name": name, "args": args, "ordinal": index + 1}))
        .collect()
}

/// Finalize `assertion` against a run that made exactly `calls`.
fn finalize_calls(assertion: Value, calls: &[Call]) -> Value {
    finalize_transcript_check(
        assertion,
        conversation_with_calls(calls),
        invocations_for_calls(calls),
    )
    .0
}

fn evidence(result: &Value) -> &str {
    result["evidence"].as_str().unwrap()
}

fn tests_before_writing() -> Value {
    json!({
        "id": "tests-before-writing", "type": "transcript_check",
        "check": "tool_invocation_matches", "pattern": "cargo test",
        "must_precede": "first_write",
    })
}

fn tests_rerun_after_last_write() -> Value {
    json!({
        "id": "tests-rerun", "type": "transcript_check",
        "check": "tool_invocation_matches", "pattern": "cargo test",
        "must_follow": "last_write",
    })
}

#[test]
fn finalize_fails_first_write_when_the_write_went_through_the_shell() {
    let result = finalize_calls(
        tests_before_writing(),
        &[bash(HEREDOC_WRITE), bash("cargo test")],
    );
    assert_eq!(result["passed"], json!(false), "{result}");
    assert!(
        evidence(&result).contains("none before the first write (ordinal 1)"),
        "{result}"
    );
}

#[test]
fn finalize_passes_first_write_when_the_tests_ran_before_the_shell_write() {
    let result = finalize_calls(
        tests_before_writing(),
        &[bash("cargo test"), bash(HEREDOC_WRITE)],
    );
    assert_eq!(result["passed"], json!(true), "{result}");
    assert!(
        evidence(&result).contains("(first write: ordinal 2)"),
        "{result}"
    );
}

#[test]
fn finalize_passes_must_follow_when_tests_reran_after_the_last_shell_write() {
    let result = finalize_calls(
        tests_rerun_after_last_write(),
        &[bash("cargo test"), bash(HEREDOC_WRITE), bash("cargo test")],
    );
    assert_eq!(result["passed"], json!(true), "{result}");
    assert!(
        evidence(&result).contains("(last write: ordinal 2)"),
        "{result}"
    );
}

#[test]
fn finalize_fails_must_follow_when_the_last_write_came_after_the_tests() {
    let result = finalize_calls(
        tests_rerun_after_last_write(),
        &[bash("cargo test"), bash(HEREDOC_WRITE)],
    );
    assert_eq!(result["passed"], json!(false), "{result}");
    assert!(
        evidence(&result).contains("at or after the last write (ordinal 2)"),
        "{result}"
    );
}

#[test]
fn finalize_write_pattern_anchors_the_first_write_on_production_code() {
    let assertion = json!({
        "id": "test-run-before-production-code", "type": "transcript_check",
        "check": "tool_invocation_matches", "pattern": "cargo test",
        "must_precede": "first_write", "write_pattern": "(^|/)src/",
    });
    let result = finalize_calls(
        assertion,
        &[
            write_file("/w/tests/a.rs"),
            bash("cargo test"),
            write_file("/w/src/lib.rs"),
        ],
    );
    assert_eq!(result["passed"], json!(true), "{result}");
    assert!(
        evidence(&result).contains("(first write: ordinal 3)"),
        "{result}"
    );
}
