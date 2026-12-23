//! Unit tests for the core domain types.

use super::*;
use crate::core::{MetaSummary, context::Harness};
use serde_json::{Value, json};

#[test]
fn assertion_transcript_check_roundtrips_and_tags() {
    let json_in = json!({"id": "a", "type": "transcript_check", "check": "ran tests"});
    let parsed: Assertion = serde_json::from_value(json_in).unwrap();
    match &parsed {
        Assertion::TranscriptCheck(c) => {
            assert_eq!(c.id, "a");
            assert_eq!(c.check, "ran tests");
            assert!(c.pattern.is_none());
            assert!(c.must_precede.is_none());
        }
        _ => panic!("expected transcript_check variant"),
    }
    let out = serde_json::to_value(&parsed).unwrap();
    assert_eq!(
        out.get("type"),
        Some(&Value::String("transcript_check".into()))
    );
    // Absent optionals are omitted, not emitted as null.
    assert!(out.get("pattern").is_none());
    assert!(out.get("must_precede").is_none());
}

#[test]
fn transcript_check_roundtrips_must_follow_and_write_pattern() {
    let parsed: Assertion = serde_json::from_value(json!({
        "id": "a", "type": "transcript_check", "check": "tool_invocation_matches",
        "pattern": "x", "must_follow": "last_write", "write_pattern": "src/"
    }))
    .unwrap();
    let Assertion::TranscriptCheck(check) = &parsed else {
        panic!("expected transcript_check variant");
    };
    assert_eq!(check.must_follow, Some(MustFollow::LastWrite));
    assert_eq!(check.write_pattern.as_deref(), Some("src/"));
    let out = serde_json::to_value(&parsed).unwrap();
    assert_eq!(out["must_follow"], json!("last_write"));
    assert_eq!(out["write_pattern"], json!("src/"));

    let plain: Assertion = serde_json::from_value(json!({
        "id": "a", "type": "transcript_check", "check": "tool_invocation_matches",
        "pattern": "x"
    }))
    .unwrap();
    let out = serde_json::to_value(&plain).unwrap();
    assert!(out.get("must_follow").is_none());
    assert!(out.get("write_pattern").is_none());
}

#[test]
fn assertion_llm_judge_tag() {
    let parsed: Assertion =
        serde_json::from_value(json!({"id": "j", "type": "llm_judge", "rubric": "is correct"}))
            .unwrap();
    assert!(matches!(parsed, Assertion::LlmJudge(_)));
    let out = serde_json::to_value(&parsed).unwrap();
    assert_eq!(out.get("type"), Some(&Value::String("llm_judge".into())));
}

#[test]
fn assertion_rubric_judge_round_trips_and_renders_levels_highest_first() {
    let raw = json!({
        "id": "quality", "type": "rubric_judge", "question": "Is it tested?",
        "levels": [
            {"points": 0, "criteria": "No tests."},
            {"points": 2, "criteria": "Thorough tests."},
            {"points": 1, "criteria": "Some tests."}
        ]
    });
    let parsed: Assertion = serde_json::from_value(raw.clone()).unwrap();
    let Assertion::RubricJudge(rubric) = &parsed else {
        panic!("expected rubric_judge");
    };
    assert_eq!(rubric.point_range(), (0, 2));
    assert!(rubric.has_level(1));
    assert!(!rubric.has_level(3));
    assert_eq!(
        rubric.rendered_rubric(),
        "Is it tested?\n\nScore levels (choose exactly one):\n- 2 points: Thorough tests.\n- 1 point: Some tests.\n- 0 points: No tests."
    );
    assert_eq!(serde_json::to_value(&parsed).unwrap(), raw);
}

