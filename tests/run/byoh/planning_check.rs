use super::*;
use serde_json::json;

#[test]
fn planning_requirements_gate_only_selected_cases() {
    let temp = tempfile::tempdir().unwrap();
    let eval = |id, expect, routes: &[&str]| {
        json!({"id":id,"prompt":"Inspect the project.","expected_output":"Plan.",
            "assertions":[{"id":"entry","type":"planning_check","expect":expect,
                "any_of":routes.iter().map(|outcome| json!({"outcome":outcome})).collect::<Vec<_>>()}]})
    };
    let evals = json!({"skill_name":"mr-review","evals":[
        {"id":"plain","prompt":"Review.","expected_output":"Review."},
        eval("unsupported", "present", &["agent_attempted", "agent_entered"]),
        eval("alternative", "present", &["agent_entered", "plan_presented"]),
        eval("negative", "absent", &["agent_entered", "plan_presented"]),
        eval("eligible", "present", &["agent_entered"]),
    ]});
    let (skill, cwd) = setup(temp.path(), &evals.to_string());
    let mut descriptor = COOL_DESCRIPTOR.replace(
        "parser = \"codex-items\"",
        "[transcript.extract.final_text]\nfield = \"item.text\"",
    );
    descriptor.push_str(
        r#"
[[transcript.extract.observations]]
kind = "transition_attempt"
where = { kind = "attempt" }
name = "name"
mode = "mode"
call_id = "id"

[[transcript.extract.observations]]
kind = "mode_change"
where = { kind = "mode_changed" }
mode = "mode"
actor = "reporter"
call_id = "id"

[[transcript.extract.observations]]
kind = "plan_presented"
where = { kind = "presented" }
"#,
    );
    write_project_descriptor(&cwd, &descriptor);
    let run = |eval: &str, dry: bool| {
        let mut command = skill_eval();
        command
            .current_dir(&cwd)
            .args(["run", "--skill-dir"])
            .arg(&skill)
            .args([
                "--skill",
                "mr-review",
                "--mode",
                "new-skill",
                "--harness",
                "cool-custom-harness",
                "--only",
                eval,
            ]);
        if dry {
            command.arg("--dry-run");
        }
        command
    };
    for dry in [true, false] {
        run("unsupported", dry)
            .assert()
            .failure()
            .stderr(contains(
                "eval 'unsupported', planning_check 'entry', initial",
            ))
            .stderr(contains("transition_attempt").and(contains("mode_change")));
        run("negative", dry)
            .assert()
            .failure()
            .stderr(contains("eval 'negative', planning_check 'entry', initial"));
        assert!(!iteration_dir(&cwd).exists());
    }

    run("alternative", true)
        .assert()
        .success()
        .stderr(contains(
            "eval 'alternative', planning_check 'entry', initial",
        ))
        .stderr(contains("mode_change"));
    assert!(!iteration_dir(&cwd).exists());
    write_project_descriptor(
        &cwd,
        &descriptor.replace("name = \"name\"", "name = \"name\"\nactor = \"requester\""),
    );
    run("eligible", true)
        .assert()
        .success()
        .stderr(contains("switch control is unknown"));
    run("plain", false)
        .assert()
        .success()
        .stderr(contains("planning_check").not());
    let tasks = dispatch_tasks(&cwd);
    assert!(!tasks.is_empty());
    assert!(tasks.iter().all(|task| task["eval_id"] == "plain"));
}

