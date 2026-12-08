//! A staged `SKILL.md` read counts as skill use in `grade` and is labelled as such.

use super::*;
use eval_magic::core::layout;

/// A run that read its staged SKILL.md with `cat` instead of calling the skill
/// tool counts as using the skill, and the result says it was found by that read.
#[test]
fn grade_credits_a_staged_skill_read_and_labels_it() {
    use serde_json::json;
    let (_tmp, root) = canonical_root();
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    write_skill(
        &skill_sub,
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
        &json!({"skill_name": "mr-review", "evals": [
            {"id": "pos-eval", "prompt": "Fix it.", "expected_output": "debugs"}
        ]}),
    );
    let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();
    let slug = "slow-powers-eval-1-with_skill__mr-review";

    let cwd = root.join("work");
    let staged_path = cwd
        .join(".claude")
        .join("skills")
        .join(slug)
        .join("SKILL.md")
        .to_string_lossy()
        .into_owned();
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "pos-eval", "with_skill");
    fs::create_dir_all(&cond_dir).unwrap();
    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "new-skill",
            "conditions": [{"name": "with_skill", "blind_key": "k-with_skill", "skill_path": skill_md, "staged_skill_slug": slug}],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();
    // No `Skill` call: the only trace of the skill is a relative `cat` of its staged file.
    fs::write(
        cond_dir.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "pos-eval", "condition": "with_skill", "skill_path": skill_md,
            "staged_skill_path": staged_path,
            "prompt": "p", "files": [], "final_message": "done",
            "tool_invocations": [{
                "name": "Bash",
                "args": {"command": format!("cat .claude/skills/{slug}/SKILL.md")},
                "result": "---\nname: mr-review",
                "ordinal": 3,
            }],
            "total_tokens": 100, "duration_ms": 1000,
        }))
        .unwrap(),
    )
    .unwrap();

    grade_cmd(&cwd, &skill_dir, None).assert().success();

    let response: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(
            cond_dir
                .join("judge-responses")
                .join("__skill_invoked.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(response["passed"], json!(true), "{response}");
    assert_eq!(response["via"], json!("staged_read"), "{response}");
    assert_eq!(response["grader"], json!("transcript_check"), "{response}");
    assert!(
        response["evidence"]
            .as_str()
            .unwrap()
            .contains("transcript ordinal 3"),
        "{response}"
    );
    let tasks: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(iteration_dir.join("judge-tasks.json")).unwrap())
            .unwrap();
    assert!(
        tasks["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|task| task["is_meta"] != json!(true)),
        "a code-checked read needs no meta judge task: {tasks}"
    );

    grade_cmd(&cwd, &skill_dir, None)
        .arg("--finalize")
        .assert()
        .success();
    let grading: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(cond_dir.join("grading.json")).unwrap()).unwrap();
    assert_eq!(grading["meta_results"][0]["via"], json!("staged_read"));
    assert_eq!(grading["meta_results"][0]["passed"], json!(true));
    assert_eq!(grading["meta_summary"]["skill_invoked"], json!(true));
}
