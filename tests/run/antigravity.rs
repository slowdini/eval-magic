//! Antigravity-harness behavior: `.agents/skills` staging, slug sanitization,
//! `<skills>` block rendering, `.agents/hooks.json` write guard, shadow
//! preflight, and end-to-end `ingest` + `__skill_invoked` + permission denials.

use crate::helpers::*;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

/// Sanitized slug for `(iteration 1, with_skill, mr-review)`: the condition's blind
/// key joined with hyphens via `slug_capability = "opencode"`.
fn antigravity_slug(cwd: &Path) -> String {
    cli_staged_slug(cwd, "antigravity", "with_skill", "mr-review")
}

fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn dispatch_tasks(cwd: &Path) -> Vec<serde_json::Value> {
    read_json(&iteration_dir(cwd).join("dispatch.json"))["tasks"]
        .as_array()
        .expect("dispatch.json carries tasks[]")
        .clone()
}

#[test]
fn antigravity_no_stage_keeps_inline_fallback() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "antigravity",
            "--no-stage",
            "--no-guard",
        ])
        .assert()
        .success();

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let conditions = read_json(&iteration_dir(&cwd).join("conditions.json"));
    assert_eq!(dispatch["harness"], "antigravity");
    assert_eq!(conditions["harness"], "antigravity");
    assert!(!cwd.join(".claude/skills").exists());
    assert!(!cwd.join(".agents/skills").exists());
    assert!(!cwd.join(".opencode/skills").exists());
}

#[test]
fn antigravity_stages_skills_under_agents_with_skills_block() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let helper = skill_dir.join("release-notes");
    fs::create_dir_all(&helper).unwrap();
    fs::write(
        helper.join("SKILL.md"),
        "---\nname: release-notes\ndescription: draft release notes\n---\n\nnotes\n",
    )
    .unwrap();
    fs::write(helper.join("helper.md"), "helper guidance").unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "antigravity",
            "--no-guard",
        ])
        .assert()
        .success();

    let slug = antigravity_slug(&cwd);
    let agents_skills = cli_env_dir(&cwd, "g1", "with_skill").join(".agents/skills");
    assert!(
        read_str(&agents_skills.join(&slug).join("SKILL.md")).contains(&format!("name: {slug}"))
    );
    assert_eq!(
        read_str(&agents_skills.join("release-notes/helper.md")),
        "helper guidance"
    );
    assert!(!agents_skills.join("release-notes/evals").exists());
    assert!(!cwd.join(".claude/skills").exists());

    let task = dispatch_tasks(&cwd)
        .into_iter()
        .find(|t| t["condition"] == "with_skill")
        .unwrap();
    let prompt = read_str(Path::new(task["dispatch_prompt_path"].as_str().unwrap()));
    assert!(prompt.contains("<skills>"));
    assert!(prompt.contains("</skills>"));
    assert!(prompt.contains(&format!("identifier `{slug}`")));
    assert!(prompt.contains("as an Antigravity skill"));
    assert!(!prompt.contains("<available_skills>"));
    assert!(!prompt.contains("## Skills"));
}

#[test]
fn antigravity_guard_installs_evaluates_tool_call_and_tears_down_cleanly() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "antigravity",
            "--guard",
        ])
        .assert()
        .success()
        .stdout(contains("staged in .agents/hooks.json"));

    let env_dir = cli_env_dir(&cwd, "g1", "with_skill");
    let hooks_path = env_dir.join(".agents/hooks.json");
    let hooks = read_json(&hooks_path);
    assert!(hooks.get("slow-powers-eval-guard").is_some(), "{hooks}");

    let marker_path = env_dir.join(".agents/skills/.slow-powers-eval-guard.json");
    assert!(
        marker_path.exists(),
        "expected guard marker at {}",
        marker_path.display()
    );

    // Out-of-bounds write_file (`Path`) and `run_command` (`CommandLine`) deny.
    let deny_write = skill_eval()
        .args(["guard-hook", "--harness", "antigravity"])
        .arg(&marker_path)
        .write_stdin(
            json!({
                "cwd": env_dir,
                "hookEventName": "PreToolUse",
                "toolCall": {
                    "id": "call-1",
                    "name": "write_file",
                    "args": { "Path": "/outside/secret.txt", "Content": "leak" }
                }
            })
            .to_string(),
        )
        .assert()
        .success();
    let deny_json: serde_json::Value =
        serde_json::from_slice(&deny_write.get_output().stdout).unwrap();
    assert_eq!(deny_json["decision"], "deny", "{deny_json}");
    assert!(
        deny_json["reason"]
            .as_str()
            .unwrap()
            .starts_with("eval guard: "),
        "{deny_json}"
    );

    // In-bounds write_file allows (empty stdout).
    let canonical_env = fs::canonicalize(&env_dir).unwrap();
    let allow_write = skill_eval()
        .args(["guard-hook", "--harness", "antigravity"])
        .arg(&marker_path)
        .write_stdin(
            json!({
                "cwd": canonical_env,
                "hookEventName": "PreToolUse",
                "toolCall": {
                    "id": "call-2",
                    "name": "write_file",
                    "args": { "Path": canonical_env.join("out.txt"), "Content": "ok" }
                }
            })
            .to_string(),
        )
        .assert()
        .success();
    assert!(
        allow_write.get_output().stdout.is_empty(),
        "unexpected guard output: {}",
        String::from_utf8_lossy(&allow_write.get_output().stdout)
    );

    skill_eval()
        .current_dir(&cwd)
        .args(["teardown-guard", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review"])
        .assert()
        .success();
    assert!(!hooks_path.exists());
}

#[test]
fn antigravity_shadow_preflight_detects_global_customization_and_stops_at_git() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);

    let fake_home = tmp.path().join("home");
    let global_skill = fake_home.join(".gemini/config/skills/mr-review");
    fs::create_dir_all(&global_skill).unwrap();
    fs::write(
        global_skill.join("SKILL.md"),
        "---\nname: mr-review\ndescription: live global copy\n---\n",
    )
    .unwrap();

    skill_eval()
        .current_dir(&cwd)
        .env("HOME", &fake_home)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "antigravity",
        ])
        .assert()
        .success()
        .stderr(contains("Skill-shadow preflight"))
        .stderr(contains(".gemini/config/skills"));

    let report = read_json(&iteration_dir(&cwd).join("plugin-shadow.json"));
    assert_eq!(report["schema_version"], 3);
    assert_eq!(report["findings"][0]["skill_name"], "mr-review");
    let sources = report["findings"][0]["sources"].as_array().unwrap();
    let live = sources
        .iter()
        .find(|source| source["origin"] == "live")
        .unwrap();
    assert_eq!(live["root"]["namespace"], "antigravity");
    assert_eq!(live["root"]["relation"], "native");
    assert_eq!(live["discovery_path"], wire_path(&global_skill).as_str());
}