/// One minimal assertion of each pass/fail type, as authored.
fn pass_fail_assertions() -> Vec<Value> {
    vec![
        json!({"id": "t", "type": "transcript_check", "check": "tool_invocation_matches"}),
        json!({"id": "j", "type": "llm_judge", "rubric": "is correct"}),
        json!({"id": "c", "type": "command_check", "command": "cargo test"}),
        json!({"id": "d", "type": "diff_scope", "max_files_touched": 3}),
    ]
}

#[test]
fn assertion_weight_round_trips_on_the_four_pass_fail_types() {
    for authored in pass_fail_assertions() {
        let unweighted: Assertion = serde_json::from_value(authored.clone()).unwrap();
        assert_eq!(unweighted.weight(), None);
        assert!(
            serde_json::to_value(&unweighted)
                .unwrap()
                .get("weight")
                .is_none()
        );

        let mut weighted = authored.clone();
        weighted["weight"] = json!(0.1);
        let parsed: Assertion = serde_json::from_value(weighted.clone()).unwrap();
        assert_eq!(parsed.weight(), Some(0.1), "{authored}");
        assert_eq!(serde_json::to_value(&parsed).unwrap(), weighted);
    }
}

#[test]
fn command_check_timeout_and_unverifiable_exit_code_round_trip_and_stay_absent_when_unset() {
    let plain: Assertion = serde_json::from_value(
        json!({"id": "c", "type": "command_check", "command": "cargo test"}),
    )
    .unwrap();
    let Assertion::CommandCheck(plain_check) = &plain else {
        panic!("expected a command_check");
    };
    assert_eq!(plain_check.timeout_seconds, None);
    assert_eq!(plain_check.unverifiable_exit_code, None);
    let value = serde_json::to_value(&plain).unwrap();
    assert!(value.get("timeout_seconds").is_none(), "{value}");
    assert!(value.get("unverifiable_exit_code").is_none(), "{value}");

    let authored = json!({
        "id": "c", "type": "command_check", "command": "cargo test",
        "timeout_seconds": 600, "unverifiable_exit_code": 125
    });
    let parsed: Assertion = serde_json::from_value(authored.clone()).unwrap();
    let Assertion::CommandCheck(check) = &parsed else {
        panic!("expected a command_check");
    };
    assert_eq!(check.timeout_seconds, Some(600));
    assert_eq!(check.unverifiable_exit_code, Some(125));
    assert_eq!(serde_json::to_value(&parsed).unwrap(), authored);
}

#[test]
fn a_rubric_judge_has_no_weight() {
    let parsed: Assertion = serde_json::from_value(json!({
        "id": "quality", "type": "rubric_judge", "question": "Is it tested?",
        "levels": [
            {"points": 0, "criteria": "No tests."},
            {"points": 1, "criteria": "Tests."}
        ]
    }))
    .unwrap();
    assert_eq!(parsed.weight(), None);
}

#[test]
fn counts_toward_pass_rate_follows_the_authored_weight() {
    let counts = |value: Value| {
        let parsed: Assertion = serde_json::from_value(value).unwrap();
        parsed.counts_toward_pass_rate()
    };
    let check = |weight: Option<Value>| {
        let mut value = json!({"id": "a", "type": "transcript_check", "check": "ran tests"});
        if let Some(weight) = weight {
            value["weight"] = weight;
        }
        value
    };
    assert!(
        counts(check(None)),
        "an unset weight defaults to 1 and counts"
    );
    assert!(counts(check(Some(json!(0.5)))));
    assert!(
        !counts(check(Some(json!(0)))),
        "weight 0 records without counting"
    );
    let rubric = json!({
        "id": "quality", "type": "rubric_judge", "question": "Is it tested?",
        "levels": [{"points": 0, "criteria": "No tests."}, {"points": 1, "criteria": "Tests."}]
    });
    assert!(
        !counts(rubric),
        "a rubric_judge is scored on its own endpoint"
    );
}

