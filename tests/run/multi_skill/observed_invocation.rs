use super::*;

fn mixed_evals() -> Value {
    json!({
        "skill_name": ["mr-review", "supporting-skill"],
        "evals": [
            {"id": "positive", "prompt": "review this MR", "expected_output": "a review"},
            {"id": "observed", "prompt": "route this request", "expected_output": "a review",
             "skill_should_trigger": null}
        ]
    })
}

/// An observe-only eval records which members fired in `skill_invocations`, but stays out of
/// the invocation rate and its warning, while a positive eval in the same run still counts.
#[test]
fn observed_eval_feeds_per_skill_counts_but_not_the_invocation_rate() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &mixed_evals().to_string());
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
    let mut observed_cell = None;
    for task in dispatch["tasks"].as_array().unwrap() {
        if task["condition"] != "with_skill" {
            write_default_task_result(&cwd, task, "done");
            continue;
        }
        // The positive eval uses its first member; the observed one uses none, which would
        // pull the invocation rate to 50% and raise its warning if it were counted.
        let mut events = String::new();
        if task["eval_id"] == "positive" {
            let slug = task["skills"][0]["staged_skill_slug"].as_str().unwrap();
            let tool_use = json!({"type": "assistant", "message": {"id": "msg_1", "role": "assistant",
                "content": [{"type": "tool_use", "id": "toolu_1", "name": "Skill",
                             "input": {"skill": slug}}]}});
            let tool_result = json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "loaded"}]}});
            events.push_str(&format!("{tool_use}\n{tool_result}\n"));
        }
        let result = json!({"type": "result", "subtype": "success", "is_error": false,
            "result": "a review", "duration_ms": 5, "usage": {"input_tokens": 1, "output_tokens": 1}});
        events.push_str(&format!("{result}\n"));
        write_task_transcript(&cwd, task, "claude-events.jsonl", &events);
        if task["eval_id"] == "observed" {
            observed_cell = Some(
                resolve_task_path(&cwd, &task["run_record_path"])
                    .parent()
                    .unwrap()
                    .to_path_buf(),
            );
        }
    }
    let common = [
        "--skill",
        "mr-review",
        "--iteration",
        "1",
        "--harness",
        "claude-code",
    ];
    for command in ["ingest", "finalize"] {
        let output = skill_eval()
            .current_dir(&cwd)
            .args([command, "--skill-dir"])
            .arg(&skill_dir)
            .args(common)
            .assert()
            .success()
            .get_output()
            .clone();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(!stderr.contains("meta-check"), "{stderr}");
        assert!(!stderr.contains("skill_should_trigger"), "{stderr}");
    }

    let cell = observed_cell.expect("an observed with_skill task");
    let responses = cell.join("judge-responses");
    for member in [1, 2] {
        let response =
            read_json(&responses.join(format!("__skill_invocation_observed__skill-{member}.json")));
        assert_eq!(response["passed"], false, "{response}");
    }
    let grading = read_json(&cell.join("grading.json"));
    assert_eq!(grading["meta_summary"]["skill_invoked"], false, "{grading}");

    let benchmark = read_json(&iteration.join("benchmark.json"));
    let with_skill = &benchmark["run_summary"]["with_skill"];
    // Only the positive eval is in the rate.
    assert_eq!(with_skill["skill_invocation_n"], json!(1), "{benchmark}");
    assert_eq!(
        with_skill["skill_invocation_rate"],
        json!(1.0),
        "{benchmark}"
    );
    // Both evals feed the per-skill counts.
    assert_eq!(
        with_skill["skill_invocations"],
        json!({"mr-review": {"n": 2, "rate": 0.5}, "supporting-skill": {"n": 2, "rate": 0.0}}),
        "{benchmark}"
    );
    let warnings = benchmark["validity_warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .all(|warning| !warning.as_str().unwrap().contains("invocation rate")),
        "{warnings:?}"
    );
    assert!(
        with_skill.get("skill_non_invocation").is_none(),
        "{benchmark}"
    );
}
