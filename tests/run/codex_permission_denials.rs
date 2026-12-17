//! Codex permission-denial capture and record-runs integration.

use crate::helpers::*;
use predicates::str::contains;
use std::fs;
use std::path::Path;

fn resolve(cwd: &Path, path: &str) -> std::path::PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

#[test]
fn codex_record_runs_reports_permission_denials_from_stderr() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--harness", "codex"])
        .assert()
        .success();

    let tasks = read_json(&iteration_dir(&cwd).join("dispatch.json"))["tasks"]
        .as_array()
        .expect("dispatch.json carries tasks[]")
        .clone();
    assert_eq!(tasks.len(), 2, "{tasks:?}");
    for task in &tasks {
        let outputs = resolve(&cwd, task["outputs_dir"].as_str().unwrap());
        let turn = outputs.join("turn-1");
        fs::create_dir_all(&turn).unwrap();
        fs::write(
            turn.join("codex-events.jsonl"),
            concat!(
                r#"{"type":"thread.started","thread_id":"thread_1","timestamp":"2026-07-30T06:00:00Z"}"#,
                "\n",
                r#"{"type":"item.completed","timestamp":"2026-07-30T06:00:01Z","item":{"id":"item_1","type":"agent_message","text":"Reviewed."}}"#,
                "\n",
                r#"{"type":"turn.completed","timestamp":"2026-07-30T06:00:02Z","usage":{"input_tokens":1,"cached_input_tokens":0,"output_tokens":2}}"#,
                "\n"
            ),
        )
        .unwrap();
        if task["condition"] == "with_skill" {
            fs::write(
                turn.join("codex-stderr.log"),
                concat!(
                    "2026-07-30T06:00:01Z ERROR codex_core::tools::router: ",
                    "error=exec_command failed for `/bin/zsh -lc pwd`: CreateProcess { ",
                    "message: \"Rejected(\\\"`/bin/zsh -lc pwd` rejected: ",
                    "This command requires approval\\\")\" }\n"
                ),
            )
            .unwrap();
        }
        write_task_completion(&cwd, task);
    }

    skill_eval()
        .current_dir(&cwd)
        .args(["record-runs", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--workspace-dir"])
        .arg(cwd.join(".eval-magic"))
        .args(["--harness", "codex", "--iteration", "1"])
        .assert()
        .success()
        .stderr(contains("permission-denied"))
        .stderr(contains("permission-denials.json"));

    let report = read_json(&iteration_dir(&cwd).join("permission-denials.json"));
    assert_eq!(report["iteration"], 1, "{report}");
    assert_eq!(report["total_denials"], 1, "{report}");
    let reported = report["tasks"].as_array().unwrap();
    assert_eq!(reported.len(), 1, "{report}");
    assert_eq!(reported[0]["condition"], "with_skill");
    assert_eq!(reported[0]["guard_attributed_count"], 0);
    assert_eq!(reported[0]["denials"][0]["tool"], "Bash");
    assert_eq!(
        reported[0]["denials"][0]["reason"],
        "This command requires approval"
    );
    assert_eq!(
        reported[0]["denials"][0]["input_keys"],
        serde_json::json!(["command"])
    );
    // Codex states the shell invocation it ran, wrapper included.
    assert_eq!(reported[0]["denials"][0]["command"], "/bin/zsh -lc pwd");

    for task in &tasks {
        assert!(
            resolve(&cwd, task["run_record_path"].as_str().unwrap()).exists(),
            "{task:?}"
        );
    }
}

#[test]
fn codex_diagnostics_do_not_support_tool_claims() {
    use eval_magic::core::{AssertionTranscriptCheck, RunRecord};
    use eval_magic::pipeline::grade::grade_transcript_check;
    use serde_json::json;

    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--harness", "codex", "--no-guard"])
        .assert()
        .success();
    let tasks = read_json(&iteration_dir(&cwd).join("dispatch.json"))["tasks"]
        .as_array()
        .unwrap()
        .clone();
    let warning = r#"{"type":"item.completed","item":{"type":"error","message":"hook warning"}}"#;
    let answer = r#"{"type":"item.completed","item":{"type":"agent_message","text":"Done."}}"#;
    let mixed = format!(
        "{warning}\n{}\n{}\n{answer}\n{}\n",
        r#"{"type":"item.completed","item":{"type":"command_execution","command":"bad","exit_code":1,"status":"failed","aggregated_output":"failed output"}}"#,
        r#"{"type":"item.completed","item":{"type":"warning","message":"notice"}}"#,
        r#"{"type":"item.completed","item":{"type":"command_execution","command":"good","exit_code":0,"status":"completed","aggregated_output":"ok"}}"#
    );
    for task in &tasks {
        let contents = if task["condition"] == "with_skill" {
            format!("{warning}\n{answer}\n")
        } else {
            mixed.clone()
        };
        write_task_transcript(&cwd, task, "codex-events.jsonl", &contents);
        if task["condition"] == "with_skill" {
            let turn = resolve_task_path(&cwd, &task["outputs_dir"]).join("turn-1");
            fs::write(turn.join("codex-stderr.log"), concat!(
                "2026-07-30T06:00:01Z ERROR codex_core::tools::router: ",
                "error=exec_command failed for `/bin/zsh -lc pwd`: CreateProcess { ",
                "message: \"Rejected(\\\"`/bin/zsh -lc pwd` rejected: This command requires approval\\\")\" }\n"
            )).unwrap();
        }
    }
    skill_eval()
        .current_dir(&cwd)
        .args(["record-runs", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--workspace-dir"])
        .arg(cwd.join(".eval-magic"))
        .args(["--harness", "codex", "--iteration", "1"])
        .assert()
        .success();
    for task in &tasks {
        let run: RunRecord = serde_json::from_value(read_json(&resolve_task_path(
            &cwd,
            &task["run_record_path"],
        )))
        .unwrap();
        let convo = serde_json::to_value(run.conversation.as_ref().unwrap()).unwrap();
        let raw = fs::read_to_string(
            resolve_task_path(&cwd, &task["outputs_dir"]).join("turn-1/codex-events.jsonl"),
        )
        .unwrap();
        assert!(raw.starts_with(warning));
        let check = |pattern: &str| AssertionTranscriptCheck {
            id: "test".into(),
            check: "tool_invocation_matches".into(),
            pattern: Some(pattern.into()),
            must_precede: None,
            expect: None,
            must_follow: None,
            write_pattern: None,
            weight: None,
        };
        let diagnostic =
            grade_transcript_check(&check("hook warning|notice"), &run.tool_invocations);
        assert!(!diagnostic.passed);
        if task["condition"] == "with_skill" {
            assert!(run.tool_invocations.is_empty());
            assert!(diagnostic.evidence.contains("empty"));
            assert!(!grade_transcript_check(&check("good"), &run.tool_invocations).passed);
        } else {
            assert_eq!(run.tool_invocations.len(), 2);
            assert_eq!(
                run.tool_invocations[0].args,
                Some(json!({"command":"bad","exit_code":1}))
            );
            assert_eq!(run.tool_invocations[0].result, Some(json!("failed output")));
            assert_eq!(run.tool_invocations[1].ordinal, 3);
            assert!(grade_transcript_check(&check("good"), &run.tool_invocations).passed);
            assert_eq!(convo["events"][1]["ordinal"], 1);
            assert_eq!(convo["events"][2]["text"], "Done.");
            assert_eq!(convo["events"][3]["ordinal"], 3);
            assert_eq!(raw, mixed);
        }
    }
    let report = read_json(&iteration_dir(&cwd).join("permission-denials.json"));
    assert_eq!(
        report["tasks"][0]["denials"][0]["reason"],
        "This command requires approval"
    );
}
