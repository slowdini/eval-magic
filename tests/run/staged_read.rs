//! A run that reads its staged `SKILL.md` instead of calling the harness's skill
//! tool counts as having used the skill, and the grading says how it was found.

use crate::helpers::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A finished Claude Code iteration in which the `with_skill` run's only tool
/// call was one shell command.
struct Ran {
    _tmp: tempfile::TempDir,
    skill_dir: PathBuf,
    cwd: PathBuf,
    /// The `__skill_invoked` code-check response `ingest` wrote for that run.
    response: Value,
}

/// Dispatch one `with_skill` and one `without_skill` run, give the first a
/// transcript whose only tool call is `Bash` with `command_template` (every
/// `{slug}` becomes the staged skill's directory name), and `ingest` both.
fn run_with_bash_command(command_template: &str) -> Ran {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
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
        let command = command_template.replace("{slug}", slug);
        let tool_use = json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant",
            "content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash",
                         "input": {"command": command}}]}});
        let tool_result = json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "toolu_1", "content": "---\nname: mr-review\n---"}]}});
        let result = json!({"type": "result", "subtype": "success", "is_error": false,
            "result": "done", "duration_ms": 5, "usage": {"input_tokens": 1, "output_tokens": 1}});
        write_task_transcript(
            &cwd,
            task,
            "claude-events.jsonl",
            &format!("{tool_use}\n{tool_result}\n{result}\n"),
        );
        run_record_path = Some(resolve_task_path(&cwd, &task["run_record_path"]));
    }

    skill_eval()
        .current_dir(&cwd)
        .args(["ingest", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "claude-code",
        ])
        .assert()
        .success();

    let cell = run_record_path
        .expect("a with_skill task")
        .parent()
        .unwrap()
        .to_path_buf();
    let response = read_json(&cell.join("judge-responses").join("__skill_invoked.json"));
    Ran {
        _tmp: tmp,
        skill_dir,
        cwd,
        response,
    }
}

fn finalize(skill_dir: &Path, cwd: &Path) {
    skill_eval()
        .current_dir(cwd)
        .args(["finalize", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "claude-code",
        ])
        .assert()
        .success();
}

#[test]
fn claude_cat_of_the_relative_staged_path_counts_as_use() {
    let ran = run_with_bash_command("ls; cat .claude/skills/{slug}/SKILL.md");
    assert_eq!(ran.response["passed"], json!(true), "{}", ran.response);
    assert_eq!(ran.response["via"], json!("staged_read"));

    finalize(&ran.skill_dir, &ran.cwd);
    let benchmark = read_json(&iteration_dir(&ran.cwd).join("benchmark.json"));
    let with_skill = &benchmark["run_summary"]["with_skill"];
    assert_eq!(with_skill["skill_invocation_n"], json!(1), "{benchmark}");
    assert_eq!(with_skill["skill_invocation_rate"], json!(1.0));
    assert_eq!(with_skill["skill_read_only_n"], json!(1));
}

#[test]
fn claude_cat_of_a_relative_glob_after_and_and_counts_as_use() {
    // The staged directory name ends with the skill's own name.
    let ran = run_with_bash_command("git ls-files && cat .claude/skills/*mr-review/SKILL.md");
    assert_eq!(ran.response["passed"], json!(true), "{}", ran.response);
    assert_eq!(ran.response["via"], json!("staged_read"));
}

#[test]
fn claude_ls_of_the_staged_path_is_not_use() {
    let ran = run_with_bash_command("ls .claude/skills/{slug}/SKILL.md");
    assert_eq!(ran.response["passed"], json!(false), "{}", ran.response);
    assert!(ran.response.get("via").is_none(), "{}", ran.response);
}