#[test]
fn eval_omits_absent_optionals() {
    let eval = Eval {
        id: "e1".into(),
        prompt: "p".into(),
        expected_output: "o".into(),
        files: None,
        files_root: None,
        assertions: None,
        skill_should_trigger: None,
        runs: None,
        turns: None,
        codebase: None,
        responder: None,
        guard: None,
        plan_mode: PlanMode::Off,
        plan_source: None,
        files_commit: None,
        baseline_check: None,
        setup: None,
        starting_state: None,
        interaction: None,
    };
    let out = serde_json::to_value(&eval).unwrap();
    assert!(out.get("baseline_check").is_none());
    assert!(out.get("setup").is_none());
    assert!(out.get("starting_state").is_none());
    assert!(out.get("interaction").is_none());
    assert!(out.get("files").is_none());
    assert!(out.get("files_root").is_none());
    assert!(out.get("files_commit").is_none());
    assert!(out.get("assertions").is_none());
    assert!(out.get("skill_should_trigger").is_none());
    assert!(out.get("runs").is_none());
    assert!(out.get("isolation").is_none());
    assert!(
        out.get("plan_mode").is_none(),
        "an eval outside plan mode serializes exactly as before the field existed"
    );
}

fn eval_from(value: Value) -> Eval {
    let mut base = json!({"id": "e1", "prompt": "p", "expected_output": "o"});
    base.as_object_mut()
        .unwrap()
        .extend(value.as_object().unwrap().clone());
    serde_json::from_value(base).unwrap()
}

fn config_with(baseline_check: Option<Value>, evals: Vec<Eval>) -> EvalsConfig {
    let mut config = json!({"skill_name": "s", "evals": evals});
    if let Some(check) = baseline_check {
        config["baseline_check"] = check;
    }
    serde_json::from_value(config).unwrap()
}

#[test]
fn baseline_check_for_prefers_the_eval_over_the_config_default() {
    let eval = eval_from(json!({"baseline_check": {"command": "own"}}));
    let config = config_with(Some(json!({"command": "default"})), vec![eval.clone()]);

    assert_eq!(config.baseline_check_for(&eval).unwrap().command, "own");
}

#[test]
fn baseline_check_for_falls_back_to_the_config_default() {
    let eval = eval_from(json!({}));
    let config = config_with(Some(json!({"command": "default"})), vec![eval.clone()]);

    assert_eq!(config.baseline_check_for(&eval).unwrap().command, "default");
    let bare = config_with(None, vec![eval.clone()]);
    assert!(bare.baseline_check_for(&eval).is_none());
}

#[test]
fn env_command_timeout_defaults_to_600_seconds_and_honors_timeout_seconds() {
    let default: EnvCommand = serde_json::from_value(json!({"command": "true"})).unwrap();
    assert_eq!(default.timeout(), std::time::Duration::from_secs(600));
    let custom: EnvCommand =
        serde_json::from_value(json!({"command": "true", "timeout_seconds": 7})).unwrap();
    assert_eq!(custom.timeout(), std::time::Duration::from_secs(7));
    assert_eq!(
        serde_json::to_value(&default).unwrap(),
        json!({"command": "true"}),
        "an absent timeout stays absent"
    );
}

fn files_commit_by(author: &str) -> FilesCommit {
    FilesCommit {
        message: "refactor(cart): extract discount calculation".into(),
        author: author.into(),
        date: "2026-03-02T16:40:00Z".into(),
    }
}

#[test]
fn files_commit_identity_splits_name_and_email() {
    assert_eq!(
        files_commit_by("Priya Raman <priya@example.com>").identity(),
        Some(("Priya Raman", "priya@example.com"))
    );
    assert_eq!(
        files_commit_by("  Priya   <p@x.io>").identity(),
        Some(("Priya", "p@x.io"))
    );
}

