use super::*;

fn negative_multi_evals() -> Value {
    json!({
        "skill_name": ["mr-review", "supporting-skill"],
        "evals": [{
            "id": "e1",
            "prompt": "review this MR",
            "expected_output": "a review",
            "skill_should_trigger": false
        }]
    })
}

/// A negative eval over a two-skill treatment is checked per member, and one used member
/// fails the run.
#[test]
fn negative_multi_skill_eval_checks_every_member_and_one_use_fails_the_run() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &negative_multi_evals().to_string());
    add_skill(&skill_dir, "supporting-skill");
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

    let iteration = iteration_dir(&cwd);
    let dispatch = read_json(&iteration.join("dispatch.json"));
    let mut cell = None;
    let mut members = Vec::new();
    for task in dispatch["tasks"].as_array().unwrap() {
        if task["condition"] != "with_skill" {
            write_default_task_result(&cwd, task, "done");
            continue;
        }
        // Only the second member's skill is called.
        let slug = task["skills"][1]["staged_skill_slug"].as_str().unwrap();
        let tool_use = json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant",
            "content": [{"type": "tool_use", "id": "toolu_1", "name": "Skill",
                         "input": {"skill": slug}}]}});
        let tool_result = json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "toolu_1", "content": "loaded"}]}});
        let result = json!({"type": "result", "subtype": "success", "is_error": false,
            "result": "a review", "duration_ms": 5, "usage": {"input_tokens": 1, "output_tokens": 1}});
        write_task_transcript(
            &cwd,
            task,
            "claude-events.jsonl",
            &format!("{tool_use}\n{tool_result}\n{result}\n"),
        );
        members = task["skills"]
            .as_array()
            .unwrap()
            .iter()
            .map(|skill| skill["name"].as_str().unwrap().to_string())
            .collect();
        cell = Some(
            resolve_task_path(&cwd, &task["run_record_path"])
                .parent()
                .unwrap()
                .to_path_buf(),
        );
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
    skill_eval()
        .current_dir(&cwd)
        .args(["finalize", "--skill-dir"])
        .arg(&skill_dir)
        .args(common)
        .assert()
        .success();

    let cell = cell.expect("a with_skill task");
    let responses = cell.join("judge-responses");
    let first = read_json(&responses.join("__skill_not_invoked__skill-1.json"));
    let second = read_json(&responses.join("__skill_not_invoked__skill-2.json"));
    assert_eq!(first["passed"], true, "{first}");
    assert_eq!(first["skill_name"], json!(members[0]));
    assert_eq!(second["passed"], false, "{second}");
    assert_eq!(second["via"], "signature");
    assert_eq!(second["skill_name"], json!(members[1]));

    let grading = read_json(&cell.join("grading.json"));
    assert_eq!(grading["meta_results"].as_array().unwrap().len(), 2);
    assert_eq!(grading["meta_summary"]["skill_invoked"], true, "{grading}");
    let benchmark = read_json(&iteration.join("benchmark.json"));
    assert_eq!(
        benchmark["run_summary"]["with_skill"]["skill_non_invocation"],
        json!({"n": 1, "rate": 0.0, "unverifiable": 0}),
        "{benchmark}"
    );
}
