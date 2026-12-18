use super::*;

/// The suite can discover the need for a result check after an assertion-free ingest.
#[test]
fn live_result_checks_grade_captured_work_after_the_worktree_is_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let evals = json!({
        "skill_name": "mr-review",
        "evals": [{
            "id": "delivery",
            "prompt": "solve it",
            "expected_output": "solution",
            "skill_should_trigger": false
        }]
    });
    let (skill_dir, cwd) = setup(tmp.path(), &evals.to_string());
    let suite = skill_dir.join("mr-review/evals");
    let config = suite.join("evals.json");
    fs::write(tmp.path().join("codebase/.gitignore"), "deps/\n").unwrap();
    write_project_descriptor(&cwd);
    let invoke = |stage: &str| {
        let mut cmd = skill_eval();
        cmd.current_dir(&cwd)
            .args([stage, "--skill-dir"])
            .arg(&skill_dir)
            .args(["--skill", "mr-review", "--harness", "cool-custom-harness"]);
        if stage == "run" {
            cmd.args(["--mode", "new-skill"]);
        } else {
            cmd.args(["--iteration", "1"]);
        }
        cmd
    };
    invoke("run").assert().success();
    let tasks = dispatch_tasks(&cwd);
    for task in &tasks {
        let env = resolve_task_path(&cwd, &task["eval_root"]);
        fs::create_dir(env.join("deps")).unwrap();
        fs::write(env.join("deps/installed"), "yes").unwrap();
        git_stdout(&env, &["worktree", "add", "--detach", "linked"]);
        let linked = env.join("linked");
        fs::write(linked.join("answer"), "commit").unwrap();
        git_stdout(&linked, &["add", "answer"]);
        git_stdout(&linked, &["commit", "-m", "answer"]);
        fs::write(linked.join("answer"), "working").unwrap();
        write_cool_task_result(&cwd, task);
    }
    invoke("ingest").assert().success();
    for task in &tasks {
        let env = resolve_task_path(&cwd, &task["eval_root"]);
        git_stdout(&env, &["worktree", "remove", "--force", "linked"]);
    }
    fs::write(suite.join("expected"), "working").unwrap();
    let mut live = read_json(&config);
    let working = fixture(&[
        "--files-equal",
        "answer",
        "expected",
        "--require-file",
        "$EVAL_MAGIC_TASK_ROOT/deps/installed",
        "--require-file",
        "$EVAL_MAGIC_DIFF_SCOPE",
        "--require-file",
        "$EVAL_MAGIC_OUTPUTS_DIR/turn-1/cool-events.jsonl",
        "--emit-cwd",
    ]);
    live["evals"][0]["assertions"] = json!([
        {
            "id": "working",
            "type": "command_check",
            "result": "working",
            "setup_files": ["expected"],
            "matrix": {"TZ": ["UTC", "Asia/Tokyo"]},
            "command": working
        },
        {
            "id": "committed",
            "type": "command_check",
            "result": "committed",
            "command": fixture(&["--require-file-text", "answer", "commit"])
        },
        {
            "id": "root",
            "type": "command_check",
            "expect_exit_code": 1,
            "command": fixture(&["--require-file", "answer"])
        }
    ]);
    fs::write(&config, live.to_string()).unwrap();
    invoke("grade")
        .assert()
        .success()
        .stdout(contains("6 executed, 0 reused, 0 failed"));
    invoke("grade")
        .assert()
        .success()
        .stdout(contains("0 executed, 6 reused"));
    invoke("grade")
        .arg("--overwrite")
        .assert()
        .success()
        .stdout(contains("6 executed, 0 reused"));
    invoke("finalize").assert().success();
    let benchmark = read_json(&iteration_dir(&cwd).join("benchmark.json"));
    for condition in ["with_skill", "without_skill"] {
        let run = layout::cell_dir(&iteration_dir(&cwd), "delivery", condition);
        let working = read_json(&run.join("command-checks/working.json"));
        assert!(working["diff_scope_digest"].is_string());
        for cell in working["cells"].as_array().unwrap() {
            assert_eq!(cell["passed"], true, "{cell}");
            assert!(!Path::new(cell["stdout"].as_str().unwrap()).exists());
        }
        let grading = read_json(&run.join("grading.json"));
        for result in &grading["assertion_results"].as_array().unwrap()[..2] {
            assert!(
                result["evidence"]
                    .as_str()
                    .unwrap()
                    .contains("worktree linked"),
                "{result}"
            );
        }
        assert_eq!(grading["summary"]["passed"], 3, "{grading}");
        assert_eq!(
            benchmark["run_summary"][condition]["pass_rate"]["mean"],
            1.0
        );
    }
}
