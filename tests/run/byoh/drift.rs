use super::*;

/// A `claude-code` overlay that retunes dispatch onto the missing binary `binary`, so nothing
/// real is ever spawned. Overlays with different binaries resolve to different digests.
fn write_overlay(root: &Path, file: &str, binary: &str) -> PathBuf {
    let path = root.join(file);
    fs::write(
        &path,
        format!(
            "label = \"claude-code\"\n\n[dispatch]\nexec_template = \"{binary}{{mode_args}} <dispatch_prompt_path>\"\n"
        ),
    )
    .unwrap();
    path
}

/// Prepare an iteration with an overlay descriptor; returns `(skill_dir, cwd, overlay)`. A
/// follow-up that does not re-emit `--harness-file` resolves the un-overlaid built-in, which is
/// the drift.
fn prepare(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let (skill_dir, cwd) = setup(root, DEFAULT_EVALS);
    let overlay = write_overlay(root, "iso.toml", "definitely-missing-cli");
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill"])
        .arg("--harness-file")
        .arg(&overlay)
        .assert()
        .success();
    (skill_dir, cwd, overlay)
}

fn conditions_path(cwd: &Path) -> PathBuf {
    iteration_dir(cwd).join("conditions.json")
}

/// `ingest --accept-harness-drift` from the flag-less (drifted) invocation.
fn accept_drift_on_ingest(skill_dir: &Path, cwd: &Path) -> assert_cmd::assert::Assert {
    skill_eval()
        .current_dir(cwd)
        .args(["ingest", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--accept-harness-drift",
        ])
        .assert()
}

/// The digests `conditions.json` lists as acknowledged (empty when the key is absent).
fn acknowledged(cwd: &Path) -> Vec<String> {
    read_json(&conditions_path(cwd))["harness_descriptor_acknowledged"]
        .as_array()
        .map(|digests| {
            digests
                .iter()
                .map(|digest| digest.as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn accept_harness_drift_on_ingest_records_the_digest_and_silences_later_warnings() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, _overlay) = prepare(tmp.path());

    accept_drift_on_ingest(&skill_dir, &cwd).stderr(
        contains("Acknowledged harness descriptor drift for iteration-1")
            .and(contains("harness descriptor drift:").not()),
    );

    let record = read_json(&conditions_path(&cwd));
    let listed = acknowledged(&cwd);
    assert_eq!(listed.len(), 1, "{record}");
    assert!(!listed[0].is_empty());
    assert_ne!(
        Some(listed[0].as_str()),
        record["harness_descriptor_digest"].as_str(),
        "the recorded digest is the drifted one, not the prepared one"
    );

    skill_eval()
        .current_dir(&cwd)
        .args(["ingest", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1"])
        .assert()
        .stderr(contains("harness descriptor drift:").not());
    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1"])
        .assert()
        .stderr(contains("harness descriptor drift:").not());
}

#[test]
fn an_acknowledgement_covers_only_the_digest_it_recorded() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, _overlay) = prepare(tmp.path());
    accept_drift_on_ingest(&skill_dir, &cwd);
    let other = write_overlay(tmp.path(), "other.toml", "another-missing-cli");

    skill_eval()
        .current_dir(&cwd)
        .arg("--harness-file")
        .arg(&other)
        .args(["dispatch", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1"])
        .assert()
        .stderr(contains("harness descriptor drift:").and(contains("pass --accept-harness-drift")));

    assert_eq!(acknowledged(&cwd).len(), 1);
}

#[test]
fn accept_harness_drift_is_a_no_op_without_drift() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, overlay) = prepare(tmp.path());
    let before = fs::read(conditions_path(&cwd)).unwrap();

    skill_eval()
        .current_dir(&cwd)
        .arg("--harness-file")
        .arg(&overlay)
        .args(["ingest", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--accept-harness-drift",
        ])
        .assert()
        .stderr(
            contains("Acknowledged")
                .not()
                .and(contains("unexpected argument").not()),
        );

    assert_eq!(fs::read(conditions_path(&cwd)).unwrap(), before);
    assert!(
        read_json(&conditions_path(&cwd))
            .get("harness_descriptor_acknowledged")
            .is_none()
    );
}

#[test]
fn accept_harness_drift_on_dispatch_records_the_digest() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, _overlay) = prepare(tmp.path());

    // The frozen overlay names a missing binary, so dispatch itself fails; only the
    // acknowledgement is under test.
    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--accept-harness-drift",
        ])
        .assert()
        .stderr(contains(
            "Acknowledged harness descriptor drift for iteration-1",
        ));

    assert_eq!(acknowledged(&cwd).len(), 1);
}

