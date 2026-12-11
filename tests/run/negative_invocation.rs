//! An eval marked `skill_should_trigger: false` is graded for non-invocation: the
//! treatment run passes only when its complete trace never used the skill.

use crate::helpers::*;
use serde_json::{Value, json};

const NEGATIVE_EVALS: &str = r#"{ "skill_name": "mr-review", "evals": [ { "id": "n1", "prompt": "fix the typo", "expected_output": "typo fixed", "skill_should_trigger": false } ] }"#;

/// A finished Claude Code iteration of one negative eval.
struct Ran {
    _tmp: tempfile::TempDir,
    /// The `__skill_not_invoked` code-check response `ingest` wrote for the `with_skill` run.
    response: Value,
    benchmark: Value,
    finalize_stderr: String,
}

/// Dispatch one `with_skill` and one `without_skill` run, give the first a transcript whose
/// only tool call is `tool_call` (`Skill` or `Bash` with its input; `{slug}` in a string
/// becomes the staged skill's directory name), then `ingest` and `finalize`.
fn run_negative(tool_call: Option<(&str, Value)>) -> Ran {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), NEGATIVE_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "claude-code",
            "--no-guard",
        ])
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let mut run_record_path = None;
    for task in dispatch["tasks"].as_array().unwrap() {
        if task["condition"] != "with_skill" {
            write_default_task_result(&cwd, task, "done");
            continue;
        }
        let slug = task["staged_skill_slug"].as_str().unwrap();
        let mut events = String::new();
        if let Some((name, input)) = &tool_call {
            let input = input.to_string().replace("{slug}", slug);
            let input: Value = serde_json::from_str(&input).unwrap();
            let tool_use = json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant",
                "content": [{"type": "tool_use", "id": "toolu_1", "name": name, "input": input}]}});
            let tool_result = json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "---\nname: mr-review\n---"}]}});
            events.push_str(&format!("{tool_use}\n{tool_result}\n"));
        }
        // A non-empty `result` makes the round count as finished, so the trace is complete.
        let result = json!({"type": "result", "subtype": "success", "is_error": false,
            "result": "typo fixed", "duration_ms": 5, "usage": {"input_tokens": 1, "output_tokens": 1}});
        events.push_str(&format!("{result}\n"));
        write_task_transcript(&cwd, task, "claude-events.jsonl", &events);
        run_record_path = Some(resolve_task_path(&cwd, &task["run_record_path"]));
    }

    let common = [
        "--skill",
        "mr-review",
        "--iteration",
        "1",
        "--harness",
        "claude-code",
    ];
    skill_eval()
        .current_dir(&cwd)
        .args(["ingest", "--skill-dir"])
        .arg(&skill_dir)
        .args(common)
        .assert()
        .success();
    let output = skill_eval()
        .current_dir(&cwd)
        .args(["finalize", "--skill-dir"])
        .arg(&skill_dir)
        .args(common)
        .assert()
        .success()
        .get_output()
        .clone();

    let cell = run_record_path
        .expect("a with_skill task")
        .parent()
        .unwrap()
        .to_path_buf();
    let responses = cell.join("judge-responses");
    assert!(
        !responses.join("__skill_invoked.json").exists(),
        "a negative eval is never asked whether the skill was invoked"
    );
    Ran {
        _tmp: tmp,
        response: read_json(&responses.join("__skill_not_invoked.json")),
        benchmark: read_json(&iteration_dir(&cwd).join("benchmark.json")),
        finalize_stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

/// No `validity_warnings` entry is about skill invocation: a run that used the skill is
/// reported in the number, not as a validity problem.
fn assert_no_invocation_warning(benchmark: &Value) {
    let warnings = benchmark["validity_warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .all(|warning| !warning.as_str().unwrap().contains("invocation")),
        "{warnings:?}"
    );
}

#[test]
fn negative_eval_whose_complete_trace_never_used_the_skill_passes() {
    let ran = run_negative(None);
    assert_eq!(ran.response["passed"], json!(true), "{}", ran.response);
    assert!(ran.response.get("via").is_none(), "{}", ran.response);

    let with_skill = &ran.benchmark["run_summary"]["with_skill"];
    assert_eq!(
        with_skill["skill_non_invocation"],
        json!({"n": 1, "rate": 1.0, "unverifiable": 0}),
        "{}",
        ran.benchmark
    );
    assert_eq!(with_skill["skill_invocation_n"], json!(0));
    assert_no_invocation_warning(&ran.benchmark);
}

#[test]
fn negative_eval_fails_when_the_skill_tool_was_called() {
    let ran = run_negative(Some(("Skill", json!({"skill": "{slug}"}))));
    assert_eq!(ran.response["passed"], json!(false), "{}", ran.response);
    assert_eq!(ran.response["via"], json!("signature"));

    assert!(
        ran.finalize_stderr
            .contains("1 run(s) used the skill on an eval marked skill_should_trigger: false."),
        "{}",
        ran.finalize_stderr
    );
    let with_skill = &ran.benchmark["run_summary"]["with_skill"];
    assert_eq!(
        with_skill["skill_non_invocation"],
        json!({"n": 1, "rate": 0.0, "unverifiable": 0}),
        "{}",
        ran.benchmark
    );
    assert_no_invocation_warning(&ran.benchmark);
}

#[test]
fn negative_eval_fails_when_only_the_staged_file_was_read() {
    let ran = run_negative(Some((
        "Bash",
        json!({"command": "cat .claude/skills/{slug}/SKILL.md"}),
    )));
    assert_eq!(ran.response["passed"], json!(false), "{}", ran.response);
    assert_eq!(ran.response["via"], json!("staged_read"));
}
