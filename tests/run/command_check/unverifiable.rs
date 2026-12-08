use super::*;

/// A command that outruns its `timeout_seconds` is killed and recorded as unverifiable at ingest,
/// folded into `grading.json` as a failure with its own tally at finalize, and counted by
/// condition at aggregate, with a validity warning for each condition that lost a check.
#[test]
fn a_timed_out_command_check_is_unverifiable_through_ingest_finalize_and_aggregate() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = json!({
        "skill_name": "mr-review",
        "evals": [{
            "id": "bounded",
            "prompt": "do the task",
            "expected_output": "finishes in time",
            "skill_should_trigger": false,
            "assertions": [
                {
                    "id": "gate",
                    "type": "command_check",
                    "command": fixture(&["--exit", "0"])
                },
                {
                    "id": "slow",
                    "type": "command_check",
                    "command": fixture(&["--sleep-ms", "10000"]),
                    "timeout_seconds": 1
                }
            ]
        }]
    });
    let (skill_dir, cwd) = setup(tmp.path(), &serde_json::to_string(&evals).unwrap());
    write_project_descriptor(&cwd);
    let harness_args = [
        "--skill",
        "mr-review",
        "--harness",
        "cool-custom-harness",
        "--iteration",
        "1",
    ];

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
            "cool-custom-harness",
        ])
        .assert()
        .success();
    for task in dispatch_tasks(&cwd) {
        write_cool_task_result(&cwd, &task);
    }

    skill_eval()
        .current_dir(&cwd)
        .args(["ingest", "--skill-dir"])
        .arg(&skill_dir)
        .args(harness_args)
        .assert()
        .success()
        .stdout(contains(
            "Command checks: 4 executed, 0 reused, 0 failed, 2 unverifiable, 0 skipped \
             (missing run.json)",
        ));
    for condition in ["with_skill", "without_skill"] {
        let run_dir = iteration_dir(&cwd).join("eval-bounded").join(condition);
        let slow = read_json(&run_dir.join("command-checks/slow.json"));
        assert_eq!(slow["passed"], false, "{slow}");
        assert_eq!(slow["unverifiable"], "timed_out", "{slow}");
        assert_eq!(slow["evidence"], "command timed out after 1s", "{slow}");
        let gate = read_json(&run_dir.join("command-checks/gate.json"));
        assert_eq!(gate["passed"], true, "{gate}");
        assert!(gate.get("unverifiable").is_none(), "{gate}");
    }

    skill_eval()
        .current_dir(&cwd)
        .args(["finalize", "--skill-dir"])
        .arg(&skill_dir)
        .args(harness_args)
        .assert()
        .success()
        .stdout(contains("2 command_check unverifiable"));
    for condition in ["with_skill", "without_skill"] {
        let grading = read_json(
            &iteration_dir(&cwd)
                .join("eval-bounded")
                .join(condition)
                .join("grading.json"),
        );
        assert_eq!(
            grading["summary"],
            json!({
                "passed": 1, "failed": 1, "total": 2, "pass_rate": 0.5, "unverifiable": 1
            })
        );
    }

    skill_eval()
        .current_dir(&cwd)
        .args(["aggregate", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1"])
        .assert()
        .success();
    let benchmark = read_json(&iteration_dir(&cwd).join("benchmark.json"));
    let warnings = benchmark["validity_warnings"].to_string();
    for condition in ["with_skill", "without_skill"] {
        assert_eq!(
            benchmark["assertions"]["bounded"]["slow"][condition]["unverifiable"],
            json!(1),
            "{benchmark}"
        );
        assert!(
            warnings.contains(&format!(
                "condition '{condition}' had 1 unverifiable check result(s) (timed_out: 1)"
            )),
            "{warnings}"
        );
    }
}
