use super::*;

#[test]
fn act_start_keeps_verified_draft_without_approving_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = ONE_PLAN_EVAL.replace("\"plan_mode\": true", "\"plan_mode\": false");
    let (skill, cwd, rounds) = prepare(tmp.path(), &evals, "claude-code", &[]);
    seed_operator_plan(tmp.path());
    let mut capture = plan_write_events("Add a cache.\n");
    let closing = capture.pop().unwrap();
    let path = "@HOME@/.claude/plans/pricing-cache.md";
    let mut revision = tool_use(
        "Edit",
        json!({"file_path":path,"old_string":"cache","new_string":"bounded cache"}),
    );
    revision[0]["message"]["content"][0]["id"] = json!("revision");
    revision[1]["message"]["content"][0]["tool_use_id"] = json!("revision");
    capture.extend(revision);
    let mut rejected = tool_use(
        "Write",
        json!({"file_path":"@HOME@/.claude/plans/rejected.md","content":"rejected"}),
    );
    rejected[0]["message"]["content"][0]["id"] = json!("rejected");
    rejected[1]["message"]["content"][0]["tool_use_id"] = json!("rejected");
    rejected[1]["message"]["content"][0]["is_error"] = json!(true);
    capture.extend(rejected);
    capture.push(closing);
    round(&rounds, "initial", "bypassPermissions", None, &capture);
    let draft = "Add a bounded cache.\n";
    fs::write(rounds.join("initial.planfile"), draft).unwrap();
    dispatch(&skill, &cwd, "claude-code", tmp.path()).success();

    let (task, conversation) = conversation_of(&cwd);
    assert_eq!(conversation["status"], "completed");
    assert_eq!(conversation["delivered_followups"], 0);
    assert!(conversation.get("plan").is_none());
    assert_only_the_task_plan_file_is_removed(tmp.path(), &task, draft);
    let outputs = Path::new(task["outputs_dir"].as_str().unwrap());
    assert!(!outputs.join("turn-2").exists());
    for command in ["ingest", "grade"] {
        skill_eval()
            .current_dir(&cwd)
            .env("HOME", tmp.path())
            .args([command, "--skill-dir"])
            .arg(&skill)
            .args([
                "--skill",
                "mr-review",
                "--iteration",
                "1",
                "--harness",
                "claude-code",
            ])
            .assert()
            .success()
            .stderr(contains("wrote outside task environment").not());
    }
    let run_path = Path::new(task["run_record_path"].as_str().unwrap());
    let record = read_json(run_path);
    let drafts = |record: &Value| {
        record["observations"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| matches!(event["kind"].as_str(), Some("plan_draft" | "plan_revision")))
            .cloned()
            .collect::<Vec<_>>()
    };
    let effects = drafts(&record);
    assert_eq!(effects.len(), 2);
    assert_eq!(effects[0]["kind"], "plan_draft");
    assert_eq!(effects[0]["line"], 3);
    assert_eq!(effects[1]["kind"], "plan_revision");
    assert_eq!(effects[1]["line"], 5);
    assert_eq!(effects[0]["plan_id"], effects[1]["plan_id"]);
    assert!(effects[0].get("artifact_path").is_none());
    assert_eq!(
        effects[1]["artifact_path"],
        wire_path(&outputs.join("plan.md"))
    );
    let cell = run_path.parent().unwrap();
    assert_eq!(read_str(&cell.join("plan.md")), draft);
    let judge = drafts(&read_json(&cell.join("judge-run.json")));
    assert_eq!(judge[1]["artifact_path"], "plan.md");
    assert!(
        judge
            .iter()
            .all(|event| !event.to_string().contains(".claude/plans"))
    );
    assert!(read_str(&cell.join("judge-evidence.md")).contains("Verified draft in round 1"));
    let manifest_path = iteration_dir(&cwd).join("dispatch.json");
    let mut manifest = read_json(&manifest_path);
    manifest["tasks"][0]["eval_root"] = json!(tmp.path().join("unrelated"));
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    skill_eval()
        .current_dir(&cwd)
        .env("HOME", tmp.path())
        .args(["grade", "--skill-dir"])
        .arg(&skill)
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
    assert!(!cell.join("plan.md").exists());
    assert!(
        drafts(&read_json(&cell.join("judge-run.json")))[1]
            .get("artifact_path")
            .is_none()
    );
}