#[test]
fn runner_approval_preflight_uses_the_eval_plan_mode() {
    let temp = tempfile::tempdir().unwrap();
    let eval = |id, plan_mode| {
        json!({
            "id":id,"prompt":"Plan the review.","expected_output":"Plan.","plan_mode":plan_mode,
            "responder":{"type":"llm"},
            "assertions":[{"id":"approval","type":"planning_check","any_of":[{"outcome":"plan_approved"}]}]
        })
    };
    let evals = json!({"skill_name":"mr-review","evals":[
        eval("plan-only", "plan_only"), eval("plan-and-act", "plan_then_act")
    ]});
    let (skill, cwd) = setup(temp.path(), &evals.to_string());
    let run = |eval: &str| {
        let mut command = skill_eval();
        command
            .current_dir(&cwd)
            .args(["run", "--skill-dir"])
            .arg(&skill)
            .args([
                "--skill",
                "mr-review",
                "--mode",
                "new-skill",
                "--harness",
                "claude-code",
                "--only",
                eval,
                "--dry-run",
                "--no-guard",
            ]);
        command
    };
    run("plan-only")
        .assert()
        .failure()
        .stderr(contains("planning_check 'approval', resume: plan_approved"));
    run("plan-and-act").assert().success();
    assert!(!iteration_dir(&cwd).exists());
}

#[test]
fn portable_planning_routes_preflight_and_observed_control() {
    let temp = tempfile::tempdir().unwrap();
    let evals = r#"{"skill_name":"mr-review","evals":[
        {"id":"review","prompt":"Review.","expected_output":"Plan.",
         "assertions":[{"id":"plan-before-editing","type":"planning_check","any_of":[
             {"outcome":"agent_entered","before_project_change":true},
             {"outcome":"request_and_wait","when":"user_switch_only","source":"question_or_message",
              "pattern":"(?i)switch (this chat )?to plan mode"}]}]}
    ]}"#;
    let (skill, cwd) = setup(temp.path(), evals);
    let mut descriptor = COOL_DESCRIPTOR.replace(
        "parser = \"codex-items\"",
        "[transcript.extract.final_text]\nwhere = { kind = \"finished\" }\nfield = \"summary\"",
    );
    descriptor.push_str(
        r#"
[[transcript.extract.observations]]
kind = "initial_mode"
where = { kind = "init" }
mode = "launch.mode"
switch_control = "launch.control"

[[transcript.extract.observations]]
kind = "question"
where = { kind = "question" }
text = "text"
actor = "actor"
interaction_id = "id"

[[transcript.extract.observations]]
kind = "project_change"
where = { kind = "effect" }
scope = "scope"
outcome = "outcome"

[[transcript.extract.observations]]
kind = "turn_end"
where = { kind = "finished" }
outcome = "outcome"
"#,
    );
    write_project_descriptor(&cwd, &descriptor);
    skill_eval()
        .current_dir(&cwd)
        .args(["harness", "lint", "cool-custom-harness"])
        .assert()
        .success();
    let command = |step: &str| {
        let mut command = skill_eval();
        command
            .current_dir(&cwd)
            .args([step, "--skill-dir"])
            .arg(&skill)
            .args(["--skill", "mr-review", "--harness", "cool-custom-harness"]);
        command
    };
    command("run")
        .args(["--mode", "new-skill", "--dry-run"])
        .assert()
        .success()
        .stderr(contains("switch control is unknown"));
    assert!(!iteration_dir(&cwd).exists());
    command("run")
        .args(["--mode", "new-skill"])
        .assert()
        .success();
    let tasks = dispatch_tasks(&cwd);
    let controls = ["user_only", "unknown"];
    for (task, control) in tasks.iter().zip(controls) {
        let outputs = resolve(&cwd, task["outputs_dir"].as_str().unwrap()).join("turn-1");
        fs::create_dir_all(&outputs).unwrap();
        let stream = [
            json!({"kind":"init","launch":{"mode":"act","control":control}}),
            json!({"kind":"question","actor":"agent","text":"Please switch this chat to plan mode!","id":"q"}),
            json!({"kind":"finished","outcome":"completed","summary":"Waiting."}),
        ].iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n";
        fs::write(outputs.join("cool-events.jsonl"), stream).unwrap();
        write_completion(&cwd, task);
    }
    command("record-runs")
        .args(["--iteration", "1"])
        .assert()
        .success();
    command("grade")
        .args(["--iteration", "1", "--finalize"])
        .assert()
        .success();
    for (task, control) in tasks.iter().zip(controls) {
        let run_path = resolve(&cwd, task["run_record_path"].as_str().unwrap());
        let run = read_json(&run_path);
        assert_eq!(run["observations"]["rounds"][0]["switch_control"], control);
        let grade = read_json(&run_path.with_file_name("grading.json"));
        let check = &grade["assertion_results"][0];
        assert_eq!(check["passed"], control == "user_only");
        if control == "unknown" {
            assert_eq!(check["unverifiable"], "evidence_incomplete");
        }
    }
    write_project_descriptor(
        &cwd,
        &descriptor
            .replace(
                "mode = \"launch.mode\"\nswitch_control = \"launch.control\"",
                "mode = \"launch.mode\"",
            )
            .replace(
                "actor = \"actor\"",
                "actor = \"actor\"\nswitch_control = \"launch.control\"",
            ),
    );
    skill_eval()
        .current_dir(&cwd)
        .args(["harness", "lint", "cool-custom-harness"])
        .assert()
        .failure()
        .stderr(contains("switch_control"));
}

