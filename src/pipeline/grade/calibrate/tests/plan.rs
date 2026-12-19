//! What `plan_calibration` accepts, rejects and writes.

use super::*;
use crate::core::ConversationStatus;

#[test]
fn plan_reports_every_fixture_problem_at_once() {
    let env = Env::new();
    env.write("a-unknown-eval", fixture("nope", "finds-defect", 1, "x"));
    env.write("b-no-assertion", fixture("review-loop", "missing", 1, "x"));
    env.write("c-not-rubric", fixture("review-loop", "ran-tests", 1, "x"));
    env.write(
        "d-bad-level",
        fixture("review-loop", "finds-defect", 7, "x"),
    );
    env.write("e-valid", fixture("review-loop", "finds-defect", 3, "x"));

    let error = plan_error(&env, &standard_evals());

    let header = format!(
        "4 calibration fixture problem(s) in {}:",
        env.fixtures.display()
    );
    assert!(error.starts_with(&header), "{error}");
    for line in [
        "  - a-unknown-eval.json: eval 'nope' is not in evals.json. Available evals: review-loop, second-eval, unused-eval",
        "  - b-no-assertion.json: eval 'review-loop' has no assertion 'missing'",
        "  - c-not-rubric.json: assertion 'ran-tests' of eval 'review-loop' is a transcript_check, not a rubric_judge",
        "  - d-bad-level.json: expected_points 7 is not a level of 'finds-defect'. Levels: 3, 2, 1, 0",
    ] {
        assert!(error.contains(line), "missing {line:?} in:\n{error}");
    }
    assert!(!error.contains("e-valid.json"), "{error}");
    assert!(
        !env.calibration.exists(),
        "a plan with problems writes nothing"
    );
}

#[test]
fn a_non_rubric_assertion_is_named_by_its_type() {
    let env = Env::new();
    let evals = evals_with(vec![eval_json(
        "e",
        vec![
            json!({"id": "t", "type": "transcript_check", "check": "tool_invocation_matches", "pattern": "x"}),
            json!({"id": "j", "type": "llm_judge", "rubric": "Is it good?"}),
            json!({"id": "c", "type": "command_check", "command": "cargo test"}),
            json!({"id": "d", "type": "diff_scope", "max_files_touched": 3}),
        ],
    )]);
    for (index, assertion) in ["t", "j", "c", "d"].into_iter().enumerate() {
        env.write(&format!("f{index}"), fixture("e", assertion, 1, "x"));
    }

    let error = plan_error(&env, &evals);

    for (assertion, kind) in [
        ("t", "transcript_check"),
        ("j", "llm_judge"),
        ("c", "command_check"),
        ("d", "diff_scope"),
    ] {
        let line = format!("assertion '{assertion}' of eval 'e' is a {kind}, not a rubric_judge");
        assert!(error.contains(&line), "missing {line:?} in:\n{error}");
    }
}

#[test]
fn invalid_json_and_schema_failures_are_problems_not_aborts() {
    let env = Env::new();
    fs::write(env.fixtures.join("broken.json"), "{not json").unwrap();
    let mut extra = fixture("review-loop", "finds-defect", 1, "x");
    extra["surprise"] = json!(true);
    env.write("extra-field", extra);
    env.write("ok", fixture("review-loop", "finds-defect", 1, "x"));

    let error = plan_error(&env, &standard_evals());

    assert!(
        error.contains("2 calibration fixture problem(s)"),
        "{error}"
    );
    assert!(error.contains("  - broken.json: "), "{error}");
    let schema_path = env.fixtures.join("extra-field.json");
    let schema_line = format!(
        "  - {}: does not match the calibration-fixture schema",
        schema_path.display()
    );
    assert!(
        error.contains(&schema_line),
        "the schema error already names the file; missing {schema_line:?} in:\n{error}"
    );
}