#[test]
fn interrupted_and_retried_drafts_are_attempt_bound() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = ONE_PLAN_EVAL.replace("\"plan_mode\": true", "\"plan_mode\": false");
    let (skill, cwd, rounds) = prepare(tmp.path(), &evals, "claude-code", &[]);
    let dispatch_path = iteration_dir(&cwd).join("dispatch.json");
    let mut manifest = read_json(&dispatch_path);
    let template = &mut manifest["harness_descriptor"]["dispatch"]["exec_template"];
    *template = json!(format!(
        "{} && {}",
        template.as_str().unwrap(),
        fixture(&["--exit", "9"])
    ));
    fs::write(&dispatch_path, manifest.to_string()).unwrap();
    let task = &manifest["tasks"][0];
    let run = Path::new(task["run_record_path"].as_str().unwrap());
    let cell = run.parent().unwrap();
    let partial = cell.join("partial-observations.json");
    let outputs = Path::new(task["outputs_dir"].as_str().unwrap());
    let output_plan = outputs.join("plan.md");
    let plan = "An unfinished plan.\n";
    let mut capture = plan_write_events(plan);
    capture.pop();
    round(&rounds, "initial", "bypassPermissions", None, &capture);
    fs::write(rounds.join("initial.planfile"), plan).unwrap();
    dispatch(&skill, &cwd, "claude-code", tmp.path())
        .failure()
        .stderr(contains("exited with"));
    assert_eq!(read_str(&output_plan), plan);
    let ingest = || {
        skill_eval()
            .current_dir(&cwd)
            .env("HOME", tmp.path())
            .args(["record-runs", "--skill-dir"])
            .arg(&skill)
            .args([
                "--skill",
                "mr-review",
                "--iteration",
                "1",
                "--harness",
                "claude-code",
                "--overwrite",
            ])
            .assert()
            .success();
        read_json(&partial)
    };
    let plan_effect = |record: &Value| {
        record["observations"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["kind"] == "plan_draft")
            .cloned()
    };
    let first = ingest();
    assert_eq!(first["reason"], "missing_completion");
    assert_eq!(
        plan_effect(&first).unwrap()["artifact_path"],
        wire_path(&output_plan)
    );
    assert!(!run.exists());
    assert!(!cell.join("judge-run.json").exists());

    fs::write(&output_plan, "tampered").unwrap();
    let tampered = ingest();
    assert!(
        plan_effect(&tampered)
            .unwrap()
            .get("artifact_path")
            .is_none()
    );
    fs::write(&output_plan, plan).unwrap();

    let last_attempt = first["attempt_id"].clone();
    let mut error = tool_use(
        "Edit",
        json!({"file_path": "@HOME@/.claude/plans/pricing-cache.md",
        "old_string": "unfinished", "new_string": "ambiguous"}),
    );
    error[0]["message"]["content"][0]["id"] = json!("unknown");
    capture[0]["uuid"] = json!("fresh-retry");
    capture.push(error.remove(0));
    round(&rounds, "initial", "bypassPermissions", None, &capture);
    fs::write(rounds.join("initial.planfile"), "An ambiguous plan.\n").unwrap();
    dispatch(&skill, &cwd, "claude-code", tmp.path())
        .failure()
        .stderr(contains("exited with"));
    let second = ingest();
    assert_ne!(second["attempt_id"], last_attempt);
    assert!(plan_effect(&second).unwrap().get("artifact_path").is_none());
    assert!(
        !output_plan.exists(),
        "uncertain latest bytes and old draft are both withheld"
    );
    assert_eq!(
        second["observations"]["rounds"][0]["coverage"]["plan_revision"]["status"],
        "gap"
    );
    assert!(!run.exists());
}

