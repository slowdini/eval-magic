use super::*;
use serde_json::json;

#[test]
fn effect_intervals_survive_revert_and_interleaving() {
    for (interrupted, missing_start) in [(false, false), (true, false), (false, true)] {
        let temp = tempfile::tempdir().unwrap();
        let (skill, cwd) = setup(
            temp.path(),
            r#"{"skill_name":"mr-review","evals":[
            {"id":"one-shot","prompt":"Fix the date.","expected_output":"fixed"}
        ]}"#,
        );
        prepare_one_shot_run(&skill, &cwd, "codex");
        let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
        let task = &dispatch["tasks"][0];
        let root = task["eval_root"].as_str().unwrap();
        let run = Path::new(task["run_record_path"].as_str().unwrap());
        let patch = |event_type, id| {
            json!({"type": event_type, "item": {
                "id": id, "type": "file_change", "status": "completed", "cwd": root,
                "changes": [{"path": "src/lib.txt", "kind": "update"}]
            }})
        };
        let mut events = vec![
            json!({"type":"thread.started","thread_id":"thread"}),
            json!({"type":"turn.started"}),
        ];
        if !missing_start {
            events.push(patch("item.started", "edit"));
        }
        events.extend([
            json!({"type":"item.completed","item":{"type":"agent_message","text":"Proceed?"}}),
            patch("item.completed", "edit"),
            patch("item.started", "revert"),
            patch("item.completed", "revert"),
        ]);
        if !interrupted {
            events.push(
                json!({"type":"item.completed","item":{"type":"agent_message","text":"Done."}}),
            );
            events.push(json!({"type":"turn.completed"}));
        }
        let bytes = events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        stub_exec_template(
            &cwd,
            &format!(
                "{} # <eval-root> <dispatch_prompt_path> {{guard_args}}{{model_arg}}",
                fixture(&[
                    "--text",
                    &bytes.replace('"', "\\\""),
                    "--write",
                    "<outputs_dir>/codex-events.jsonl",
                    "--exit",
                    if interrupted { "9" } else { "0" }
                ]),
            ),
        );
        let launched = dispatch_one(&skill, &cwd, "codex", 0, false).assert();
        if interrupted {
            launched.failure();
        } else {
            launched.success();
        }
        skill_eval()
            .current_dir(&cwd)
            .args(["record-runs", "--skill-dir"])
            .arg(&skill)
            .args([
                "--skill",
                "mr-review",
                "--harness",
                "codex",
                "--iteration",
                "1",
            ])
            .assert()
            .success();
        let path = if interrupted {
            run.with_file_name("partial-observations.json")
        } else {
            run.into()
        };
        let record = read_json(&path);
        use eval_magic::core::{
            ObservationKind::*, ObservationOutcome::Succeeded, ObservationScope::Project,
        };
        use std::cmp::Ordering::Less;
        let observations: eval_magic::core::Observations =
            serde_json::from_value(record["observations"].clone()).unwrap();
        let events = &observations.events;
        let effect = |id: &str| {
            events
                .iter()
                .find(|event| {
                    event.kind == ProjectChange
                        && event.call_id.as_deref() == Some(id)
                        && event.scope == Some(Project)
                        && event.outcome == Some(Succeeded)
                })
                .unwrap()
        };
        let edit = effect("edit");
        let revert = effect("revert");
        assert_eq!(edit.relative_order(revert), Some(Less));
        let question = events
            .iter()
            .find(|event| event.text.as_deref() == Some("Proceed?"))
            .unwrap();
        assert_eq!(question.relative_order(edit), Some(Less));
        let start = events
            .iter()
            .find(|event| event.kind == ToolCall && event.call_id.as_deref() == Some("edit"));
        if missing_start {
            assert!(start.is_none());
        } else {
            assert_eq!(start.unwrap().relative_order(question), Some(Less));
        }
        let result = events
            .iter()
            .find(|event| event.kind == ToolResult && event.call_id.as_deref() == Some("edit"))
            .unwrap();
        assert_eq!(edit.relative_order(result), None);
        if !interrupted && !missing_start {
            assert!(record["observations"]["rounds"][0]["capability_differences"].is_null());
        }
        assert_eq!(
            record["observations"]["rounds"][0]["coverage"]["project_change"]["status"],
            if interrupted || missing_start {
                "gap"
            } else {
                "complete"
            }
        );
    }
}