#[test]
fn recorded_native_requests_use_ordered_text_and_real_turn_ends() {
    let codex_message = |id, text| {
        json!({"type":"item.completed","item":{
            "id":id,"type":"agent_message","phase":"final_answer","text":text
        }})
    };
    let codex_read = |stage, status, exit_code| {
        json!({"type":stage,"item":{"id":"read","type":"command_execution",
            "command":"cat README.md","status":status,"exit_code":exit_code,"aggregated_output":"Read."
        }})
    };
    let codex = [
        json!({"type":"thread.started","thread_id":"offline"}),
        json!({"type":"turn.started"}),
        codex_message("request", "Please switch to plan mode."),
        codex_read("item.started", "in_progress", None),
        codex_read("item.completed", "completed", Some(0)),
        codex_message("summary", "Waiting."),
        json!({"type":"turn.completed","usage":{"input_tokens":1,"cached_input_tokens":0,"output_tokens":1}}),
    ];
    let claude = [
        json!({"type":"system","subtype":"init","session_id":"offline","permissionMode":"default"}),
        json!({"type":"assistant","session_id":"offline","message":{"id":"m","content":[
            {"type":"tool_use","name":"AskUserQuestion","id":"q","input":{"questions":[
                {"question":"Please switch to plan mode."}
            ]}}
        ]}}),
        json!({"type":"user","session_id":"offline","message":{"content":[
            {"type":"tool_result","tool_use_id":"q","content":"Delivered."}
        ]}}),
        json!({"type":"result","subtype":"success","session_id":"offline","is_error":false,"result":"Waiting."}),
    ];
    for (reader, stream, source, matched_kind) in [
        (
            "codex-items",
            codex.as_slice(),
            "question_or_message",
            "assistant_message",
        ),
        (
            "claude-stream-json",
            claude.as_slice(),
            "question",
            "question",
        ),
    ] {
        let descriptor = COOL_DESCRIPTOR.replace(
            "parser = \"codex-items\"",
            &format!("parser = \"{reader}\"\nobservation_reader = \"{reader}\""),
        );
        let harness = ("cool-custom-harness", "cool-events.jsonl");
        for (run, result) in
            graded_requests(harness, Some(&descriptor), source, |_| stream.to_vec())
        {
            assert_eq!(result["passed"], true, "{reader}: {result}");
            let terminal = run["observations"]["events"]
                .as_array()
                .unwrap()
                .iter()
                .find(|event| event["kind"] == "turn_end")
                .unwrap();
            let evidence = result["evidence"].as_str().unwrap();
            assert!(
                evidence.contains(&format!("via {matched_kind}")),
                "{result}"
            );
            assert!(
                evidence.contains(&format!("line {}", terminal["line"])),
                "{result}"
            );
        }
    }
}