#[test]
fn plan_without_fixtures_names_the_directory() {
    let env = Env::new();
    let missing = env.temp.path().join("never-created");
    let expected = |dir: &Path| {
        format!(
            "no calibration fixtures found in {}. Add one <id>.json file per fixture there; see eval-magic docs calibration.",
            dir.display()
        )
    };

    let evals = standard_evals();
    let mut inputs = env.inputs(&evals);
    inputs.fixtures_dir = &missing;
    assert_eq!(
        plan_calibration(&inputs).unwrap_err().to_string(),
        expected(&missing)
    );

    fs::write(env.fixtures.join("notes.txt"), "not a fixture").unwrap();
    assert_eq!(plan_error(&env, &evals), expected(&env.fixtures));
}

#[test]
fn fixtures_are_processed_in_file_name_order_and_other_entries_are_ignored() {
    let env = Env::new();
    env.write("b-second", fixture("review-loop", "finds-defect", 1, "x"));
    env.write("a-first", fixture("review-loop", "finds-defect", 2, "x"));
    fs::write(env.fixtures.join("notes.txt"), "not a fixture").unwrap();
    fs::create_dir_all(env.fixtures.join("nested")).unwrap();
    fs::write(env.fixtures.join("nested/deep.json"), "{not json").unwrap();

    let plan = env.plan(&standard_evals());

    let ids: Vec<&str> = plan
        .fixtures
        .iter()
        .map(|fixture| fixture.fixture_id.as_str())
        .collect();
    assert_eq!(ids, ["a-first", "b-second"]);
}

#[test]
fn plan_writes_a_valid_run_record_per_fixture() {
    let env = Env::new();
    let mut body = fixture(
        "review-loop",
        "finds-defect",
        2,
        "The loop bound is off by one.",
    );
    body["tool_invocations"] = json!([
        {"name": "Read", "args": {"file_path": "src/loop.rs"}, "result": "fn main() {}"},
        {"name": "Bash", "args": "cargo test"}
    ]);
    env.write(FIXTURE_ID, body);

    let plan = env.plan(&standard_evals());

    let run_json = planned(&plan, FIXTURE_ID).cell_dir.join("run.json");
    let record: RunRecord =
        validate_against_schema(SchemaName::RunRecord, &read_json(&run_json), "run.json").unwrap();
    assert_eq!(record.eval_id, "review-loop");
    assert_eq!(record.prompt, "Prompt of review-loop.");
    assert_eq!(record.condition, CALIBRATION_CONDITION);
    assert_eq!(record.condition, "calibration");
    assert_eq!(record.skill_path, None);
    assert!(record.files.is_empty());
    assert_eq!(record.final_message, "The loop bound is off by one.");
    let ordinals: Vec<u32> = record
        .tool_invocations
        .iter()
        .map(|call| call.ordinal)
        .collect();
    assert_eq!(ordinals, [1, 2]);
    assert_eq!(record.tool_invocations[0].name, "Read");
    assert_eq!(
        record.tool_invocations[0].args,
        Some(json!({"file_path": "src/loop.rs"}))
    );
    assert_eq!(record.tool_invocations[1].result, None);
}

