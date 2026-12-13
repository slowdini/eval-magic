//! The post-dispatch stages for a suite given by `--evals-dir`: grading measures with the live
//! suite's assertions against the copy the run froze, and live-source detection watches the
//! treatment skills, not the skills directory.

use super::*;

/// Record a finished run for every task, as `record-runs` would, reading `reads` on the way.
fn record_runs(plugin: &Plugin, reads: &[PathBuf]) {
    let dispatch = read_json(&suite_iteration(&plugin.cwd).join("dispatch.json"));
    for task in dispatch["tasks"].as_array().unwrap() {
        let tool_invocations = reads
            .iter()
            .enumerate()
            .map(|(ordinal, path)| {
                json!({ "name": "Read", "args": { "file_path": wire_path(path) }, "ordinal": ordinal })
            })
            .collect::<Vec<_>>();
        let mut record = json!({
            "eval_id": task["eval_id"],
            "condition": task["condition"],
            "skill_path": task["skill_path"],
            "prompt": task["user_prompt"],
            "files": task["files"],
            "final_message": "done",
            "tool_invocations": tool_invocations,
            "total_tokens": null,
            "duration_ms": null
        });
        if !task["skills"].is_null() {
            record["skills"] = task["skills"].clone();
        }
        fs::write(
            Path::new(task["run_record_path"].as_str().unwrap()),
            serde_json::to_vec_pretty(&record).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn grade_reads_the_frozen_suite_until_the_live_one_changes_its_assertions() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "beta"]));
    run_suite(&plugin, &[]);
    record_runs(&plugin, &[]);
    let frozen = resolved(&suite_iteration(&plugin.cwd)).join(".suite/evals.json");

    suite_command(&plugin, "grade", &["--iteration", "1"])
        .assert()
        .success()
        .stdout(contains(format!(
            "Assertions: {} (unchanged since the run)",
            frozen.display()
        )));

    // Assertions authored after the run come from the live suite.
    let mut config = read_json(&plugin.suite.join("evals.json"));
    config["evals"][0]["assertions"] = json!([
        { "id": "quality", "type": "llm_judge", "rubric": "Was the plugin used well?" }
    ]);
    write_suite(&plugin.suite, &config);

    suite_command(&plugin, "grade", &["--iteration", "1"])
        .assert()
        .success()
        .stdout(contains(format!(
            "Assertions: {}",
            resolved(&plugin.suite).join("evals.json").display()
        )))
        .stdout(contains("refreshed"));
    let tasks = read_json(&suite_iteration(&plugin.cwd).join("judge-tasks.json"));
    assert!(
        tasks["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["assertion_id"] == "quality"),
        "{tasks}"
    );
}

/// A scalar suite's one skill is the live source to watch; a sibling the agent may read is not.
#[test]
fn live_source_detection_watches_a_scalar_suites_skill() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!("beta"));
    run_suite(&plugin, &[]);
    let skills = resolved(&plugin.skills);
    record_runs(
        &plugin,
        &[skills.join("beta/SKILL.md"), skills.join("alpha/SKILL.md")],
    );

    suite_command(&plugin, "detect-stray-writes", &["--iteration", "1"])
        .assert()
        .success();

    let report = read_json(&suite_iteration(&plugin.cwd).join("stray-writes.json"));
    // One read of the live treatment per task; the sibling's live source is not the treatment.
    assert_eq!(report["totals"]["live_source_reads"], 2, "{report}");
    for run in report["runs"].as_array().unwrap() {
        for read in run["live_source_reads"].as_array().unwrap() {
            assert!(
                read["path"].as_str().unwrap().contains("beta/SKILL.md"),
                "{read}"
            );
        }
    }
}

/// The whole loop after dispatch, through the stages that validate their artifacts against the
/// run-record and benchmark schemas: the suite's provenance has to be a valid part of both.
#[test]
fn ingest_and_finalize_carry_the_suite_into_every_record() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "beta"]));
    run_suite(&plugin, &[]);
    let iteration = suite_iteration(&plugin.cwd);
    let dispatch = read_json(&iteration.join("dispatch.json"));
    for task in dispatch["tasks"].as_array().unwrap() {
        write_default_task_result(&plugin.cwd, task, "done");
    }

    suite_command(&plugin, "ingest", &["--iteration", "1"])
        .assert()
        .success()
        .stdout(contains("--evals-dir"));
    for task in dispatch["tasks"].as_array().unwrap() {
        let run = read_json(&resolve_task_path(&plugin.cwd, &task["run_record_path"]));
        assert_eq!(run["skill_source"]["suite"]["name"], "plugin", "{run}");
    }

    suite_command(&plugin, "finalize", &["--iteration", "1"])
        .assert()
        .success();
    let benchmark = read_json(&iteration.join("benchmark.json"));
    assert_eq!(benchmark["skill_source"]["suite"]["name"], "plugin");
}