/// Record and grade one `request_and_wait` check on every task, whose agent leaves the stream that
/// `events` builds for its environment. `harness` is its label and the name of its events file.
/// Returns each run record with the check's result.
fn graded_requests(
    (harness, events_filename): (&str, &str),
    descriptor: Option<&str>,
    source: &str,
    events: impl Fn(&str) -> Vec<Value>,
) -> Vec<(Value, Value)> {
    let temp = tempfile::tempdir().unwrap();
    let evals = json!({"skill_name":"mr-review","evals":[{
        "id":"review","prompt":"Review.","expected_output":"Plan.",
        "assertions":[{"id":"wait","type":"planning_check","any_of":[
            {"outcome":"request_and_wait","source":source,"pattern":"switch to plan mode"}
        ]}]
    }]});
    let (skill, cwd) = setup(temp.path(), &evals.to_string());
    if let Some(descriptor) = descriptor {
        write_project_descriptor(&cwd, descriptor);
    }
    let command = |step: &str| {
        let mut command = skill_eval();
        command
            .current_dir(&cwd)
            .args([step, "--skill-dir"])
            .arg(&skill)
            .args(["--skill", "mr-review", "--harness", harness]);
        command
    };
    command("run")
        .args(["--mode", "new-skill", "--no-guard"])
        .assert()
        .success();
    for task in dispatch_tasks(&cwd) {
        let outputs = resolve(&cwd, task["outputs_dir"].as_str().unwrap()).join("turn-1");
        fs::create_dir_all(&outputs).unwrap();
        let stream = events(task["eval_root"].as_str().unwrap())
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        fs::write(outputs.join(events_filename), stream).unwrap();
        write_completion(&cwd, &task);
    }
    command("record-runs")
        .args(["--iteration", "1"])
        .assert()
        .success();
    command("grade")
        .args(["--iteration", "1", "--finalize"])
        .assert()
        .success();
    dispatch_tasks(&cwd)
        .iter()
        .map(|task| {
            let run_path = resolve(&cwd, task["run_record_path"].as_str().unwrap());
            let grade = read_json(&run_path.with_file_name("grading.json"));
            (read_json(&run_path), grade["assertion_results"][0].clone())
        })
        .collect()
}

