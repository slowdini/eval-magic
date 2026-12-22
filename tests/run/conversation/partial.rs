use super::*;
use serde_json::json;

fn pipeline_step(cwd: &Path, skill: &Path, step: &str) -> assert_cmd::Command {
    let mut command = skill_eval();
    command
        .current_dir(cwd)
        .args([step, "--skill-dir"])
        .arg(skill)
        .args([
            "--skill",
            "mr-review",
            "--harness",
            "claude-code",
            "--iteration",
            "1",
        ]);
    command
}

fn capture(cwd: &Path, message: &str, exit: &str) {
    let body = json!({
        "type": "assistant", "session_id": "native",
        "message": {"content": [
            {"type": "text", "text": message},
            {"type": "tool_use", "id": "call", "name": "Read", "input": {"file_path": "src/lib.txt"}}
        ]}
    });
    let data = format!("{body}\n").replace('"', "\\\"");
    stub_exec_template(
        cwd,
        &format!(
            "{} # <eval-root> <dispatch_prompt_path> {{mode_args}}{{model_arg}}",
            fixture(&[
                "--text",
                &data,
                "--write",
                "<outputs_dir>/claude-events.jsonl",
                "--exit",
                exit
            ])
        ),
    );
}

#[test]
fn interrupted_capture_is_bound_to_the_launched_attempt() {
    let temp = tempfile::tempdir().unwrap();
    let marker_command = fixture(&["--text", "started", "--write", "check-launched"]);
    let evals = json!({"skill_name": "mr-review", "evals": [{
        "id": "one-shot", "prompt": "Fix the date.", "expected_output": "fixed",
        "assertions": [
            {"id": "judge", "type": "llm_judge", "rubric": "Check the date."},
            {"id": "command", "type": "command_check", "command": marker_command},
            {"id": "mutation", "type": "mutation_check", "command": fixture(&["--exit", "0"]),
             "mutant": {"replace": {"src/lib.txt": "mutants/replacement.txt"}}}
        ]
    }]});
    let (skill, cwd) = setup(temp.path(), &evals.to_string());
    fs::create_dir_all(temp.path().join("codebase/src")).unwrap();
    fs::write(temp.path().join("codebase/src/lib.txt"), "original").unwrap();
    let mutants = skill.join("mr-review/evals/mutants");
    fs::create_dir_all(&mutants).unwrap();
    fs::write(mutants.join("replacement.txt"), "mutated").unwrap();
    prepare_one_shot_run(&skill, &cwd, "claude-code");
    let iteration = iteration_dir(&cwd);
    let dispatch_path = iteration.join("dispatch.json");
    let dispatch = read_json(&dispatch_path);
    let task = &dispatch["tasks"][0];
    let run = Path::new(task["run_record_path"].as_str().unwrap());
    let cell = run.parent().unwrap();
    let completion = Path::new(task["conversation_path"].as_str().unwrap());
    let timing = Path::new(task["timing_path"].as_str().unwrap());
    let marker = cell.join("capture-attempt.json");
    let partial = cell.join("partial-observations.json");
    let extra_round = Path::new(task["outputs_dir"].as_str().unwrap()).join("turn-4");
    let current_tool = Path::new(task["eval_root"].as_str().unwrap()).join("check-launched");
    fs::create_dir_all(&extra_round).unwrap();
    fs::write(
        extra_round.join("claude-events.jsonl"),
        b"{\"type\":\"result\",\"result\":\"stale\"}\n",
    )
    .unwrap();

    capture(&cwd, "Which timezone?", "9");
    dispatch_one(&skill, &cwd, "claude-code", 0, false)
        .assert()
        .failure()
        .stderr(contains("harness command for turn 1 exited"));
    pipeline_step(&cwd, &skill, "record-runs")
        .assert()
        .success()
        .stdout(contains("skipped (missing completion artifact): 2"))
        .stdout(contains("partial observations: 1"));
    let first = read_json(&marker);
    assert_eq!(first["rounds"].as_array().unwrap().len(), 1);
    let record = read_json(&partial);
    assert_eq!(record["attempt_id"], first["attempt_id"]);
    assert_eq!(record["reason"], "missing_completion");
    assert!(record.get("final_message").is_none());
    let events = record["observations"]["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event["text"] == "Which timezone?")
    );
    assert!(events.iter().any(|event| event["kind"] == "tool_call"));
    assert!(events.iter().all(|event| event["round"] == 1));
    assert!(!completion.exists());
    assert!(!run.exists());
    assert!(!timing.exists());

    pipeline_step(&cwd, &skill, "ingest").assert().success();
    assert!(!current_tool.exists());
    assert!(!cell.join("command-checks").exists());
    assert!(!cell.join("mutation-checks").exists());
    assert!(
        read_json(&iteration.join("judge-tasks.json"))["tasks"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    capture(&cwd, "Completed first answer.", "0");
    dispatch_one(&skill, &cwd, "claude-code", 0, true)
        .assert()
        .success();
    pipeline_step(&cwd, &skill, "ingest").assert().success();
    let old_manifest = fs::read(iteration.join("judge-tasks.json")).unwrap();
    for directory in ["command-checks", "mutation-checks"] {
        fs::remove_dir_all(cell.join(directory)).unwrap();
    }
    if current_tool.exists() {
        fs::remove_file(&current_tool).unwrap();
    }
    let completed_bytes = fs::read(completion).unwrap();
    let old_run = fs::read(run).unwrap();
    let old_timing = fs::read(timing).unwrap();
    let completed = read_json(&marker);
    assert_ne!(completed["attempt_id"], first["attempt_id"]);
    assert_eq!(
        read_json(run)["observations"]["attempt_id"],
        completed["attempt_id"]
    );
    assert!(
        !read_json(&iteration.join("judge-tasks.json"))["tasks"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let latest_plan = fs::read(&dispatch_path).unwrap();
    let mut invalid = read_json(&dispatch_path);
    invalid["tasks"][0]["eval_root"] = Value::Null;
    fs::write(&dispatch_path, invalid.to_string()).unwrap();
    dispatch_one(&skill, &cwd, "claude-code", 0, true)
        .assert()
        .failure()
        .stderr(contains("missing eval_root"));
    assert_eq!(fs::read(completion).unwrap(), completed_bytes);
    assert_ne!(read_json(&marker)["attempt_id"], completed["attempt_id"]);
    pipeline_step(&cwd, &skill, "record-runs")
        .assert()
        .success()
        .stdout(contains("partial observations: 0"))
        .stderr(contains("Planning evidence withheld."));
    fs::write(&dispatch_path, latest_plan).unwrap();

    capture(&cwd, "Interrupted again.", "9");
    dispatch_one(&skill, &cwd, "claude-code", 0, true)
        .assert()
        .failure();
    assert!(!completion.exists());
    // A copied or surviving old completion cannot attest to this new launch.
    fs::write(completion, &completed_bytes).unwrap();
    pipeline_step(&cwd, &skill, "record-runs")
        .assert()
        .success()
        .stdout(contains("partial observations: 1"))
        .stderr(contains("Planning evidence withheld."));
    assert_eq!(fs::read(run).unwrap(), old_run);
    assert_eq!(fs::read(timing).unwrap(), old_timing);
    let latest = read_json(&partial);
    assert_ne!(latest["attempt_id"], completed["attempt_id"]);
    assert!(
        latest["observations"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["text"] == "Interrupted again.")
    );
    pipeline_step(&cwd, &skill, "dispatch")
        .arg("--judges")
        .assert()
        .failure()
        .stderr(contains("attempt"));

    pipeline_step(&cwd, &skill, "ingest")
        .arg("--overwrite")
        .assert()
        .success()
        .stderr(contains("Planning evidence withheld."));
    assert!(!current_tool.exists());
    assert!(!cell.join("command-checks").exists());
    assert!(!cell.join("mutation-checks").exists());
    assert!(
        read_json(&iteration.join("judge-tasks.json"))["tasks"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    fs::write(iteration.join("judge-tasks.json"), old_manifest).unwrap();

    capture(&cwd, "Genuine retry.", "0");
    dispatch_one(&skill, &cwd, "claude-code", 0, true)
        .assert()
        .success();
    pipeline_step(&cwd, &skill, "record-runs")
        .arg("--overwrite")
        .assert()
        .success();
    assert_eq!(read_json(run)["final_message"], "Genuine retry.");
    assert_eq!(
        read_json(run)["observations"]["attempt_id"],
        read_json(&marker)["attempt_id"]
    );
    // The earlier manifest remains stale even after the new full run exists.
    pipeline_step(&cwd, &skill, "dispatch")
        .arg("--judges")
        .assert()
        .failure()
        .stderr(contains("attempt"));

    // #514 prepares delivery before entering the round. Old evidence must not
    // return when this later overwrite never gets to the harness.
    let mut plan = read_json(&dispatch_path);
    plan["harness_descriptor"]["dispatch"]["initial_subject"] = json!({
        "stdin": "text",
        "exec_template": plan["harness_descriptor"]["dispatch"]["exec_template"].as_str().unwrap().replace("<dispatch_prompt_path>", "")
    });
    fs::write(&dispatch_path, plan.to_string()).unwrap();
    fs::remove_file(task["dispatch_prompt_path"].as_str().unwrap()).unwrap();
    let prior_attempt = read_json(&marker)["attempt_id"].clone();
    dispatch_one(&skill, &cwd, "claude-code", 0, true)
        .assert()
        .failure()
        .stderr(contains("subject prompt delivery failed"));
    let failed_delivery = read_json(&marker);
    assert_ne!(failed_delivery["attempt_id"], prior_attempt);
    assert_eq!(failed_delivery["rounds"], json!([]));
    pipeline_step(&cwd, &skill, "record-runs")
        .assert()
        .success()
        .stdout(contains("partial observations: 0"));
}

#[test]
fn interrupted_resume_excludes_a_mismatched_native_session() {
    let temp = tempfile::TempDir::new().unwrap();
    let evals = json!({"skill_name":"mr-review","evals":[{
        "id":"resume","prompt":"Check the date.","expected_output":"Done.",
        "turns":[{"prompt":"Keep going.","deliver_when":"always"}]
    }]});
    let (skill, cwd) = setup(temp.path(), &evals.to_string());
    prepare_one_shot_run(&skill, &cwd, "claude-code");
    let iteration = iteration_dir(&cwd);
    let dispatch_path = iteration.join("dispatch.json");
    let mut dispatch = read_json(&dispatch_path);
    let stub = |session: &str, text: &str| {
        let data = format!("{}\n{}\n",
            json!({"type":"system","session_id":session}),
            json!({"type":"assistant","session_id":session,"message":{"content":[{"type":"text","text":text}]}}),
        ).replace('"', "\\\"");
        fixture(&[
            "--text",
            &data,
            "--write",
            "<outputs_dir>/claude-events.jsonl",
        ])
    };
    dispatch["harness_descriptor"]["dispatch"]["exec_template"] = json!(format!(
        "{} # <eval-root> <dispatch_prompt_path> {{mode_args}}{{model_arg}}",
        stub("expected", "Earlier verified message."),
    ));
    dispatch["harness_descriptor"]["conversation"]["resume_exec_template"] = json!(format!(
        "{} # <eval-root> {{mode_args}}{{model_arg}} {{session_arg}} {{prompt_arg}}",
        stub("unrelated", "Wrong session message."),
    ));
    fs::write(&dispatch_path, dispatch.to_string()).unwrap();
    dispatch_one(&skill, &cwd, "claude-code", 0, false)
        .assert()
        .failure()
        .stderr(contains(
            "resumed session \"unrelated\", expected \"expected\"",
        ));
    pipeline_step(&cwd, &skill, "record-runs")
        .assert()
        .success()
        .stdout(contains("partial observations: 1"));
    let run = std::path::PathBuf::from(dispatch["tasks"][0]["run_record_path"].as_str().unwrap());
    let partial = read_json(&run.parent().unwrap().join("partial-observations.json"));
    let events = partial["observations"]["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event["text"] == "Earlier verified message.")
    );
    assert!(
        events
            .iter()
            .all(|event| event["text"] != "Wrong session message.")
    );
    assert_eq!(
        partial["observations"]["rounds"][1]["coverage"]["assistant_message"]["reason"],
        "uncorrelated"
    );
    assert!(!run.exists());

    // The primary summary trusts the init's session, and the duplicate terminal
    // text does not create a second assistant observation.
    dispatch["harness_descriptor"]["dispatch"]["exec_template"] = json!(format!(
        "{} # <eval-root> <dispatch_prompt_path> {{mode_args}}{{model_arg}}",
        stub("expected", "Fresh verified lead-up."),
    ));
    let raw = format!("{}\n{}\n{}\n",
        json!({"type":"system","session_id":"expected"}),
        json!({"type":"assistant","session_id":"expected","message":{"content":[{"type":"text","text":"Terminal session is wrong."}]}}),
        json!({"type":"result","subtype":"success","session_id":"unrelated","result":"Terminal session is wrong."}),
    ).replace('"', "\\\"");
    dispatch["harness_descriptor"]["conversation"]["resume_exec_template"] = json!(format!(
        "{} # <eval-root> {{mode_args}}{{model_arg}} {{session_arg}} {{prompt_arg}}",
        fixture(&[
            "--text",
            &raw,
            "--write",
            "<outputs_dir>/claude-events.jsonl",
            "--exit",
            "9"
        ]),
    ));
    fs::write(&dispatch_path, dispatch.to_string()).unwrap();
    dispatch_one(&skill, &cwd, "claude-code", 0, true)
        .assert()
        .failure()
        .stderr(contains("harness command for turn 2 exited"));
    pipeline_step(&cwd, &skill, "record-runs")
        .assert()
        .success()
        .stdout(contains("partial observations: 1"));
    let partial = read_json(&run.parent().unwrap().join("partial-observations.json"));
    let events = partial["observations"]["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event["text"] == "Fresh verified lead-up.")
    );
    assert!(
        events
            .iter()
            .all(|event| event["text"] != "Terminal session is wrong.")
    );
    assert_eq!(
        partial["observations"]["rounds"][1]["coverage"]["assistant_message"]["reason"],
        "uncorrelated"
    );
}
