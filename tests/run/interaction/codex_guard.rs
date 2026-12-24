use super::*;

fn codex_run(skill: &Path, cwd: &Path) -> assert_cmd::Command {
    let mut command = skill_eval();
    command
        .current_dir(cwd)
        .args(["run", "--skill-dir"])
        .arg(skill)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "codex",
        ]);
    command
}

#[test]
fn mixed_codex_iterations_stage_project_hooks_only_for_cli_tasks() {
    let tmp = TempDir::new().unwrap();
    let config = json!({
        "skill_name":"mr-review",
        "evals":[
            {"id":"ordinary","prompt":"Read the file.","expected_output":"A review."},
            {"id":"interactive","prompt":"Ask first.","expected_output":"A question.",
             "runs":2,"interaction":{"answers":[{"reply":"Yes."}]}}
        ]
    });
    let (skill, cwd) = setup(tmp.path(), &config.to_string());
    let run = codex_run(&skill, &cwd).assert().success();
    let iteration = iteration_dir(&cwd);
    let plan = read_json(&iteration.join("dispatch.json"));
    assert_eq!(plan["guard"], true);
    let tasks = plan["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 6);
    for task in tasks {
        let root = Path::new(task["eval_root"].as_str().unwrap());
        let marker = read_json(&root.join(".agents/skills/.write-guard.json"));
        assert_eq!(marker["active"], true);
        assert_eq!(marker["allowedRoots"], json!([root]));
        let log = root.join(".eval-magic-outputs/guard-denials.jsonl");
        assert_eq!(marker["denialLogPath"], json!(log));
        assert_eq!(read_str(&log), "");
        let hooks = root.join(".codex/hooks.json");
        if task["eval_id"] == "interactive" {
            assert!(
                !hooks.exists(),
                "unexpected project hook at {}",
                hooks.display()
            );
        } else {
            assert_eq!(task["eval_id"], "ordinary");
            assert_eq!(read_str(&hooks).matches("guard-codex").count(), 1);
        }
    }
    run.stdout(contains("interactive Codex"))
        .stdout(contains(".codex/hooks.json"));
    skill_eval()
        .current_dir(&iteration)
        .arg("teardown-guard")
        .assert()
        .success();
    for task in tasks {
        let root = Path::new(task["eval_root"].as_str().unwrap());
        assert!(!root.join(".agents/skills/.write-guard.json").exists());
        assert!(!root.join(".codex/hooks.json").exists());
    }
}

#[test]
fn interactive_codex_reports_session_hooks_and_honors_guard_opt_out() {
    for guarded in [true, false] {
        let tmp = TempDir::new().unwrap();
        let (skill, cwd) = setup(tmp.path(), &suite(json!({"interaction":{}})));
        let mut command = codex_run(&skill, &cwd);
        if !guarded {
            command.arg("--no-guard");
        }
        let run = command
            .assert()
            .success()
            .stdout(contains(".codex/hooks.json").not());
        if guarded {
            run.stdout(contains("interactive Codex"));
        }
        let plan = read_json(&iteration_dir(&cwd).join("dispatch.json"));
        assert_eq!(plan["guard"], guarded);
        for task in plan["tasks"].as_array().unwrap() {
            let root = Path::new(task["eval_root"].as_str().unwrap());
            assert!(!root.join(".codex/hooks.json").exists());
            assert_eq!(
                root.join(".agents/skills/.write-guard.json").is_file(),
                guarded
            );
        }
    }
}

#[test]
fn interactive_codex_rejects_git_writes_before_staging() {
    let tmp = TempDir::new().unwrap();
    let (skill, cwd) = setup(tmp.path(), &suite(json!({"interaction":{}})));
    codex_run(&skill, &cwd)
        .arg("--codex-git-writes")
        .assert()
        .failure()
        .stderr(contains("--codex-git-writes").and(contains("interactive Codex")));
    assert!(!iteration_dir(&cwd).join("dispatch.json").exists());
}

#[test]
fn interactive_dispatch_rechecks_the_frozen_guard_before_starting_codex() {
    let tmp = TempDir::new().unwrap();
    let (skill, cwd) = setup(tmp.path(), &suite(json!({"interaction":{}})));
    codex_run(&skill, &cwd).assert().success();
    let plan = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let task = &plan["tasks"][0];
    let root = Path::new(task["eval_root"].as_str().unwrap());
    let path = root.join(".agents/skills/.write-guard.json");
    let mut marker = read_json(&path);
    marker["expiresAt"] = "2000-01-01T00:00:00Z".into();
    fs::write(path, marker.to_string()).unwrap();
    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--skill-dir"])
        .arg(&skill)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
            "--task-index",
            "0",
        ])
        .assert()
        .failure();
    let turn = resolve_task_path(&cwd, &task["outputs_dir"]).join("turn-1");
    let failure = read_str(&turn.join("codex-stderr.log"));
    assert!(failure.contains("expired"), "{failure}");
    assert_eq!(read_str(&turn.join("codex-events.jsonl")), "");
}
