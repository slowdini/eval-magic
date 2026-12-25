use super::*;

#[test]
fn interactive_codex_freezes_a_distinct_profile_for_both_arms() {
    let tmp = TempDir::new().unwrap();
    let (skill, cwd) = setup(
        tmp.path(),
        &suite(json!({"interaction":{"answers":[{"reply":"Yes"}]}})),
    );
    run_command(&skill, &cwd, "codex").assert().success();
    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let profiles = &dispatch["capture_capabilities"];
    assert_eq!(dispatch["tasks"].as_array().unwrap().len(), 2);
    for task in dispatch["tasks"].as_array().unwrap() {
        assert_eq!(task["interaction"]["answers"][0]["reply"], "Yes");
    }
    for phase in ["initial", "resume"] {
        let launch = &profiles["interactive"][phase];
        assert_eq!(launch["profile"], "codex-app-server");
        assert_eq!(launch["subject_switch"], "user_only");
        for signal in ["question", "reply", "project_change", "turn_end"] {
            assert_eq!(launch["signals"][signal]["support"], "direct", "{launch}");
        }
        assert_eq!(
            launch["signals"]["acknowledgment"]["support"],
            "unavailable"
        );
        assert_ne!(profiles[phase]["signals"]["question"]["support"], "direct");
    }
}

#[test]
fn codex_default_rejects_a_plan_review_without_a_plan_turn() {
    for policy in ["approve", "refuse"] {
        let tmp = TempDir::new().unwrap();
        let (skill, cwd) = setup(
            tmp.path(),
            &suite(json!({"interaction":{"plan":{"type":policy}}})),
        );
        run_command(&skill, &cwd, "codex")
            .assert()
            .failure()
            .stderr(contains("interaction.plan"));
        assert!(!iteration_dir(&cwd).join("dispatch.json").exists());
    }
}

#[test]
fn codex_plan_turn_keeps_review_out_of_the_subject_prompt() {
    let tmp = TempDir::new().unwrap();
    let (skill, cwd) = setup(
        tmp.path(),
        &suite(json!({
            "plan_mode": true,
            "interaction": {"plan": {"type": "approve"}},
            "assertions": [
                {"id":"proposal", "type":"planning_check", "any_of":[{"outcome":"plan_presented"}]},
                {"id":"approval", "type":"planning_check", "any_of":[{"outcome":"plan_approved"}]}
            ]
        })),
    );
    run_command(&skill, &cwd, "codex").assert().success();
    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let profiles = &dispatch["capture_capabilities"];
    for phase in ["initial", "resume"] {
        assert_eq!(profiles[phase]["runner_modes"], json!(["act"]));
        let app = &profiles["interactive"][phase];
        assert_eq!(app["runner_modes"], json!(["act", "plan"]));
        for kind in ["plan_presented", "plan_approved"] {
            let signal = &app["signals"][kind];
            assert_eq!(signal["source"], "codex-app-server");
            assert_eq!(signal["transcript"], true);
        }
    }
    for task in dispatch["tasks"].as_array().unwrap() {
        assert_eq!(task["plan_mode"], true);
        let prompt = read_str(Path::new(task["dispatch_prompt_path"].as_str().unwrap()));
        assert!(prompt.contains("<proposed_plan>"), "{prompt}");
        assert!(prompt.contains("do not edit files"), "{prompt}");
        assert!(!prompt.to_lowercase().contains("implement"), "{prompt}");
        assert!(!prompt.contains("approved"), "{prompt}");
    }
}

#[test]
fn codex_plan_support_is_specific_to_the_interactive_eval() {
    let tmp = TempDir::new().unwrap();
    let config = json!({
        "skill_name":"mr-review",
        "evals":[
            {"id":"app", "prompt":"Plan.", "expected_output":"A plan.", "plan_mode":true, "interaction":{}},
            {"id":"plain", "prompt":"Plan.", "expected_output":"A plan.", "plan_mode":true}
        ]
    });
    let (skill, cwd) = setup(tmp.path(), &config.to_string());
    run_command(&skill, &cwd, "codex")
        .assert()
        .failure()
        .stderr(contains("plan-mode evals (plain)").and(contains("[plan_mode]")));
    assert!(!iteration_dir(&cwd).join("dispatch.json").exists());
    run_command(&skill, &cwd, "codex")
        .args(["--only", "app"])
        .assert()
        .success();
}