/// The built conversation counts events from 0 with the user message, so the run record's tool
/// numbers are the events' ordinals; if they differed, the transcript's `[tool N: ...]` markers
/// and the tool log would disagree.
#[test]
fn a_calibration_run_record_carries_a_built_one_round_conversation() {
    let env = Env::new();
    let mut body = fixture("review-loop", "finds-defect", 2, "The bound is off by one.");
    body["tool_invocations"] = json!([
        {"name": "Read", "args": {"file_path": "src/loop.rs"}, "result": "fn main() {}"},
        {"name": "Bash", "args": "cargo test"}
    ]);
    env.write(FIXTURE_ID, body);

    let plan = env.plan(&standard_evals());

    let run_json = planned(&plan, FIXTURE_ID).cell_dir.join("run.json");
    let record: RunRecord = serde_json::from_value(read_json(&run_json)).unwrap();
    let conversation = record.conversation.expect("a built conversation");
    assert_eq!(conversation.status, ConversationStatus::Completed);
    assert_eq!(conversation.delivered_followups, 0);
    assert_eq!(conversation.stop_reason, None);
    assert_eq!(conversation.stopped_before_followup, None);
    assert_eq!(conversation.timed_out_in_round, None);
    assert_eq!(conversation.duration_ms, None);
    assert_eq!(conversation.responder_outcome, None);
    assert_eq!(conversation.plan, None);
    let events: Vec<Value> = serde_json::to_value(&conversation.events)
        .unwrap()
        .as_array()
        .unwrap()
        .clone();
    let shape: Vec<(&str, u64, u64)> = events
        .iter()
        .map(|event| {
            (
                event["type"].as_str().unwrap(),
                event["ordinal"].as_u64().unwrap(),
                event["round"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        shape,
        [
            ("user_message", 0, 1),
            ("tool_invocation", 1, 1),
            ("tool_invocation", 2, 1),
            ("assistant_message", 3, 1),
        ]
    );
    assert_eq!(events[0]["text"], "Prompt of review-loop.");
    assert!(events[0].get("origin").is_none(), "{}", events[0]);
    assert!(events[0].get("mode").is_none(), "{}", events[0]);
    assert_eq!(events[1]["name"], "Read");
    assert_eq!(events[1]["args"], json!({"file_path": "src/loop.rs"}));
    assert_eq!(events[1]["result"], "fn main() {}");
    assert_eq!(events[2]["name"], "Bash");
    assert_eq!(events[3]["text"], "The bound is off by one.");
    for (call, event) in record.tool_invocations.iter().zip(&events[1..3]) {
        assert_eq!(u64::from(call.ordinal), event["ordinal"].as_u64().unwrap());
        assert_eq!(call.name, event["name"].as_str().unwrap());
    }
}

/// An empty final message still ends the conversation: the judge's transcript has an assistant
/// turn, as a real run's does.
#[test]
fn a_calibration_conversation_ends_with_the_final_message_even_when_empty() {
    let env = Env::new();
    env.write(FIXTURE_ID, fixture("review-loop", "finds-defect", 1, ""));

    let plan = env.plan(&standard_evals());

    let run_json = planned(&plan, FIXTURE_ID).cell_dir.join("run.json");
    let run = read_json(&run_json);
    let events = run["conversation"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 2, "{run}");
    assert_eq!(events[1]["type"], "assistant_message");
    assert_eq!(events[1]["text"], "");
}

#[test]
fn a_calibration_run_record_carries_the_evals_declared_files() {
    let env = Env::new();
    let mut with_files = eval_json("review-loop", vec![rubric("finds-defect", &[3, 2, 1, 0])]);
    with_files["files"] = json!(["TASK.md"]);
    let evals = evals_with(vec![with_files]);
    env.write(FIXTURE_ID, fixture("review-loop", "finds-defect", 1, "x"));

    let plan = env.plan(&evals);

    let cell = &planned(&plan, FIXTURE_ID).cell_dir;
    for record in ["run.json", "judge-run.json"] {
        let run = read_json(&cell.join(record));
        assert_eq!(run["files"], json!(["TASK.md"]), "{record}: {run}");
    }
}

#[test]
fn a_calibration_cell_names_a_record_without_its_condition() {
    let env = Env::new();
    env.write(FIXTURE_ID, fixture("review-loop", "finds-defect", 1, "x"));

    let plan = env.plan(&standard_evals());

    let cell = &planned(&plan, FIXTURE_ID).cell_dir;
    let run: Value = read_json(&cell.join("run.json"));
    assert_eq!(run["condition"], "calibration");
    let judge_run: Value = read_json(&cell.join("judge-run.json"));
    assert!(judge_run.get("condition").is_none(), "{judge_run}");
    assert_eq!(judge_run["eval_id"], "review-loop");
    let evidence = fs::read_to_string(cell.join("judge-evidence.md")).unwrap();
    assert!(evidence.contains("judge-run.json"), "{evidence}");
    assert!(
        !evidence.replace("judge-run.json", "").contains("run.json"),
        "{evidence}"
    );
}

#[test]
fn a_fixture_without_a_patch_shows_an_explicit_empty_diff() {
    let env = Env::new();
    env.write(FIXTURE_ID, fixture("review-loop", "finds-defect", 1, "x"));

    let plan = env.plan(&standard_evals());

    let cell = &planned(&plan, FIXTURE_ID).cell_dir;
    assert_eq!(fs::read(cell.join("diff.patch")).unwrap(), b"");
    let scope: Value = read_json(&cell.join("diff-scope.json"));
    validate_against_schema::<Value>(SchemaName::DiffScope, &scope, "diff-scope.json").unwrap();
    assert_eq!(scope["files_touched"], 0);
    let evidence = fs::read_to_string(cell.join("judge-evidence.md")).unwrap();
    assert!(evidence.contains("0 files"), "{evidence}");
    assert!(
        !evidence.contains("diff evidence is unavailable"),
        "{evidence}"
    );
}

#[test]
fn cell_names_are_opaque_stable_and_leak_nothing() {
    let env = Env::new();
    env.write(FIXTURE_ID, fixture("review-loop", "finds-defect", 1, "x"));
    env.write(
        "other-fixture",
        fixture("review-loop", "finds-defect", 2, "x"),
    );
    let evals = standard_evals();

    let first = env.plan(&evals);
    let second = env.plan(&evals);

    let cell = &planned(&first, FIXTURE_ID).cell;
    let hash = cell.strip_prefix("fixture-").expect("fixture- prefix");
    assert_eq!(hash.len(), 16, "{cell}");
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "{cell}");
    assert_eq!(cell, &planned(&second, FIXTURE_ID).cell);
    assert_ne!(cell, &planned(&first, "other-fixture").cell);
    assert_eq!(
        planned(&first, FIXTURE_ID).cell_dir,
        env.calibration.join("eval-review-loop").join(cell)
    );

    let written = snapshot(&env.calibration);
    assert!(
        written.keys().any(|path| path.ends_with("judge-prompts")),
        "the walk found no prompts, so it proves nothing"
    );
    for (path, content) in written {
        let name = path.to_string_lossy();
        assert!(!name.contains(FIXTURE_ID), "fixture id in path {name}");
        if let Some(bytes) = content {
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains(FIXTURE_ID), "fixture id in {name}");
            assert!(
                !text.contains("expected_points"),
                "expected_points in {name}"
            );
        }
    }
}

#[test]
fn plan_writes_judge_tasks_matching_the_samples() {
    let env = Env::new();
    let mut sampled = rubric("finds-defect", &[3, 2, 1, 0]);
    sampled["samples"] = json!(2);
    sampled["model"] = json!("rubric-model");
    let evals = evals_with(vec![
        eval_json("review-loop", vec![sampled]),
        eval_json("second-eval", vec![rubric("tidy", &[1, 0])]),
    ]);
    // File-name order decides task order: the assertion-sampled fixture comes first.
    env.write("a-sampled", fixture("review-loop", "finds-defect", 3, "x"));
    env.write("b-defaulted", fixture("second-eval", "tidy", 1, "x"));
    let mut inputs = env.inputs(&evals);
    inputs.judge_samples = Some(3);
    inputs.judge_model = Some("default-model");

    let plan = plan_calibration(&inputs).unwrap();

    assert_eq!(
        plan.task_count, 5,
        "2 samples (assertion) + 3 (run default)"
    );
    assert_eq!(plan.tasks_path, env.calibration.join("judge-tasks.json"));
    let file = read_json(&plan.tasks_path);
    validate_against_schema::<Value>(SchemaName::JudgeTasks, &file, "judge-tasks.json").unwrap();
    assert_eq!(file["total_tasks"], 5);
    assert_eq!(file["meta_tasks_injected"], 0);
    let tasks = file["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 5);
    let expected = [
        ("review-loop", "finds-defect", 1, 2, "rubric-model"),
        ("review-loop", "finds-defect", 2, 2, "rubric-model"),
        ("second-eval", "tidy", 1, 3, "default-model"),
        ("second-eval", "tidy", 2, 3, "default-model"),
        ("second-eval", "tidy", 3, 3, "default-model"),
    ];
    for (task, (eval_id, assertion_id, sample, count, model)) in tasks.iter().zip(expected) {
        assert_eq!(task["eval_id"], eval_id);
        assert_eq!(task["assertion_id"], assertion_id);
        assert_eq!(task["sample_index"], sample);
        assert_eq!(task["sample_count"], count);
        assert_eq!(task["model"], model);
        assert_eq!(task["is_meta"], false);
        assert!(task.get("run_index").is_none(), "{task}");
        assert!(task.get("outputs_dir").is_none(), "{task}");
        let fixture = plan
            .fixtures
            .iter()
            .find(|fixture| fixture.assertion_id == assertion_id)
            .unwrap();
        assert_eq!(task["condition"], fixture.cell.as_str());
        let stem = format!("{assertion_id}__sample-{sample}");
        assert_eq!(
            task["response_path"],
            response_file(fixture, &stem).to_string_lossy().as_ref()
        );
        let prompt_path = PathBuf::from(task["dispatch_prompt_path"].as_str().unwrap());
        let prompt = fs::read(&prompt_path).unwrap();
        assert_eq!(task["dispatch_prompt_bytes"], prompt.len());
        let prompt = String::from_utf8(prompt).unwrap();
        assert!(
            prompt.contains(
                "Write your verdict as a JSON file named `verdict.json` in the same directory as this prompt file."
            ),
            "{prompt}"
        );
        assert!(
            !prompt.contains(&response_file(fixture, &stem).display().to_string()),
            "{prompt}"
        );
        assert!(
            prompt.contains(&format!("Prompt of {eval_id}.")),
            "{prompt}"
        );
    }
}

#[test]
fn a_single_verdict_assertion_uses_the_unsampled_stem() {
    let env = Env::new();
    env.write("only", fixture("second-eval", "tidy", 1, "x"));

    let plan = env.plan(&standard_evals());

    let file = read_json(&plan.tasks_path);
    let task = &file["tasks"][0];
    assert!(task.get("sample_index").is_none(), "{task}");
    assert!(task.get("sample_count").is_none(), "{task}");
    assert_eq!(
        task["response_path"],
        response_file(planned(&plan, "only"), "tidy")
            .to_string_lossy()
            .as_ref()
    );
    assert_eq!(task["model"], Value::Null);
}

#[test]
fn a_judge_prompt_over_the_byte_limit_names_the_fixture() {
    let env = Env::new();
    let mut huge = rubric("finds-defect", &[1, 0]);
    huge["levels"][0]["criteria"] = json!("c".repeat(131_072));
    let evals = evals_with(vec![eval_json("review-loop", vec![huge])]);
    env.write("too-big", fixture("review-loop", "finds-defect", 1, "x"));

    let error = plan_error(&env, &evals);

    assert!(error.starts_with("fixture 'too-big': "), "{error}");
    assert!(error.contains("131072-byte limit"), "{error}");
}

/// The `calibrate` command reaches the engine through `crate::pipeline`, not through the
/// `grade` module path.
#[test]
fn the_engine_is_reachable_from_the_pipeline_root() {
    use crate::pipeline::{
        CALIBRATION_CONDITION, CalibrationInputs, CalibrationPlan, CalibrationReport, ReportMeta,
        plan_calibration, report_calibration,
    };
    let plan: fn(&CalibrationInputs<'_>) -> Result<CalibrationPlan, PipelineError> =
        plan_calibration;
    let report: fn(&CalibrationPlan, ReportMeta<'_>) -> Result<CalibrationReport, PipelineError> =
        report_calibration;
    let _ = (plan, report);
    assert_eq!(CALIBRATION_CONDITION, "calibration");
}
