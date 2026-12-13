//! `grade` on a `skill_should_trigger: null` eval records which staged skills were used,
//! without ever judging or failing the run.

use super::*;
use serde_json::{Value, json};
use std::path::PathBuf;
use tempfile::TempDir;

const MEMBERS: [&str; 2] = ["mr-review", "helper"];

fn slug(name: &str) -> String {
    format!("slow-powers-eval-1-with_skill__{name}")
}

/// One observe-only eval's treatment cell over two skills, written by hand.
struct Cell {
    _tmp: TempDir,
    cwd: PathBuf,
    skill_dir: PathBuf,
    cond_dir: PathBuf,
}

impl Cell {
    /// `with_slugs` records a staged slug per member (a deterministic target); without it
    /// the run exposes no signal to look for.
    fn new(tool_invocations: Value, with_slugs: bool) -> Self {
        let (tmp, root) = canonical_root();
        let skill_dir = root.join("skill-dir");
        let skill_sub = skill_dir.join("mr-review");
        write_skill(
            &skill_sub,
            "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
            &json!({"skill_name": MEMBERS, "evals": [
                {"id": "obs-eval", "prompt": "Add a --verbose flag.", "expected_output": "feature",
                 "skill_should_trigger": null,
                 "assertions": [{"id": "a1", "type": "llm_judge", "rubric": "Did it add the flag?"}]}
            ]}),
        );
        let cwd = root.join("work");
        let members: Vec<Value> = MEMBERS
            .iter()
            .map(|name| {
                json!({
                    "name": name,
                    "skill_path": skill_sub.join("SKILL.md").to_string_lossy(),
                    "staged_skill_slug": with_slugs.then(|| slug(name)),
                })
            })
            .collect();
        let iteration_dir = cwd
            .join(".eval-magic")
            .join("mr-review")
            .join("iteration-1");
        let cond_dir = layout::cell_dir(&iteration_dir, "obs-eval", "with_skill");
        fs::create_dir_all(&cond_dir).unwrap();
        fs::write(
            iteration_dir.join("conditions.json"),
            serde_json::to_string(&json!({
                "mode": "new-skill",
                "conditions": [{"name": "with_skill", "blind_key": "k-with_skill",
                                "skill_path": members[0]["skill_path"], "skills": members}],
                "timestamp": "2026-06-08T00:00:00.000Z",
                "harness": "claude-code",
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            cond_dir.join("run.json"),
            serde_json::to_string(&json!({
                "eval_id": "obs-eval", "condition": "with_skill",
                "skill_path": members[0]["skill_path"], "skills": members,
                "prompt": "p", "files": [], "final_message": "done",
                "tool_invocations": tool_invocations,
                "conversation": one_shot_conversation("completed"),
                "total_tokens": 100, "duration_ms": 1000,
            }))
            .unwrap(),
        )
        .unwrap();
        Self {
            _tmp: tmp,
            cwd,
            skill_dir,
            cond_dir,
        }
    }

    fn run(&self, finalize: bool) -> String {
        let mut cmd = grade_cmd(&self.cwd, &self.skill_dir, Some("claude-code"));
        if finalize {
            cmd.arg("--finalize");
        }
        let output = cmd.assert().success().get_output().clone();
        String::from_utf8(output.stderr).unwrap()
    }

    fn responses(&self) -> PathBuf {
        self.cond_dir.join("judge-responses")
    }

    fn response(&self, member: usize) -> Value {
        read_json(
            &self
                .responses()
                .join(format!("__skill_invocation_observed__skill-{member}.json")),
        )
    }

    fn grading(&self) -> Value {
        read_json(&self.cond_dir.join("grading.json"))
    }

    /// Stand in for the judge on the authored assertion.
    fn judge_a1(&self) {
        fs::create_dir_all(self.responses()).unwrap();
        fs::write(
            self.responses().join("a1.json"),
            json!({"passed": true, "evidence": "ok", "confidence": 0.9}).to_string(),
        )
        .unwrap();
    }

    fn judge_task_ids(&self) -> Vec<String> {
        let tasks = read_json(&self.cond_dir.join("../../judge-tasks.json"));
        tasks["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|task| task["assertion_id"].as_str().unwrap().to_string())
            .collect()
    }
}

fn read_json(path: &std::path::Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn grade_records_each_member_under_the_observed_id_and_never_fails_the_run() {
    let second_member = json!([{"name": "Skill", "args": {"skill": slug("helper")}, "ordinal": 2}]);
    let cell = Cell::new(second_member, true);
    cell.run(false);

    let first = cell.response(1);
    let second = cell.response(2);
    assert_eq!(first["passed"], json!(false), "{first}");
    assert_eq!(first["skill_name"], json!("mr-review"), "{first}");
    assert!(first.get("unverifiable").is_none(), "{first}");
    assert_eq!(second["passed"], json!(true), "{second}");
    assert_eq!(second["skill_name"], json!("helper"), "{second}");
    assert_eq!(second["via"], json!("signature"), "{second}");
    assert!(
        !cell
            .responses()
            .join("__skill_invoked__skill-1.json")
            .exists(),
        "an observe-only eval is never asked whether the skill was invoked"
    );
    assert_eq!(
        cell.judge_task_ids(),
        ["a1"],
        "only the authored assertion is judged"
    );

    cell.judge_a1();
    let stderr = cell.run(true);
    let grading = cell.grading();
    let metas = grading["meta_results"].as_array().unwrap();
    assert_eq!(metas.len(), 2, "{grading}");
    for meta in metas {
        assert_eq!(
            meta["id"],
            json!("__skill_invocation_observed"),
            "{grading}"
        );
    }
    assert_eq!(metas[0]["passed"], json!(false), "{grading}");
    assert_eq!(metas[1]["passed"], json!(true), "{grading}");
    assert_eq!(grading["meta_summary"]["skill_invoked"], json!(true));
    assert!(
        !stderr.contains("meta"),
        "no meta failure is reported: {stderr}"
    );
    assert!(!stderr.contains("skill_should_trigger"), "{stderr}");
}

#[test]
fn grade_observed_eval_without_a_deterministic_signal_is_unverifiable_and_never_judged() {
    let cell = Cell::new(json!([]), false);
    cell.run(false);

    for member in [1, 2] {
        let response = cell.response(member);
        assert_eq!(response["passed"], json!(false), "{response}");
        assert_eq!(response["unverifiable"], json!("evidence_incomplete"));
        assert!(
            response["evidence"]
                .as_str()
                .unwrap()
                .contains("No deterministic signal to observe skill"),
            "{response}"
        );
    }
    assert_eq!(
        cell.judge_task_ids(),
        ["a1"],
        "no judge task for the members"
    );

    cell.judge_a1();
    cell.run(true);
    let grading = cell.grading();
    assert_eq!(grading["meta_summary"]["skill_invoked"], json!(null));
    assert_eq!(
        grading["meta_summary"]["unverifiable"],
        json!(2),
        "{grading}"
    );
}
