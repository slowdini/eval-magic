//! Exercise the observation opt-in across the runner's four launch shapes.

use crate::helpers::*;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

const OBSERVER: &str = "observation_reader = \"claude-stream-json\"\n";

fn subject(answer: &str, resume: bool, plan: bool) -> String {
    let events = [
        json!({"type":"system","subtype":"init","session_id":"session-1"}),
        json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","name":"EnterPlanMode","id":"enter","input":{}}
        ]}}),
        json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"enter","is_error":true,"content":"denied"}
        ]}}),
        json!({"type":"result","subtype":"success","is_error":false,"result":answer}),
    ]
    .map(|event| event.to_string())
    .join("\n");
    let mut command = format!(
        "{} --text '{events}' --newline --write <outputs_dir>/claude.jsonl \
         --require-file <eval-root>/README.md --require-file <dispatch_prompt_path>",
        fixture(&[])
    );
    if plan {
        command.push_str(&format!(
            " && {} --write <outputs_dir>/launch-mode.txt{{mode_args}}",
            fixture(&[])
        ));
    }
    if resume {
        command.push_str(" && : {session_arg} {prompt_arg}");
    }
    command
}

fn selected_descriptor(observer: bool, shape: &str) -> String {
    let plan = shape == "planning";
    let initial = subject(
        if plan {
            "A proposed plan."
        } else {
            "First answer."
        },
        false,
        plan,
    );
    let mut descriptor = format!(
        "label = \"paired\"\n[tools]\nwrite = [\"Write\"]\nshell = [\"Bash\"]\n\
         [transcript]\nevents_filename = \"claude.jsonl\"\nparser = \"claude-stream-json\"\n\
         {}[dispatch]\nexec_template = {}\n",
        if observer { OBSERVER } else { "" },
        json!(initial)
    );
    if shape == "responder" {
        let verdict = r#"{"verdict":"answer","reply":"Continue.","rationale":"One detail left."}"#;
        let cmd = format!(
            "{} --write verdict.json --text '{verdict}' \
             --require-file <dispatch_prompt_path> && : <eval-root> <outputs_dir>",
            fixture(&[])
        );
        descriptor.push_str(&format!("responder_exec_template = {}\n", json!(cmd)));
    }
    if shape != "one-shot" {
        descriptor.push_str(&format!(
            "[conversation]\nresume_exec_template = {}\n",
            json!(subject("Final answer.", true, plan))
        ));
    }
    if plan {
        descriptor
            .push_str("[plan_mode]\nplan_args = \" --text plan\"\nact_args = \" --text act\"\n");
    }
    descriptor
}

fn snapshot(root: &Path, shape: &str, observer: bool) -> Value {
    let mut eval = json!({"id":"paired","prompt":"Improve the code.","expected_output":"Done."});
    match shape {
        "scripted" => eval["turns"] = json!([{"prompt":"Continue.","deliver_when":"always"}]),
        "responder" => eval["responder"] = json!({"type":"llm","max_turns":1}),
        "planning" => eval["plan_mode"] = json!(true),
        _ => {}
    }
    let evals = json!({"skill_name":"mr-review","evals":[eval]});
    let (skills, cwd) = setup(root, &evals.to_string());
    let descriptor = cwd.join("paired.toml");
    fs::write(&descriptor, selected_descriptor(observer, shape)).unwrap();
    let step = |name| {
        let mut cmd = skill_eval();
        cmd.current_dir(&cwd)
            .arg("--harness-file")
            .arg(&descriptor)
            .args([name, "--skill-dir"])
            .arg(&skills)
            .args(["--skill", "mr-review"]);
        cmd
    };
    step("run")
        .args(["--mode", "new-skill", "--responder-model", "fixture"])
        .assert()
        .success();
    step("dispatch")
        .args(["--iteration", "1", "--task-index", "0"])
        .assert()
        .success();
    step("record-runs")
        .args(["--iteration", "1"])
        .assert()
        .success();
    let manifest = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let task = &manifest["tasks"][0];
    let path = resolve_task_path(&cwd, &task["run_record_path"]);
    let run = read_json(&path);
    let observed = &run["observations"];
    let name = observed["reader"]["observation_reader"].as_str();
    assert_eq!(name, observer.then_some("claude-stream-json"));
    let events = observed["events"].as_array().unwrap();
    assert_eq!(
        events
            .iter()
            .any(|event| event["kind"] == "transition_outcome" && event["outcome"] == "failed"),
        observer
    );
    let mut legacy = run["conversation"].clone();
    legacy.as_object_mut().unwrap().remove("duration_ms");
    let count = if shape == "one-shot" { 1 } else { 2 };
    assert_eq!(
        legacy["delivered_followups"],
        count - 1,
        "{shape}: {legacy}"
    );
    let outputs = resolve_task_path(&cwd, &task["outputs_dir"]);
    let mut modes = Vec::new();
    if shape == "planning" {
        for number in 1..=count {
            modes.push(read_str(
                &outputs.join(format!("turn-{number}/launch-mode.txt")),
            ));
        }
        assert_eq!(modes, ["plan", "act"]);
        assert_eq!(legacy["plan"]["approved_in_round"], 2);
        legacy["plan"]
            .as_object_mut()
            .unwrap()
            .remove("artifact_path");
    }

    if !observer && shape == "one-shot" {
        fs::write(&descriptor, selected_descriptor(true, shape)).unwrap();
        step("record-runs")
            .args(["--iteration", "1", "--overwrite"])
            .assert()
            .success();
        let replay = read_json(&path);
        assert_eq!(
            replay["observations"]["reader"]["observation_reader"],
            "claude-stream-json"
        );
        assert_ne!(
            replay["observations"]["reader"]["effective_digest"],
            observed["reader"]["effective_digest"]
        );
        assert_eq!(
            replay["observations"]["reader"]["prepared_digest"],
            observed["reader"]["prepared_digest"]
        );
        assert_eq!(replay["tool_invocations"], run["tool_invocations"]);
    }
    let prompt = read_str(&resolve_task_path(&cwd, &task["dispatch_prompt_path"]))
        .replace(root.to_str().unwrap(), "@fixture@");
    let mut frozen = manifest["harness_descriptor"].clone();
    frozen["transcript"]
        .as_object_mut()
        .unwrap()
        .remove("observation_reader");
    json!({"descriptor": frozen, "guard": manifest["guard"], "prompt": prompt, "permissions": modes,
           "conversation": legacy, "tools": run["tool_invocations"], "final": run["final_message"]})
}

#[test]
fn passive_reader_does_not_change_runner_controls() {
    for shape in ["one-shot", "scripted", "responder", "planning"] {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let disabled = snapshot(&root.join("off"), shape, false);
        let enabled = snapshot(&root.join("on"), shape, true);
        assert_eq!(disabled, enabled, "{shape}");
    }
}