#[test]
fn codex_preflight_requires_a_plan_turn_and_excludes_agent_switches() {
    for (plan_mode, outcome, reason) in [
        (false, "plan_presented", "is unavailable"),
        (false, "plan_approved", "is unavailable"),
        (true, "agent_entered", "the user controls switching"),
    ] {
        let tmp = TempDir::new().unwrap();
        let (skill, cwd) = setup(
            tmp.path(),
            &suite(json!({
                "plan_mode": plan_mode,
                "interaction": {},
                "assertions": [{
                    "id":"review", "type":"planning_check", "any_of":[{"outcome":outcome}]
                }]
            })),
        );
        run_command(&skill, &cwd, "codex")
            .assert()
            .failure()
            .stderr(contains(outcome).and(contains(reason)));
        assert!(!iteration_dir(&cwd).join("dispatch.json").exists());
    }
}

#[test]
fn a_scripted_plan_turn_keeps_the_initial_codex_prompt_in_default() {
    let tmp = TempDir::new().unwrap();
    let turns = json!([
        {"prompt":"Yes, please plan.", "deliver_when":"agent_asks",
         "agent_response_matches":"(?i)plan", "mode":"plan"},
        {"prompt":"Run tests.", "deliver_when":"always"}
    ]);
    let (skill, cwd) = setup(
        tmp.path(),
        &suite(json!({
            "turns": turns,
            "interaction": {"plan":{"type":"refuse"}},
            "assertions": [
                {"id":"proposal","type":"planning_check","any_of":[{"outcome":"plan_presented"}]},
                {"id":"approval","type":"planning_check","expect":"absent","any_of":[{"outcome":"plan_approved"}]}
            ]
        })),
    );
    run_command(&skill, &cwd, "codex")
        .assert()
        .success()
        .stderr(contains("planning_check").not())
        .stdout(contains("1 eval(s) can enter Plan on a scripted follow-up"));
    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    for task in dispatch["tasks"].as_array().unwrap() {
        assert_eq!(task["turns"], turns);
        assert!(task.get("plan_mode").is_none());
        assert_eq!(task["interaction"]["plan"]["type"], "refuse");
        let prompt = read_str(Path::new(task["dispatch_prompt_path"].as_str().unwrap()));
        assert!(prompt.contains("Work normally"), "{prompt}");
        assert!(!prompt.contains("<proposed_plan>"), "{prompt}");
        assert!(!prompt.contains("Yes, please plan."), "{prompt}");
    }
}

#[test]
fn a_scripted_plan_turn_requires_codex_only_when_selected() {
    let tmp = TempDir::new().unwrap();
    let config = json!({
        "skill_name":"mr-review",
        "evals":[
            {"id":"plain","prompt":"Read.","expected_output":"Text."},
            {"id":"later","prompt":"Read.","expected_output":"Plan.","interaction":{},
             "turns":[{"prompt":"Please plan.", "deliver_when":"always", "mode":"plan"}]}
        ]
    });
    let (skill, cwd) = setup(tmp.path(), &config.to_string());
    for harness in ["claude-code", "opencode"] {
        run_command(&skill, &cwd, harness)
            .arg("--dry-run")
            .assert()
            .failure()
            .stderr(
                contains("later")
                    .and(contains("mode"))
                    .and(contains("Codex")),
            );
    }
    assert!(!iteration_dir(&cwd).join("dispatch.json").exists());
    run_command(&skill, &cwd, "claude-code")
        .args(["--only", "plain", "--dry-run"])
        .assert()
        .success();
}

#[test]
fn dispatch_rechecks_the_frozen_scripted_plan_turn_before_launch() {
    let tmp = TempDir::new().unwrap();
    let (skill, cwd) = setup(tmp.path(), &suite(json!({"interaction":{}})));
    run_command(&skill, &cwd, "codex").assert().success();
    let path = iteration_dir(&cwd).join("dispatch.json");
    let original = read_json(&path);
    let plan = json!({"prompt":"Plan.", "deliver_when":"always", "mode":"plan"});
    for extra in [
        json!({"interaction":null}),
        json!({"plan_mode":true}),
        json!({"plan_source":"plan.md"}),
        json!({"turns":[plan, plan]}),
        json!({"responder":{"type":"llm"}}),
    ] {
        let mut frozen = original.clone();
        let task = &mut frozen["tasks"][0];
        task["turns"] = json!([plan]);
        task.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        fs::write(&path, frozen.to_string()).unwrap();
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
            .failure()
            .stderr(contains("greeting").and(contains("scripted Plan")));
        assert!(
            !resolve_task_path(&cwd, &frozen["tasks"][0]["outputs_dir"])
                .join("turn-1")
                .exists()
        );
    }
}
