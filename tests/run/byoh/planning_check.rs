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