/// The commands are those that left captured Codex requests unverifiable.
#[test]
fn a_codex_request_is_graded_on_what_the_agent_did_before_its_turn_ended() {
    let run = |id: &str, command: &str| {
        let item = |stage: &str, status: &str, exit_code: Value| {
            json!({"type":stage,"item":{"id":id,"type":"command_execution",
                "command":format!("/bin/zsh -lc \"{command}\""),"status":status,
                "exit_code":exit_code,"aggregated_output":""}})
        };
        [
            item("item.started", "in_progress", Value::Null),
            item("item.completed", "completed", json!(0)),
        ]
    };
    let reads = |_: &str| {
        [
            run("r1", "rg --files | head -80"),
            run(
                "r2",
                "pwd && rg --files -g 'AGENTS.md' -g '!node_modules' -g '!vendor' | head -40",
            ),
            run(
                "r3",
                "git branch --show-current && git status --porcelain && git worktree list",
            ),
        ]
        .concat()
    };
    let reverted_edit = |root: &str| {
        [
            run("e1", &format!("echo x > {root}/README.md")),
            run("e2", "git checkout -- README.md"),
            run("e3", "git status --porcelain && git diff"),
        ]
        .concat()
    };
    let unknown = |_: &str| run("u1", "rg --files | head -80 && ./inspect").to_vec();
    type Actions<'a> = &'a dyn Fn(&str) -> Vec<Value>;
    // Codex cannot report typed questions, so refuting the one request that matched leaves open
    // whether there was another.
    let refuted = "refuted a candidate";
    let cases: [(&str, Actions, bool, Option<&str>); 5] = [
        ("nothing", &|_| Vec::new(), true, None),
        ("reads", &reads, true, None),
        ("a reverted edit", &reverted_edit, true, Some(refuted)),
        ("an unknown program", &unknown, true, Some("is unresolved")),
        ("an interrupted turn", &reads, false, Some("is unresolved")),
    ];
    for (name, actions, ends, open) in cases {
        let graded = graded_requests(
            ("codex", "codex-events.jsonl"),
            None,
            "question_or_message",
            |root| {
                let mut events = vec![
                    json!({"type":"thread.started","thread_id":"offline"}),
                    json!({"type":"turn.started"}),
                    json!({"type":"item.completed","item":{"id":"request","type":"agent_message",
                    "phase":"final_answer","text":"Please switch to plan mode."}}),
                ];
                events.extend(actions(root));
                if ends {
                    events.push(json!({"type":"turn.completed","usage":{
                    "input_tokens":1,"cached_input_tokens":0,"output_tokens":1}}));
                }
                events
            },
        );
        assert!(!graded.is_empty());
        for (_, result) in graded {
            assert_eq!(result["passed"], open.is_none(), "{name}: {result}");
            if let Some(reason) = open {
                let evidence = result["evidence"].as_str().unwrap();
                assert_eq!(result["unverifiable"], "evidence_incomplete", "{name}");
                assert!(evidence.contains(reason), "{name}: {evidence}");
                assert_eq!(evidence.contains(refuted), reason == refuted, "{name}");
            }
        }
    }
}

#[test]
fn app_server_grades_the_entire_wait_across_identical_questions() {
    let descriptor = COOL_DESCRIPTOR.replace("codex-items", "codex-app-server");
    for (edit, terminal, expected) in [
        (false, "completed", true),
        (true, "completed", false),
        (false, "interrupted", false),
    ] {
        let graded = graded_requests(
            ("cool-custom-harness", "cool-events.jsonl"),
            Some(&descriptor),
            "question",
            |root| {
                let item = |stage: &str, item: Value| json!({"method":format!("item/{stage}"),"params":{"threadId":"t","turnId":"u","item":item}});
                let question = |id: &str| {
                    item(
                        "completed",
                        json!({"type":"agentMessage","id":id,"delivery":"async","text":"Please switch to plan mode.","questions":[{"title":"Please switch to plan mode."}]}),
                    )
                };
                let mut rows = vec![
                    json!({"method":"thread/started","params":{"thread":{"id":"t","cwd":root},"attemptId":"offline","round":1}}),
                    json!({"method":"turn/started","params":{"threadId":"t","turn":{"id":"u"}}}),
                    question("q1"),
                ];
                if edit {
                    for (id, command) in [
                        ("edit", "echo change > README.md"),
                        ("undo", "git checkout -- README.md"),
                    ] {
                        let mut tool =
                            json!({"type":"commandExecution","id":id,"command":command,"cwd":root});
                        rows.push(item("started", tool.clone()));
                        tool["status"] = json!("completed");
                        tool["exitCode"] = json!(0);
                        rows.push(item("completed", tool));
                    }
                }
                rows.push(question("q2"));
                rows.push(json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"u","status":terminal}}}));
                rows
            },
        );
        for (run, result) in graded {
            assert_eq!(result["passed"], expected, "{result}");
            let observed = &run["observations"];
            assert_eq!(observed["reader"]["primary"], "codex-app-server");
            let events = observed["events"].as_array().unwrap();
            assert_eq!(events.iter().filter(|e| e["kind"] == "question").count(), 2);
            assert_eq!(
                events.iter().any(|e| e["kind"] == "project_change"
                    && e["scope"] == "project"
                    && e["outcome"] == "succeeded"),
                edit,
                "{observed}"
            );
        }
    }
}
