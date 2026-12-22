use super::*;

fn claude_call(id: &str, name: &str) -> Value {
    json!({"type":"assistant","session_id":"s","message":{"content":[
        {"type":"tool_use","id":id,"name":name,"input":{"file_path":"/project/edit.txt"}}
    ]}})
}

fn claude_result(id: &str, is_error: bool) -> Value {
    json!({"type":"user","session_id":"s","message":{"content":[
        {"type":"tool_result","tool_use_id":id,"is_error":is_error,"content":"Tool response."}
    ]}})
}

fn claude_terminal(denials: &[(&str, &str)]) -> Value {
    let denials: Vec<_> = denials
        .iter()
        .map(|(id, name)| {
            json!({
                "tool_name":name,"tool_use_id":id,"tool_input":{"file_path":"/project/edit.txt"}
            })
        })
        .collect();
    json!({"type":"result","subtype":"success","session_id":"s","result":"Consider the plan.", "permission_denials":denials})
}

#[test]
fn denials_follow_call_mode_across_mid_round_switches() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "edit",
            condition: "with_skill",
        }],
    );
    let events = [
        claude_mode("default", "init"),
        claude_call("enter", "EnterPlanMode"),
        claude_result("enter", false),
        claude_mode("plan", "status"),
        claude_call("while-planning", "Edit"),
        claude_call("exit", "ExitPlanMode"),
        claude_result("exit", false),
        claude_mode("default", "status"),
        claude_call("while-acting", "Edit"),
        claude_result("while-acting", true),
        claude_result("while-planning", true),
        json!({"type":"assistant","session_id":"s","message":{"content":[{"type":"text","text":"Please approve the plan."}]}}),
        claude_terminal(&[("while-acting", "Edit"), ("while-planning", "Edit")]),
    ];
    write_transcript_file(&paths[0].outputs_dir, "claude-events.jsonl", jsonl(&events));
    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();
    let report = read_permission_denials(&iter);
    let rows = &report["tasks"][0]["denials"];
    assert_eq!(result.permission_denials, 1);
    assert_eq!(result.permission_denial_tasks, 1);
    assert_eq!(rows[0]["call_id"], "while-acting");
    assert!(rows[0]["plan_mode_attributed"].is_null());
    assert_eq!(rows[1]["call_id"], "while-planning");
    assert_eq!(rows[1]["round"], 1);
    assert_eq!(rows[1]["plan_mode_attributed"], true);
    let mut warnings = Vec::new();
    crate::pipeline::permission_denials::collect_warnings(&iter, &mut warnings);
    assert!(warnings[0].contains("had 1 permission-denied tool call"));
    let record = serde_json::to_value(read_run(&iter, "edit", "with_skill")).unwrap();
    let events = record["observations"]["events"].as_array().unwrap();
    assert!(events.iter().any(|event| event["kind"] == "project_change"
        && event["call_id"] == "while-planning"
        && event["outcome"] == "denied"));
    assert_eq!(
        record["observations"]["rounds"][0]["coverage"]["project_change"]["status"],
        "complete"
    );
}

#[test]
fn unresolved_denial_stays_visible() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "edit",
            condition: "with_skill",
        }],
    );
    let events = [
        claude_mode("plan", "init"),
        claude_call("exit", "ExitPlanMode"),
        claude_result("exit", false),
        claude_call("after-request", "Edit"),
        claude_result("after-request", true),
        claude_terminal(&[("after-request", "Edit")]),
    ];
    write_transcript_file(&paths[0].outputs_dir, "claude-events.jsonl", jsonl(&events));
    let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), false).unwrap();
    let report = read_permission_denials(&iter);
    assert_eq!(result.permission_denials, 1);
    let task = &report["tasks"][0];
    assert_eq!(task["plan_mode_attributed_count"], 0);
    assert_eq!(task["denial_count"], 1);
    assert_eq!(task["denials"][0]["call_id"], "after-request");
}

#[test]
fn interrupted_claude_refusal_uses_current_attempt_without_completion() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "edit",
            condition: "with_skill",
        }],
    );
    let task = &paths[0];
    let outputs = task.outputs_dir.join("turn-1");
    fs::create_dir_all(&outputs).unwrap();
    fs::remove_file(task.outputs_dir.join("conversation.json")).unwrap();
    let dispatch_path = iter.join("dispatch.json");
    let mut dispatch: Value = serde_json::from_slice(&fs::read(&dispatch_path).unwrap()).unwrap();
    dispatch["tasks"][0]["eval_root"] = json!(task.outputs_dir);
    fs::write(dispatch_path, dispatch.to_string()).unwrap();

    let cell = task.run_record_path.parent().unwrap();
    let opening: ConversationEvent = serde_json::from_value(json!({
        "type":"user_message","ordinal":0,"round":1,"text":"Inspect the project."
    }))
    .unwrap();
    let enter = |id: &str| {
        let mut attempt = CaptureAttempt::start(
            cell,
            CaptureTask::new("edit", "with_skill", None),
            id.into(),
            "claude-events.jsonl".into(),
        )
        .unwrap();
        attempt
            .enter(&task.outputs_dir, &outputs, &opening, None, None)
            .unwrap();
    };
    enter("first");
    let events = [
        claude_mode("plan", "init"),
        claude_call("refused", "Edit"),
        json!({"type":"assistant","session_id":"s","message":{"content":[{"type":"text","text":"Please approve the plan."}]}}),
        claude_terminal(&[("refused", "Edit")]),
    ];
    write_transcript_file(&outputs, "claude-events.jsonl", jsonl(&events));
    let harness = Harness::resolve("claude-code").unwrap();
    let result = record_runs(&iter, 1, harness, false).unwrap();
    assert_eq!(result.partial_observations, 1);
    assert_eq!(result.permission_denials, 0);
    let report = read_permission_denials(&iter);
    assert_eq!(report["tasks"][0]["plan_mode_attributed_count"], 1);
    assert_eq!(report["tasks"][0]["denials"][0]["call_id"], "refused");
    let record: Value =
        serde_json::from_slice(&fs::read(cell.join("partial-observations.json")).unwrap()).unwrap();
    let events = record["observations"]["events"].as_array().unwrap();
    assert!(events.iter().any(|event| event["kind"] == "project_change"
        && event["call_id"] == "refused"
        && event["outcome"] == "denied"));
    assert_eq!(
        record["observations"]["rounds"][0]["coverage"]["project_change"]["reason"],
        "interrupted"
    );
    assert!(!task.run_record_path.exists());

    let path = outputs.join("claude-events.jsonl");
    let mut torn = fs::read(&path).unwrap();
    torn.push(0xff);
    fs::write(&path, torn).unwrap();
    record_runs(&iter, 1, harness, true).unwrap();
    assert_eq!(read_permission_denials(&iter)["total_denials"], 1);

    enter("retry");
    record_runs(&iter, 1, harness, false).unwrap();
    assert_eq!(read_permission_denials(&iter)["total_denials"], 0);
}

