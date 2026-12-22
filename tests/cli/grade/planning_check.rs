use super::*;
use serde_json::{Value, json};

#[test]
fn regrade_planning_checks_uses_captured_facts_and_authored_weights() {
    let (_temp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill = skill_dir.join("mr-review");
    let cwd = root.join("work");
    let iteration = cwd.join(".eval-magic/mr-review/iteration-1");
    let frozen = iteration.join(".skills/mr-review");
    let evals = json!({"skill_name":"mr-review","evals":[{
        "id":"review","prompt":"Inspect the build.","expected_output":"Plan.","skill_should_trigger":false
    }]});
    let skill_md = "---\nname: mr-review\ndescription: review builds\n---\n\nbody\n";
    write_skill(&frozen, skill_md, &evals);
    let mut live = evals;
    live["evals"][0]["assertions"] = json!([
        {"id":"entry","type":"planning_check","any_of":[{"outcome":"agent_entered"}],"weight":2},
        {"id":"absence","type":"planning_check","any_of":[{"outcome":"agent_entered"}],"expect":"absent"},
        {"id":"draft","type":"planning_check","any_of":[{"outcome":"draft_written"}],"weight":3}
    ]);
    write_skill(&skill, skill_md, &live);
    fs::write(
        iteration.join("conditions.json"),
        json!({
            "mode":"new-skill","timestamp":"2026-10-04T00:00:00Z","harness":"codex",
            "conditions":[
                {"name":"with_skill","blind_key":"k-with_skill"},
                {"name":"without_skill","blind_key":"k-without_skill"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let record = json!({
        "eval_id":"review","condition":"without_skill","prompt":"Inspect.","files":[],
        "final_message":"Plan.","tool_invocations":[],"skill_path":null
    });
    let recorded = layout::cell_dir(&iteration, "review", "with_skill");
    let historical = layout::cell_dir(&iteration, "review", "without_skill");
    fs::create_dir_all(&recorded).unwrap();
    fs::create_dir_all(&historical).unwrap();
    fs::write(historical.join("run.json"), record.to_string()).unwrap();
    let mut captured = record;
    captured["condition"] = json!("with_skill");
    captured["observations"] = json!({
        "reader":{"harness":"claude-code","version":"0.13.0","effective_digest":"captured",
                  "events_filename":"claude-events.jsonl","primary":"claude-stream-json"},
        "events":[{"kind":"mode_change","mode":"plan","actor":"harness","initiator":"agent",
                   "outcome":"succeeded","source":"transcript","order":"known","round":1,"line":4,
                   "text":"private draft wording"}],
        "rounds":[{"round":1,"coverage":{"mode_change":{"status":"complete","source":"transcript"}}}]
    });
    fs::write(recorded.join("run.json"), captured.to_string()).unwrap();
    grade_cmd(&cwd, &skill_dir, None)
        .assert()
        .success()
        .stdout(contains("Judge tasks: 0"));
    grade_cmd(&cwd, &skill_dir, None)
        .arg("--finalize")
        .assert()
        .success()
        .stdout(contains(
            "4 planning_check unverifiable, counted by weight.",
        ));
    let read = |dir: &std::path::Path| -> Value {
        serde_json::from_slice(&fs::read(dir.join("grading.json")).unwrap()).unwrap()
    };
    let grading = read(&recorded);
    assert_eq!(grading["assertion_source"]["refreshed"], true);
    let results = grading["assertion_results"].as_array().unwrap();
    assert_eq!(results[0]["passed"], true);
    assert_eq!(results[0]["grader"], "planning_check");
    let evidence = results[0]["evidence"].as_str().unwrap();
    assert!(
        evidence.contains("events[0]")
            && evidence.contains("round 1")
            && evidence.contains("transcript"),
        "{evidence}"
    );
    assert!(!evidence.contains("private draft wording"));
    assert_eq!(results[0]["weight"], 2.0);
    assert_eq!(results[1]["passed"], false);
    assert!(results[1].get("unverifiable").is_none());
    assert_eq!(results[2]["unverifiable"], "evidence_incomplete");
    assert_eq!(grading["summary"]["pass_rate"], 1.0 / 3.0);
    let legacy = read(&historical);
    assert!(
        legacy["assertion_results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|result| result["unverifiable"] == "evidence_incomplete"
                && result["passed"] == false)
    );
}
