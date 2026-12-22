//! Harness-lint coverage for composable transcript capabilities.

use crate::helpers::skill_eval;
use predicates::str::contains;
use std::fs;
use tempfile::TempDir;

#[test]
fn harness_lint_accepts_a_surface_extract_overlaying_a_builtin_parser() {
    let tmp = TempDir::new().unwrap();
    let file = tmp.path().join("claude-code.toml");
    fs::write(
        &file,
        "label = \"claude-code\"\n\n\
         [transcript]\n\
         events_filename = \"claude-events.jsonl\"\n\n\
         [transcript.extract.session_surface]\n\
         skills_field = \"skills\"\n",
    )
    .unwrap();

    skill_eval()
        .current_dir(tmp.path())
        .args(["harness", "lint"])
        .arg(&file)
        .assert()
        .success()
        .stdout(contains("✓"));
}

#[test]
fn one_shot_observation_mapping_round_trips() {
    use serde_json::{Value, json};
    use std::path::Path;

    let (_tmp, root) = crate::helpers::canonical_root();
    let skills = root.join("skills");
    let skill = skills.join("demo");
    fs::create_dir_all(skill.join("evals")).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: demo\ndescription: test\n---\n",
    )
    .unwrap();
    let codebase = root.join("codebase");
    fs::create_dir(&codebase).unwrap();
    fs::write(codebase.join("README.md"), "Example").unwrap();
    fs::write(
        skill.join("evals/evals.json"),
        json!({
            "skill_name": "demo",
            "codebase": { "path": codebase },
            "evals": [{
                "id": "single-turn", "prompt": "Reply with done.", "expected_output": "done",
                "assertions": [{ "id": "answer", "type": "llm_judge", "rubric": "Did it reply?" }]
            }]
        })
        .to_string(),
    )
    .unwrap();

    let events = concat!(
        "{\"type\":\"init\",\"session\":{\"mode\":\"plan\"}}\n",
        "{\"type\":\"message\",\"text\":\"done\"}\n",
        "{\"type\":\"turn.done\",\"turn\":{\"id\":7,\"status\":\"completed\"}}\n",
    );
    let exec_template = format!(
        "\"{}\" __fixture --require-file <dispatch_prompt_path> --text '{events}' > <outputs_dir>/demo.jsonl",
        env!("CARGO_BIN_EXE_eval-magic"),
    );
    let descriptor = format!(
        r#"
label = "flat-demo"
[tools]
write = ["write"]
shell = ["shell"]
[dispatch]
exec_template = {}
[transcript]
events_filename = "demo.jsonl"
[transcript.extract.assistant_messages]
where = {{ type = "message" }}
field = "text"
[[transcript.extract.observations]]
kind = "initial_mode"
where = {{ type = "init" }}
mode = "session.mode"
[[transcript.extract.observations]]
kind = "turn_end"
where = {{ type = "turn.done" }}
turn_id = "turn.id"
outcome = "turn.status"
"#,
        json!(exec_template)
    );
    let file = root.join("flat-demo.toml");
    fs::write(&file, &descriptor).unwrap();
    let invoke = || {
        let mut cmd = skill_eval();
        cmd.current_dir(&root).arg("--harness-file").arg(&file);
        cmd
    };
    invoke().args(["harness", "lint"]).assert().success();
    let invalid = root.join("bad.toml");
    fs::write(
        &invalid,
        descriptor.replace("mode = \"session.mode\"\n", ""),
    )
    .unwrap();
    skill_eval()
        .current_dir(&root)
        .args(["harness", "lint"])
        .arg(invalid)
        .assert()
        .failure()
        .stderr(contains(
            "transcript.extract.observations[0]: initial_mode requires mode",
        ));
    let step = |name| {
        let mut cmd = invoke();
        cmd.args([name, "--skill-dir"])
            .arg(&skills)
            .args(["--skill", "demo"]);
        cmd
    };
    step("run").args(["--mode", "new-skill"]).assert().success();
    step("dispatch")
        .args(["--iteration", "1", "--task-index", "0"])
        .assert()
        .success();
    step("record-runs")
        .args(["--iteration", "1"])
        .assert()
        .success();
    step("grade").args(["--iteration", "1"]).assert().success();

    let read =
        |path: &Path| serde_json::from_slice::<Value>(&fs::read(root.join(path)).unwrap()).unwrap();
    let dispatch = read(Path::new(".eval-magic/demo/iteration-1/dispatch.json"));
    let task = &dispatch["tasks"][0];
    let path = Path::new(task["run_record_path"].as_str().unwrap());
    let run = read(path);
    assert_eq!(run["final_message"], "done");
    assert!(run["conversation"]["plan"].is_null());
    let observations = &run["observations"];
    assert!(observations["reader"]["mapping_digest"].is_string());
    assert!(observations["attempt_id"].is_string());
    assert_eq!(
        observations["rounds"][0]["coverage"]["turn_end"]["status"],
        "complete"
    );
    assert_eq!(
        observations["rounds"][0]["coverage"]["reply"]["status"],
        "unsupported"
    );
    let events = observations["events"].as_array().unwrap();
    assert_eq!(events[1]["kind"], "initial_mode");
    assert_eq!(events[1]["mode"], "plan");
    assert_eq!(events[1]["line"], 1);
    assert!(events[1]["initiator"].is_null());
    assert_eq!(events[2]["conversation_ordinal"], 1);
    assert_eq!(events[3]["turn_id"], "7");

    let judge = read(&path.with_file_name("judge-run.json"));
    assert_eq!(
        observations["rounds"][0]["capability_differences"],
        serde_json::json!(["initial_mode expected act, observed plan (transcript line 1)"])
    );
    assert_eq!(
        judge["observations"]["rounds"],
        serde_json::json!([{
            "round": 1,
            "switch_control": "unknown",
            "coverage": observations["rounds"][0]["coverage"]
        }])
    );
    assert_eq!(judge["observations"]["events"][1]["mode"], "plan");
}

