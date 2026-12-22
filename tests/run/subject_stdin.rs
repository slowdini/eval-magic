//! Prepared subject prompt delivery through the frozen dispatch descriptor.

use crate::helpers::*;
use predicates::str::contains;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

const PROMPT: &str = "First line with \"quotes\" and 'apostrophes'.\nSecond line with café and 雪.";
const EVENTS: &str = r#"{"type":"result","subtype":"success","result":"done"}"#;
const STDERR: &str = "fixture stderr";

fn prepare(root: &Path, stdin: Option<&str>) -> (PathBuf, PathBuf, PathBuf, Value) {
    let evals = json!({
        "skill_name": "mr-review",
        "evals": [{"id":"one-shot", "prompt":PROMPT, "expected_output":"done"}]
    });
    let (skill_dir, cwd) = setup(root, &evals.to_string());
    let event_arg = EVENTS.replace('"', "\\\"");
    let stub = fixture(&[
        "--append-started",
        "<outputs_dir>/started",
        "--capture-stdin",
        "<outputs_dir>/stdin",
        "--require-env",
        "ENABLE_CLAUDEAI_MCP_SERVERS=false",
        "--text",
        &event_arg,
        "--newline",
        "--stderr",
        STDERR,
    ]);
    let base = format!("{stub} --require-file <dispatch_prompt_path>");
    let captures = " > <outputs_dir>/claude-events.jsonl 2> <outputs_dir>/claude-stderr.log";
    let mut src = format!(
        "label = \"claude-code\"\n[dispatch]\nexec_template = '''{base}{captures} # {{mode_args}}{{model_arg}}'''\n"
    );
    if let Some(stdin) = stdin {
        src.push_str(&format!(
            "[dispatch.initial_subject]\nstdin = \"{stdin}\"\nexec_template = '''{stub}{captures} # {{mode_args}}{{model_arg}}'''\n"
        ));
    }
    let overlay = root.join("subject.toml");
    fs::write(&overlay, src).unwrap();
    let delivery = stdin.map_or_else(
        || "file reference".to_owned(),
        |mode| format!("stdin ({mode})"),
    );
    skill_eval()
        .current_dir(&cwd)
        .arg("--harness-file")
        .arg(&overlay)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success()
        .stdout(contains(format!("Subject prompt delivery: {delivery}")));
    let iteration = iteration_dir(&cwd);
    if stdin.is_some() {
        for file in ["dispatch-manifest.md", "RUNBOOK.md"] {
            let text = read_str(&iteration.join(file));
            assert!(
                text.contains(&format!("Subject prompt delivery: {delivery}")),
                "{text}"
            );
            assert!(text.contains("eval-magic dispatch"), "{text}");
            assert!(!text.contains("read this file and follow it"), "{text}");
        }
    }
    let dispatch = read_json(&iteration.join("dispatch.json"));
    (skill_dir, cwd, overlay, dispatch)
}

fn dispatch_one(skill_dir: &Path, cwd: &Path, overlay: &Path) -> assert_cmd::Command {
    let mut command = skill_eval();
    command
        .current_dir(cwd)
        .arg("--harness-file")
        .arg(overlay)
        .args(["dispatch", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--task-index",
            "0",
            "--timeout",
            "5",
        ]);
    command
}

#[test]
fn initial_subject_reads_exact_frozen_prompt_bytes() {
    for stdin in [Some("text"), Some("claude-stream-json"), None] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (skill_dir, cwd, overlay, dispatch) = prepare(tmp.path(), stdin);
        assert_eq!(
            dispatch["harness_descriptor"]["dispatch"]["initial_subject"]["stdin"],
            json!(stdin)
        );
        // Resolve the original harness but remove all overlay launch settings. The
        // prepared launch still uses the fixture and the selected stdin transport.
        fs::write(&overlay, "label = \"claude-code\"\n").unwrap();
        let task = &dispatch["tasks"][0];
        let prompt = Path::new(task["dispatch_prompt_path"].as_str().unwrap());
        let bytes = fs::read(prompt).unwrap();
        assert!(std::str::from_utf8(&bytes).unwrap().contains(PROMPT));

        let delivery = stdin.map_or_else(
            || "file reference".to_owned(),
            |mode| format!("stdin ({mode})"),
        );
        dispatch_one(&skill_dir, &cwd, &overlay)
            .assert()
            .success()
            .stdout(contains(format!("Subject prompt delivery: {delivery}")));

        let outputs = Path::new(task["outputs_dir"].as_str().unwrap()).join("turn-1");
        let received = fs::read(outputs.join("stdin")).unwrap();
        match stdin {
            None => assert!(received.is_empty()),
            Some("text") => assert_eq!(received, bytes),
            Some("claude-stream-json") => {
                assert_eq!(received.iter().filter(|byte| **byte == b'\n').count(), 1);
                assert_eq!(received.last(), Some(&b'\n'));
                assert_eq!(
                    serde_json::from_slice::<Value>(&received).unwrap(),
                    json!({"type":"user","message":{"role":"user","content":std::str::from_utf8(&bytes).unwrap()}}),
                );
            }
            Some(other) => unreachable!("{other}"),
        }
        assert_eq!(fs::read(prompt).unwrap(), bytes);
        assert_eq!(
            fs::read_to_string(outputs.join("claude-events.jsonl")).unwrap(),
            format!("{EVENTS}\n")
        );
        assert_eq!(
            fs::read_to_string(outputs.join("claude-stderr.log")).unwrap(),
            STDERR
        );
    }
}

#[test]
fn unreadable_subject_prompt_prevents_launch() {
    for (stdin, failure) in [
        ("text", "missing"),
        ("text", "directory"),
        ("claude-stream-json", "missing"),
        ("claude-stream-json", "directory"),
        ("claude-stream-json", "utf8"),
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (skill_dir, cwd, overlay, dispatch) = prepare(tmp.path(), Some(stdin));
        let task = &dispatch["tasks"][0];
        let prompt = Path::new(task["dispatch_prompt_path"].as_str().unwrap());
        fs::remove_file(prompt).unwrap();
        match failure {
            "directory" => fs::create_dir(prompt).unwrap(),
            "utf8" => fs::write(prompt, [0xff]).unwrap(),
            _ => {}
        }
        dispatch_one(&skill_dir, &cwd, &overlay)
            .assert()
            .failure()
            .stderr(contains(format!(
                "turn 1: subject prompt delivery failed for {}:",
                prompt.display()
            )));
        let outputs = Path::new(task["outputs_dir"].as_str().unwrap()).join("turn-1");
        assert!(!outputs.join("started").exists());
        assert!(!outputs.join("claude-events.jsonl").exists());
        assert!(!Path::new(task["conversation_path"].as_str().unwrap()).exists());
    }
}