#[test]
fn incomplete_or_conflicting_action_mode_keeps_later_refusals_visible() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "edit",
            condition: "with_skill",
        }],
    );
    for mode in [json!("default"), json!(17)] {
        let mut before = claude_call("earlier", "Read");
        before["permissionMode"] = mode.clone();
        let mut direct = claude_call("direct", "Edit");
        direct["permissionMode"] = json!("plan");
        let events = [
            claude_mode("plan", "init"),
            before,
            claude_result("earlier", false),
            claude_call("inferred", "Edit"),
            claude_result("inferred", true),
            direct,
            claude_result("direct", true),
            claude_terminal(&[("inferred", "Edit"), ("direct", "Edit")]),
        ];
        write_transcript_file(&paths[0].outputs_dir, "claude-events.jsonl", jsonl(&events));
        let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), true).unwrap();
        assert_eq!(result.permission_denials, 1, "explicit mode {mode}");
        let report = read_permission_denials(&iter);
        assert!(report["tasks"][0]["denials"][0]["plan_mode_attributed"].is_null());
        assert_eq!(
            report["tasks"][0]["denials"][1]["plan_mode_attributed"],
            true
        );
    }
}

#[test]
fn ambiguous_refusal_rows_cannot_suppress_or_prove_no_effect() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "edit",
            condition: "with_skill",
        }],
    );
    for scenario in [
        "missing id",
        "duplicate id",
        "duplicate result",
        "malformed prefix",
        "conflicting result",
        "different session",
    ] {
        let mut events = vec![claude_mode("plan", "init"), claude_call("edit", "Edit")];
        if scenario == "duplicate id" {
            events.push(claude_call("edit", "Edit"));
        }
        if scenario == "different session" {
            events[1]["session_id"] = json!("unrelated");
        }
        events.push(claude_result("edit", scenario != "conflicting result"));
        if scenario == "duplicate result" {
            let mut guard = claude_result("edit", true);
            guard["message"]["content"][0]["content"] = json!("eval guard: an ambiguous result");
            events.push(guard);
        }
        events.push(claude_terminal(&[(
            if scenario == "missing id" { "" } else { "edit" },
            "Edit",
        )]));
        let mut bytes = jsonl(&events);
        if scenario == "malformed prefix" {
            bytes = format!("broken JSON\n{bytes}");
        }
        write_transcript_file(&paths[0].outputs_dir, "claude-events.jsonl", bytes);
        let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), true).unwrap();
        assert_eq!(result.permission_denials, 1, "{scenario}");
        let run = read_run(&iter, "edit", "with_skill");
        assert!(
            !run.observations
                .unwrap()
                .events
                .iter()
                .any(
                    |event| event.kind == crate::core::ObservationKind::ProjectChange
                        && event.outcome == Some(crate::core::ObservationOutcome::Denied)
                ),
            "{scenario}"
        );
    }
}

#[test]
fn an_exit_spanning_the_plan_report_keeps_the_denial_visible() {
    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "edit",
            condition: "with_skill",
        }],
    );
    for (before, after, expected) in [
        (None, Some(false), 1),
        (None, Some(true), 1),
        (None, None, 1),
        (Some(false), None, 0),
        (Some(true), None, 0),
    ] {
        let mut events = vec![
            claude_mode("default", "init"),
            claude_call("exit", "ExitPlanMode"),
        ];
        if let Some(failed) = before {
            events.push(claude_result("exit", failed));
        }
        events.extend([
            claude_mode("plan", "status"),
            claude_call("edit", "Edit"),
            claude_result("edit", true),
        ]);
        if let Some(failed) = after {
            events.push(claude_result("exit", failed));
        }
        events.push(claude_terminal(&[("edit", "Edit")]));
        write_transcript_file(&paths[0].outputs_dir, "claude-events.jsonl", jsonl(&events));

        let result = record_runs(&iter, 1, Harness::resolve("claude-code").unwrap(), true).unwrap();
        assert_eq!(
            result.permission_denials, expected,
            "before={before:?}, after={after:?}"
        );
    }
}
