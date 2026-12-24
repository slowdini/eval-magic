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