#[test]
fn accept_harness_drift_fails_when_conditions_json_is_unreadable() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, _overlay) = prepare(tmp.path());
    fs::remove_file(conditions_path(&cwd)).unwrap();

    accept_drift_on_ingest(&skill_dir, &cwd)
        .failure()
        .stderr(contains("--accept-harness-drift: cannot read"));
}

const LAUNCH_SECRET: &str = "private-test-launch-token";
const LAUNCH_EVALS: &str = r#"{
  "skill_name": "mr-review",
  "evals": [{
    "id": "reviewed",
    "prompt": "Review this MR.",
    "expected_output": "a clear review",
    "responder": {"type": "llm", "max_turns": 1},
    "assertions": [{"id": "clear", "type": "llm_judge", "rubric": "Was the review clear?"}]
  }]
}"#;

fn write_launch_overlay(path: &Path, tag: &str, final_text_field: &str, marker_path: &Path) {
    let escape_json = |value: &Value| value.to_string().replace('"', "\\\"");
    let mark = |role| {
        fixture(&[
            "--text",
            &format!("{tag} {role}"),
            "--newline",
            "--append",
            marker_path.to_str().unwrap(),
        ])
    };
    let agent = |role, text, resume_args| {
        let started = escape_json(&serde_json::json!({
            "type": "thread.started",
            "thread_id": "session-1"
        }));
        let message = escape_json(&serde_json::json!({
            "type": "item.completed",
            "item": {
                "id": role,
                "type": "agent_message",
                "text": format!("{tag} {text}"),
                "ingested_text": format!("{tag} ingest {role}")
            }
        }));
        let events = fixture(&[
            "--text",
            &started,
            "--text",
            &message,
            "--separator",
            "\n",
            "--newline",
        ]);
        let marker = mark(role);
        format!(
            ": <eval-root> <dispatch_prompt_path> {resume_args} && {marker} && \
             {events} > <outputs_dir>/codex-events.jsonl # {LAUNCH_SECRET}"
        )
    };
    let initial = agent("initial", "opening", "");
    let resume = agent("resume", "resumed", "{session_arg} {prompt_arg}");
    let answer = fixture(&[
        "--text",
        &escape_json(&serde_json::json!({
            "verdict": "answer",
            "reply": format!("{tag} reply"),
            "rationale": format!("{tag} rationale")
        })),
    ]);
    let done = fixture(&[
        "--text",
        &escape_json(&serde_json::json!({"verdict": "done"})),
    ]);
    let responder = mark("responder");
    let judge_marker = mark("judge");
    let judge = fixture(&[
        "--text",
        &escape_json(&serde_json::json!({
            "passed": true,
            "evidence": format!("{tag} evidence"),
            "confidence": 0.8
        })),
        "--write",
        "verdict.json",
    ]);

    fs::write(
        path,
        format!(
            r#"label = "codex"

[dispatch]
exec_template = '''
{initial}
'''
responder_exec_template = '''
: <eval-root> <dispatch_prompt_path> && {responder} &&
case <outputs_dir> in
  */turn-1) {answer} > <outputs_dir>/verdict.json ;;
  *) {done} > <outputs_dir>/verdict.json ;;
esac # {LAUNCH_SECRET}
'''
judge_exec_template = '''
: <eval-root> <dispatch_prompt_path> <outputs_dir> && {judge_marker} && {judge} # {LAUNCH_SECRET}
'''

[conversation]
resume_exec_template = '''
{resume}
'''

[transcript]
events_filename = "codex-events.jsonl"

[transcript.extract.final_text]
field = "{final_text_field}"
"#
        ),
    )
    .unwrap();
}