#[test]
fn files_commit_identity_rejects_what_is_not_name_and_email() {
    for author in [
        "Priya Raman",
        "<p@x.io>",
        "Priya <p>",
        "Priya <p@x.io> extra",
        "Priya <p @x.io>",
        "Priya\n <p@x.io>",
        "Priya <a<b@x.io>",
    ] {
        assert_eq!(files_commit_by(author).identity(), None, "{author:?}");
    }
}

/// A turn's provenance is one of two shapes: derived by a responder, or
/// authored by the runner (the fixed plan approval). Untagged, so the
/// responder shape serializes exactly as it did before the runner shape
/// existed.
#[test]
fn turn_origin_round_trips_both_shapes() {
    let responder: TurnOrigin =
        serde_json::from_value(json!({ "responder": "llm", "rationale": "the simplest option" }))
            .unwrap();
    assert_eq!(
        responder,
        TurnOrigin::Responder {
            responder: ResponderKind::Llm,
            rationale: Some("the simplest option".into()),
        }
    );
    assert_eq!(
        serde_json::to_value(&responder).unwrap(),
        json!({ "responder": "llm", "rationale": "the simplest option" })
    );

    let runner: TurnOrigin = serde_json::from_value(json!({ "runner": "plan_approval" })).unwrap();
    assert_eq!(
        runner,
        TurnOrigin::Runner {
            runner: RunnerTurn::PlanApproval
        }
    );
    assert_eq!(
        serde_json::to_value(&runner).unwrap(),
        json!({ "runner": "plan_approval" })
    );
}

/// The plan-mode fields are appended and optional, so a record written for
/// an eval outside plan mode serializes exactly as it did before.
#[test]
fn conversation_record_omits_plan_fields_outside_plan_mode() {
    let record = ConversationRecord {
        status: ConversationStatus::Completed,
        delivered_followups: 0,
        stop_reason: None,
        stopped_before_followup: None,
        timed_out_in_round: None,
        duration_ms: None,
        responder_ms: None,
        events: vec![ConversationEvent::UserMessage {
            ordinal: 0,
            round: 1,
            text: "p".into(),
            origin: None,
            mode: None,
        }],
        responder_outcome: None,
        plan: None,
    };
    let out = serde_json::to_value(&record).unwrap();
    assert!(out.get("plan").is_none());
    assert!(out["events"][0].get("mode").is_none());

    let plan = PlanRecord {
        presented_in_round: 1,
        approved_in_round: Some(2),
        signal: PlanSignal::PlanFile,
        artifact_path: Some("outputs/plan.md".into()),
    };
    assert_eq!(
        serde_json::to_value(&plan).unwrap(),
        json!({
            "presented_in_round": 1,
            "approved_in_round": 2,
            "signal": "plan_file",
            "artifact_path": "outputs/plan.md"
        })
    );
    // A plan-only run has no approval round, so the key is absent rather
    // than carrying a round that never happened.
    let plan_only = PlanRecord {
        presented_in_round: 1,
        approved_in_round: None,
        signal: PlanSignal::FinalMessage,
        artifact_path: Some("outputs/plan.md".into()),
    };
    assert_eq!(
        serde_json::to_value(&plan_only).unwrap(),
        json!({
            "presented_in_round": 1,
            "signal": "final_message",
            "artifact_path": "outputs/plan.md"
        })
    );
    assert_eq!(
        serde_json::to_value(ConversationStopReason::PlanNotPresented).unwrap(),
        json!("plan_not_presented")
    );
    assert_eq!(
        serde_json::to_value(SessionMode::Plan).unwrap(),
        json!("plan")
    );
}

#[test]
fn dispatch_role_labels_are_lowercase_names() {
    for (role, name) in [
        (DispatchRole::Agent, "agent"),
        (DispatchRole::Judge, "judge"),
        (DispatchRole::Responder, "responder"),
    ] {
        assert_eq!(role.label(), name);
        assert_eq!(serde_json::to_string(&role).unwrap(), format!("\"{name}\""));
    }
}