#[test]
fn damaged_or_mismatched_capture_keeps_history_without_certifying_current_plan() {
    for resume_mismatch in [false, true] {
        let tmp = tempfile::TempDir::new().unwrap();
        let evals = ONE_PLAN_EVAL.replace("\"plan_mode\": true", if resume_mismatch {
            "\"plan_mode\": false, \"turns\": [{\"prompt\": \"follow up\", \"deliver_when\": \"always\"}]"
        } else { "\"plan_mode\": false" });
        let (skill, cwd, rounds) = prepare(tmp.path(), &evals, "claude-code", &[]);
        let original = "A first draft.";
        round(
            &rounds,
            "initial",
            "bypassPermissions",
            None,
            &plan_write_events(original),
        );
        fs::write(rounds.join("initial.planfile"), original).unwrap();
        if resume_mismatch {
            let mut mismatch = plan_write_events("Foreign session.");
            mismatch[0]["session_id"] = json!("foreign");
            round(
                &rounds,
                "resume-2",
                "bypassPermissions",
                Some("follow up"),
                &mismatch,
            );
            dispatch(&skill, &cwd, "claude-code", tmp.path())
                .failure()
                .stderr(contains("resumed session"));
        } else {
            let path = rounds.join("initial.jsonl");
            let mut body = read_str(&path);
            body = body.replace("{\"type\":\"result\"", "{damaged\n{\"type\":\"result\"");
            fs::write(&path, body).unwrap();
            let _ = dispatch(&skill, &cwd, "claude-code", tmp.path());
        }
        let manifest = read_json(&iteration_dir(&cwd).join("dispatch.json"));
        let task = &manifest["tasks"][0];
        let outputs = Path::new(task["outputs_dir"].as_str().unwrap());
        let run = Path::new(task["run_record_path"].as_str().unwrap());
        let cell = run.parent().unwrap();
        skill_eval()
            .current_dir(&cwd)
            .env("HOME", tmp.path())
            .args(["record-runs", "--skill-dir"])
            .arg(&skill)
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
        let record = if run.exists() {
            read_json(run)
        } else {
            read_json(&cell.join("partial-observations.json"))
        };
        let events = record["observations"]["events"].as_array().unwrap();
        let drafts: Vec<_> = events
            .iter()
            .filter(|event| event["kind"] == "plan_draft")
            .collect();
        assert_eq!(drafts.len(), 1, "{record}");
        assert_eq!(drafts[0]["round"], 1);
        assert!(drafts[0].get("artifact_path").is_none());
        assert!(!outputs.join("plan.md").exists());
        assert_eq!(
            read_str(&tmp.path().join(".claude/plans/pricing-cache.md")),
            original
        );
    }
}

#[test]
fn an_act_resume_can_revise_a_preexisting_plan_without_owning_the_host_file() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = ONE_PLAN_EVAL.replace(
        "\"plan_mode\": true",
        "\"plan_mode\": false, \"turns\": [{\"prompt\": \"Update the draft.\", \"deliver_when\": \"always\"}]",
    );
    let (skill, cwd, rounds) = prepare(tmp.path(), &evals, "claude-code", &[]);
    seed_operator_plan(tmp.path());
    let host = tmp.path().join(".claude/plans/pricing-cache.md");
    fs::write(&host, "operator's original").unwrap();
    round(
        &rounds,
        "initial",
        "bypassPermissions",
        None,
        &plan_write_events("Build a cache."),
    );
    fs::write(rounds.join("initial.planfile"), "Build a cache.").unwrap();
    let mut edit = vec![init()];
    edit.extend(tool_use(
        "Edit",
        json!({"file_path": "@HOME@/.claude/plans/pricing-cache.md",
        "old_string":"cache", "new_string":"bounded cache"}),
    ));
    edit.push(result("Updated."));
    round(
        &rounds,
        "resume-2",
        "bypassPermissions",
        Some("Update the draft."),
        &edit,
    );
    // The host file can have different bytes. Draft replay uses the task's transcript.
    fs::write(rounds.join("resume-2.planfile"), "operator's newer version").unwrap();

    dispatch(&skill, &cwd, "claude-code", tmp.path()).success();
    let (task, conversation) = conversation_of(&cwd);
    assert_eq!(conversation["delivered_followups"], 1);
    assert!(conversation.get("plan").is_none());
    assert_eq!(read_str(&host), "operator's newer version");
    let outputs = Path::new(task["outputs_dir"].as_str().unwrap());
    assert_eq!(read_str(&outputs.join("plan.md")), "Build a bounded cache.");
    skill_eval()
        .current_dir(&cwd)
        .env("HOME", tmp.path())
        .args(["record-runs", "--skill-dir"])
        .arg(&skill)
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
    let run = read_json(Path::new(task["run_record_path"].as_str().unwrap()));
    assert!(
        run["observations"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| {
                event["kind"] == "plan_revision"
                    && event["round"] == 2
                    && event["artifact_path"] == wire_path(&outputs.join("plan.md"))
            })
    );
}