#[test]
fn merged_reader_conflicts_fail_before_probe() {
    use predicates::prelude::PredicateBooleanExt;
    use serde_json::Value;

    let tmp = TempDir::new().unwrap();
    let cwd = tmp.path();
    let layers = cwd.join(".eval-magic/harnesses");
    fs::create_dir_all(&layers).unwrap();
    let overlay = layers.join("claude-code.toml");
    let base = "label = \"claude-code\"\n[transcript]\nevents_filename = \"claude-events.jsonl\"\n";
    let mapping =
        "\n[[transcript.extract.observations]]\nkind = \"transition_attempt\"\nname = \"name\"\n";
    fs::write(&overlay, format!("{base}{mapping}")).unwrap();
    let message = "transcript.extract.observations[0]: transition_attempt already owned by claude-stream-json";
    for target in [overlay.to_str().unwrap(), "claude-code"] {
        skill_eval()
            .current_dir(cwd)
            .args(["harness", "lint", target, "--probe"])
            .assert()
            .failure()
            .stderr(contains(message))
            .stdout(contains("about to execute").not());
    }

    let wait = mapping.replace("transition_attempt", "wait");
    fs::write(&overlay, format!("{base}{wait}")).unwrap();
    let shown = skill_eval()
        .current_dir(cwd)
        .args(["harness", "show", "claude-code"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let descriptor: Value = toml::from_str(std::str::from_utf8(&shown).unwrap()).unwrap();
    assert_eq!(
        descriptor["transcript"]["observation_reader"],
        "claude-stream-json"
    );
    assert_eq!(
        descriptor["transcript"]["extract"]["observations"][0]["kind"],
        "wait"
    );

    let replacement = cwd.join("replacement.toml");
    fs::write(
        &replacement,
        format!("{base}[[transcript.extract.observations]]\nkind = \"acknowledgment\"\n"),
    )
    .unwrap();
    let shown = skill_eval()
        .current_dir(cwd)
        .arg("--harness-file")
        .arg(&replacement)
        .args(["harness", "show", "claude-code"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let replaced: Value = toml::from_str(std::str::from_utf8(&shown).unwrap()).unwrap();
    assert_eq!(
        replaced["transcript"]["observation_reader"],
        "claude-stream-json"
    );
    assert_eq!(
        replaced["transcript"]["extract"]["observations"],
        serde_json::json!([{"kind":"acknowledgment"}])
    );

    let file = cwd.join("unknown.toml");
    fs::write(&file, format!("{base}observation_reader = \"unknown\"\n")).unwrap();
    skill_eval()
        .current_dir(cwd)
        .args(["harness", "lint"])
        .arg(&file)
        .assert()
        .failure()
        .stderr(contains("observation_reader").and(contains("claude-stream-json")));
    fs::write(&file, "label = \"custom\"\n[tools]\nwrite = [\"write\"]\nshell = [\"shell\"]\n[transcript]\nevents_filename = \"custom.jsonl\"\nobservation_reader = \"claude-stream-json\"\n").unwrap();
    skill_eval()
        .current_dir(cwd)
        .args(["harness", "lint"])
        .arg(&file)
        .assert()
        .failure()
        .stderr(contains("primary summary"));
    skill_eval()
        .current_dir(cwd)
        .args(["harness", "init", "demo", "--stdout"])
        .assert()
        .success()
        .stdout(contains("observation_reader = \"claude-stream-json\""));
}