#[test]
fn launch_drift_reports_the_frozen_templates_after_acknowledgment() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), LAUNCH_EVALS);
    let overlay = tmp.path().join("codex.toml");
    let marker_path = tmp.path().join("launch-markers");
    let command = |verb| {
        let mut command = skill_eval();
        command
            .current_dir(&cwd)
            .arg("--harness-file")
            .arg(&overlay)
            .args([verb, "--skill-dir"])
            .arg(&skill_dir)
            .args(["--skill", "mr-review"]);
        command
    };
    write_launch_overlay(&overlay, "A", "item.text", &marker_path);
    command("run")
        .args(["--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    let dispatch_path = iteration_dir(&cwd).join("dispatch.json");
    let frozen = fs::read(&dispatch_path).unwrap();
    let prep_digest = read_json(&conditions_path(&cwd))["harness_descriptor_digest"].clone();
    assert!(prep_digest.as_str().is_some());
    let tasks = dispatch_tasks(&cwd);
    assert!(!tasks.is_empty());
    let count = tasks.len();
    let markers = |rounds, judge_count| {
        let marker_text = fs::read_to_string(&marker_path).unwrap();
        let mut actual: Vec<_> = marker_text.lines().collect();
        actual.sort_unstable();
        let mut expected = vec!["A initial"; count * rounds];
        expected.extend(vec!["A judge"; judge_count]);
        expected.extend(vec!["A responder"; count * rounds * 2]);
        expected.extend(vec!["A resume"; count * rounds]);
        assert_eq!(actual, expected);
    };

    command("dispatch")
        .args(["--iteration", "1"])
        .assert()
        .success()
        .stderr(contains("harness descriptor drift:").not())
        .stderr(contains("dispatch.json#harness_descriptor").not());
    markers(1, 0);

    write_launch_overlay(&overlay, "B", "item.ingested_text", &marker_path);
    let before_acceptance = command("dispatch")
        .args(["--iteration", "1"])
        .assert()
        .success()
        .stderr(contains("harness descriptor drift:"));
    markers(1, 0);
    let accepted = command("dispatch")
        .args(["--iteration", "1", "--accept-harness-drift", "--overwrite"])
        .assert()
        .success()
        .stderr(contains(
            "Acknowledged harness descriptor drift for iteration-1",
        ));
    markers(2, 0);
    for task in &tasks {
        let conversation = read_json(&resolve_task_path(&cwd, &task["conversation_path"]));
        assert_eq!(conversation["status"], "completed", "{conversation}");
        let events = conversation["events"].as_array().unwrap();
        let outputs = resolve_task_path(&cwd, &task["outputs_dir"]);
        for (round, expected) in [(1, "A opening"), (2, "A resumed")] {
            let transcript =
                fs::read_to_string(outputs.join(format!("turn-{round}/codex-events.jsonl")))
                    .unwrap();
            let message: Value = serde_json::from_str(transcript.lines().nth(1).unwrap()).unwrap();
            assert_eq!(message["item"]["text"], expected);
        }
        let reply = events
            .iter()
            .filter(|event| event["type"] == "user_message")
            .nth(1)
            .unwrap();
        assert_eq!(reply["text"], "A reply");
        assert_eq!(reply["origin"]["rationale"], "A rationale");
    }

    let assert_eval_notices = |result: assert_cmd::assert::Assert| {
        result
            .stderr(contains("⚠ The initial agent launch uses the preparation-time template in `dispatch.json#harness_descriptor.dispatch.exec_template`. The current descriptor has a different template. Prepare a fresh iteration with `eval-magic run` to use it."))
            .stderr(contains("⚠ The native resume uses the preparation-time template in `dispatch.json#harness_descriptor.conversation.resume_exec_template`"))
            .stderr(contains("⚠ The responder consultation uses the preparation-time template in `dispatch.json#harness_descriptor.dispatch.responder_exec_template`"))
            .stderr(contains("judge_exec_template").not())
            .stderr(contains(LAUNCH_SECRET).not())
            .stderr(contains("__fixture").not());
    };
    assert_eval_notices(accepted.stderr(contains("harness descriptor drift:").not()));
    assert_eval_notices(before_acceptance);

    let history = acknowledged(&cwd);
    assert_eq!(history.len(), 1);
    assert_ne!(Some(history[0].as_str()), prep_digest.as_str());
    assert_eval_notices(
        command("dispatch")
            .args(["--iteration", "1"])
            .assert()
            .success()
            .stderr(contains("Acknowledged harness descriptor drift").not())
            .stderr(contains("harness descriptor drift:").not()),
    );
    markers(2, 0);
    assert_eq!(acknowledged(&cwd), history);

    command("ingest")
        .args(["--iteration", "1"])
        .assert()
        .success()
        .stderr(contains("dispatch.json#harness_descriptor").not());
    markers(2, 0);
    let judge_tasks = read_json(&iteration_dir(&cwd).join("judge-tasks.json"));
    let judges = judge_tasks["tasks"].as_array().unwrap();
    assert_eq!(judges.len(), count);
    for judge in judges {
        assert_eq!(judge["assertion_id"], "clear");
        let run = read_json(&resolve_task_path(&cwd, &judge["run_record_path"]));
        assert_eq!(run["final_message"], "A ingest resume");
    }

    for (pass, flags) in [&[][..], &["--overwrite"][..]].into_iter().enumerate() {
        command("dispatch")
            .args(["--iteration", "1", "--judges"])
            .args(flags)
            .assert()
            .success()
            .stderr(contains("⚠ The judge launch uses the preparation-time template in `dispatch.json#harness_descriptor.dispatch.judge_exec_template`"))
            .stderr(contains("initial agent launch").not())
            .stderr(contains("native resume").not())
            .stderr(contains("responder consultation").not())
            .stderr(contains(LAUNCH_SECRET).not())
            .stderr(contains("__fixture").not());
        markers(2, count * (pass + 1));
        for judge in judges {
            let response = read_json(&resolve_task_path(&cwd, &judge["response_path"]));
            assert_eq!(response["evidence"], "A evidence");
        }
    }
    assert_eq!(fs::read(dispatch_path).unwrap(), frozen);
    assert_eq!(
        read_json(&conditions_path(&cwd))["harness_descriptor_digest"],
        prep_digest
    );
    assert_eq!(acknowledged(&cwd), history);
}

#[test]
fn launch_drift_uses_the_snapshot_without_a_preparation_digest() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, _overlay) = prepare(tmp.path());
    let path = conditions_path(&cwd);
    let mut conditions = read_json(&path);
    conditions
        .as_object_mut()
        .unwrap()
        .remove("harness_descriptor_digest")
        .unwrap();
    fs::write(path, serde_json::to_vec_pretty(&conditions).unwrap()).unwrap();
    let other = write_overlay(tmp.path(), "other.toml", "another-missing-cli");

    skill_eval()
        .current_dir(&cwd)
        .arg("--harness-file")
        .arg(&other)
        .args(["dispatch", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1"])
        .assert()
        .failure()
        .stderr(contains("harness command for turn 1 exited"))
        .stderr(contains(
            "dispatch.json#harness_descriptor.dispatch.exec_template",
        ))
        .stderr(contains("harness descriptor drift:").not());
}