/// `plan_mode` is tri-state on the wire but its two older spellings are
/// unchanged: an eval that declares nothing serializes without the key, and
/// one that declares `true` serializes back as `true`. Only `"plan_only"`
/// is new, so no existing evals.json or dispatch.json shifts a byte.
#[test]
fn plan_mode_round_trips_every_spelling() {
    let cases = [
        (json!(true), PlanMode::PlanThenAct, Some(json!(true))),
        (
            json!("plan_then_act"),
            PlanMode::PlanThenAct,
            Some(json!(true)),
        ),
        (
            json!("plan_only"),
            PlanMode::PlanOnly,
            Some(json!("plan_only")),
        ),
        (json!(false), PlanMode::Off, None),
    ];
    for (declared, expected, serialized) in cases {
        let eval: Eval = serde_json::from_value(json!({
            "id": "e1",
            "prompt": "p",
            "expected_output": "o",
            "plan_mode": declared.clone()
        }))
        .unwrap_or_else(|error| panic!("{declared} should parse: {error}"));
        assert_eq!(eval.plan_mode, expected, "parsed {declared}");
        let out = serde_json::to_value(&eval).unwrap();
        assert_eq!(
            out.get("plan_mode"),
            serialized.as_ref(),
            "serialized {declared}"
        );
    }
}

/// An eval that declares no plan mode keeps serializing exactly as it did
/// before the field was tri-state.
#[test]
fn plan_mode_absent_stays_absent() {
    let eval: Eval = serde_json::from_value(json!({
        "id": "e1",
        "prompt": "p",
        "expected_output": "o"
    }))
    .unwrap();
    assert_eq!(eval.plan_mode, PlanMode::Off);
    assert!(
        serde_json::to_value(&eval)
            .unwrap()
            .get("plan_mode")
            .is_none()
    );
}

/// A misspelled shape is rejected at parse time, naming both spellings, so
/// the author fixes it before a campaign is built rather than after.
#[test]
fn plan_mode_rejects_an_unknown_spelling() {
    let error = serde_json::from_value::<Eval>(json!({
        "id": "e1",
        "prompt": "p",
        "expected_output": "o",
        "plan_mode": "planning"
    }))
    .expect_err("an unknown plan_mode spelling is an error")
    .to_string();
    assert!(error.contains("plan_then_act"), "{error}");
    assert!(error.contains("plan_only"), "{error}");
}

/// The two questions the rest of the code asks: does this session open in
/// plan mode, and does it go on to implement what it planned?
#[test]
fn plan_mode_answers_the_two_phase_questions() {
    assert!(!PlanMode::Off.starts_in_plan_mode());
    assert!(PlanMode::PlanThenAct.starts_in_plan_mode());
    assert!(PlanMode::PlanOnly.starts_in_plan_mode());

    assert!(!PlanMode::Off.implements_the_plan());
    assert!(PlanMode::PlanThenAct.implements_the_plan());
    assert!(!PlanMode::PlanOnly.implements_the_plan());
}

#[test]
fn run_record_skill_path_null_emitted() {
    let rec = RunRecord {
        eval_id: "e".into(),
        condition: "with-skill".into(),
        skill_path: None,
        staged_skill_path: None,
        skills: None,
        prompt: "p".into(),
        files: vec![],
        final_message: "done".into(),
        tool_invocations: vec![],
        total_tokens: None,
        duration_ms: None,
        run_index: None,
        conversation: None,
        codebase: None,
        skill_source: None,
        observations: None,
    };
    let out = serde_json::to_value(&rec).unwrap();
    // Required-but-nullable keys are present with a null value.
    assert_eq!(out.get("skill_path"), Some(&Value::Null));
    assert_eq!(out.get("total_tokens"), Some(&Value::Null));
    assert_eq!(out.get("duration_ms"), Some(&Value::Null));
    // Absent run_index is omitted, keeping single-run records byte-identical.
    assert!(out.get("run_index").is_none());
    assert!(out.get("conversation").is_none());
}