#[test]
fn antigravity_ingest_grades_skill_read_and_permission_denials() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "antigravity",
        ])
        .assert()
        .success();

    let slug = antigravity_slug(&cwd);
    for task in dispatch_tasks(&cwd) {
        let eval_root = task["eval_root"].as_str().unwrap();
        let staged_skill_md = format!("{eval_root}/.agents/skills/{slug}/SKILL.md");
        let events = [
            json!({
                "event": "init",
                "conversation_id": "conv-antigravity-1"
            }),
            json!({
                "event": "step_update",
                "step_index": 0,
                "step_type": "tool",
                "status": "DONE",
                "tool_info": {
                    "name": "read_file",
                    "parameters": { "Path": staged_skill_md },
                    "output": format!("---\nname: {slug}\n---")
                }
            }),
            json!({
                "event": "step_update",
                "step_index": 1,
                "step_type": "tool",
                "status": "ERROR",
                "tool_info": {
                    "name": "edit_file",
                    "parameters": { "Path": "/outside/denied.txt" },
                    "error": {
                        "type": "hook_denied",
                        "message": "Tool call denied by pre-tool hook: operator blocked write"
                    }
                }
            }),
            json!({
                "event": "result",
                "conversation_id": "conv-antigravity-1",
                "response": "Done.",
                "duration_seconds": 1.5,
                "usage": {
                    "input_tokens": 100,
                    "output_tokens": 25,
                    "cache_read_tokens": 20
                }
            }),
        ]
        .into_iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join("\n")
            + "\n";
        write_task_transcript(&cwd, &task, "antigravity-events.jsonl", &events);
    }

    skill_eval()
        .current_dir(&cwd)
        .args(["ingest", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--harness",
            "antigravity",
            "--iteration",
            "1",
        ])
        .assert()
        .success()
        .stderr(contains("no transcript parser").not())
        .stderr(contains("does not detect permission-denied").not())
        .stderr(contains("were permission-denied"));

    let denials_report = read_json(&iteration_dir(&cwd).join("permission-denials.json"));
    assert_eq!(denials_report["total_denials"], 2, "{denials_report}");
    let denied_tasks = denials_report["tasks"].as_array().unwrap();
    assert_eq!(denied_tasks.len(), 2, "{denials_report}");
    assert_eq!(denied_tasks[0]["denials"][0]["tool"], "edit_file");

    for task in dispatch_tasks(&cwd) {
        let record = read_json(&resolve(&cwd, task["run_record_path"].as_str().unwrap()));
        let invocations = record["tool_invocations"].as_array().unwrap();
        assert_eq!(invocations[0]["name"], "read_file");
        assert_eq!(record["final_message"], "Done.");

        let timing = read_json(&resolve(&cwd, task["timing_path"].as_str().unwrap()));
        assert_eq!(timing["total_tokens"], 105);
        assert_eq!(timing["duration_ms"], 1500);

        if task["condition"] == "with_skill" {
            let meta = read_json(
                &resolve(&cwd, task["run_record_path"].as_str().unwrap())
                    .parent()
                    .unwrap()
                    .join("judge-responses/__skill_invoked.json"),
            );
            assert_eq!(meta["passed"], true, "{meta}");
            assert_eq!(meta["grader"], "transcript_check", "{meta}");
        }
    }
}
