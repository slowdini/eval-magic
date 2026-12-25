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