#[test]
fn meta_summary_skill_invoked_null_emitted() {
    let ms = MetaSummary {
        passed: 0,
        failed: 0,
        total: 0,
        skill_invoked: None,
        unverifiable: 0,
    };
    let out = serde_json::to_value(ms).unwrap();
    assert_eq!(out.get("skill_invoked"), Some(&Value::Null));
}

#[test]
fn staged_skill_slug_tri_state() {
    let base = |slug| ConditionEntry {
        name: "c".into(),
        blind_key: "c00000000".into(),
        skill_path: Some("/p".into()),
        staged_skill_slug: slug,
        skills: None,
    };
    // Absent → key omitted.
    let absent = serde_json::to_value(base(None)).unwrap();
    assert!(absent.get("staged_skill_slug").is_none());
    // Explicit null → key present, null.
    let null = serde_json::to_value(base(Some(None))).unwrap();
    assert_eq!(null.get("staged_skill_slug"), Some(&Value::Null));
    // String → key present, string.
    let some = serde_json::to_value(base(Some(Some("slug-1".into())))).unwrap();
    assert_eq!(
        some.get("staged_skill_slug"),
        Some(&Value::String("slug-1".into()))
    );
    // Deserialization preserves all three states (explicit null must stay
    // a present key, not collapse to absent).
    let back = |v| {
        serde_json::from_value::<ConditionEntry>(v)
            .unwrap()
            .staged_skill_slug
    };
    assert_eq!(back(absent), None);
    assert_eq!(back(null), Some(None));
    assert_eq!(back(some), Some(Some("slug-1".into())));
}

#[test]
fn conditions_record_neutral_prompt_is_omitted_when_false() {
    let mut record: ConditionsRecord =
        serde_json::from_str(r#"{"mode":"new-skill","conditions":[],"timestamp":"t"}"#).unwrap();
    assert!(!record.neutral_prompt);
    let framed = serde_json::to_value(&record).unwrap();
    assert!(framed.get("neutral_prompt").is_none());

    record.neutral_prompt = true;
    let neutral = serde_json::to_value(&record).unwrap();
    assert_eq!(neutral.get("neutral_prompt"), Some(&Value::Bool(true)));
}

#[test]
fn conditions_record_mode_and_harness_render() {
    let rec = ConditionsRecord {
        mode: Mode::NewSkill,
        baseline: None,
        conditions: vec![],
        timestamp: "2026-06-08T00:00:00Z".into(),
        harness: Some(Harness::resolve("claude-code").unwrap()),
        run_nonce: None,
        runs: None,
        agent_model: None,
        agent_env: BTreeMap::new(),
        judge_model: None,
        judge_samples: None,
        responder_model: None,
        label: None,
        codebases: Vec::new(),
        skill_source: None,
        harness_file: None,
        harness_descriptor_digest: None,
        guard_armed: None,
        codex_git_writes: false,
        neutral_prompt: false,
        bootstrap_scope: None,
        harness_descriptor_acknowledged: Vec::new(),
    };
    let out = serde_json::to_value(&rec).unwrap();
    assert_eq!(out.get("mode"), Some(&Value::String("new-skill".into())));
    assert_eq!(
        out.get("harness"),
        Some(&Value::String("claude-code".into()))
    );
    // Absent optionals omitted.
    assert!(out.get("baseline").is_none());
    assert!(out.get("run_nonce").is_none());
}

#[test]
fn codebase_use_records_effective_skill_source_exclusion() {
    let value = serde_json::json!({
        "kind": "path",
        "source": "../project",
        "branch": "work",
        "exclude_skill_sources": true,
        "evals": ["e1"]
    });

    let record: CodebaseUse = serde_json::from_value(value).unwrap();
    let rendered = serde_json::to_value(record).unwrap();

    assert_eq!(rendered["exclude_skill_sources"], true);
}
