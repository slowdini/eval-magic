//! `run --neutral-prompt`: the dispatch prompt omits the eval framing, the
//! overlay list and the staged-identifier sentences, and every skill under test
//! is staged under its real name.

use crate::helpers::*;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

const FRAMING: &str = "skill evaluation framework";

fn add_skill(skill_dir: &Path, name: &str) {
    let root = skill_dir.join(name);
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {name} description\n---\n\n{name} body\n"),
    )
    .unwrap();
}

/// One eval that overlays `TASK.md`, so the overlay list has something to omit.
fn overlay_evals() -> String {
    json!({
        "skill_name": "mr-review",
        "evals": [{
            "id": "e1",
            "prompt": "review this MR",
            "expected_output": "a review",
            "files": ["TASK.md"]
        }]
    })
    .to_string()
}

/// Prepared fixture: `mr-review` (the subject), `helper-skill` (a sibling) and
/// the `TASK.md` overlay the eval names.
fn prepare(root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let (skill_dir, cwd) = setup(root, &overlay_evals());
    fs::write(skill_dir.join("mr-review/evals/TASK.md"), "task\n").unwrap();
    add_skill(&skill_dir, "helper-skill");
    (skill_dir, cwd)
}

fn run_new_skill(cwd: &Path, skill_dir: &Path, extra: &[&str]) {
    skill_eval()
        .current_dir(cwd)
        .args(["run", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "claude-code",
            "--no-guard",
        ])
        .args(extra)
        .assert()
        .success();
}

fn task_for<'a>(dispatch: &'a Value, condition: &str) -> &'a Value {
    dispatch["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["condition"] == condition)
        .unwrap_or_else(|| panic!("no task for condition {condition}"))
}

fn prompt_for(cwd: &Path, condition: &str) -> String {
    let dispatch = read_json(&iteration_dir(cwd).join("dispatch.json"));
    let task = task_for(&dispatch, condition);
    read_str(&resolve_task_path(cwd, &task["dispatch_prompt_path"]))
}

#[test]
fn neutral_prompt_stages_the_subject_under_its_real_name_and_trims_both_prompts() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = prepare(tmp.path());

    let output = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "claude-code",
            "--no-guard",
            "--neutral-prompt",
        ])
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&output.get_output().stdout).into_owned();
    assert!(
        stdout.contains("  prompt: neutral (--neutral-prompt) — "),
        "the run plan should announce the neutral prompt:\n{stdout}"
    );

    let treatment_skills = cli_env_dir(&cwd, "g1", "with_skill").join(".claude/skills");
    assert_eq!(
        staged_entries(&treatment_skills),
        ["helper-skill", "mr-review"]
    );
    assert!(
        !cli_env_dir(&cwd, "g1", "without_skill")
            .join(".claude/skills/mr-review")
            .exists()
    );

    let treatment = prompt_for(&cwd, "with_skill");
    let control = prompt_for(&cwd, "without_skill");
    assert!(treatment.contains("- mr-review:"), "{treatment}");
    assert!(!control.contains("- mr-review:"), "{control}");
    for (arm, prompt) in [("with_skill", &treatment), ("without_skill", &control)] {
        for omitted in [
            FRAMING,
            "Codebase overlay files",
            "registered under the identifier",
            "read the skill from",
            "No skill is loaded",
            "slow-powers-eval-",
        ] {
            assert!(
                !prompt.contains(omitted),
                "{arm} prompt still has {omitted:?}:\n{prompt}"
            );
        }
    }

    let iteration = iteration_dir(&cwd);
    let conditions = read_json(&iteration.join("conditions.json"));
    assert_eq!(conditions["neutral_prompt"], true);
    let with_skill = conditions["conditions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|condition| condition["name"] == "with_skill")
        .unwrap();
    assert_eq!(with_skill["staged_skill_slug"], "mr-review");

    let manifest = read_json(&treatment_skills.join(STAGED_MANIFEST));
    let created: Vec<&str> = manifest["created_entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    assert!(created.contains(&"mr-review"), "{created:?}");

    // The overlay list leaves the prompt, but the files are still recorded and
    // still placed in the environment.
    let dispatch = read_json(&iteration.join("dispatch.json"));
    assert_eq!(
        task_for(&dispatch, "with_skill")["files"],
        json!(["TASK.md"])
    );
    assert_eq!(
        read_str(&cli_env_dir(&cwd, "g1", "with_skill").join("TASK.md")),
        "task\n"
    );
}

#[test]
fn a_run_without_the_flag_keeps_the_framing_and_records_nothing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = prepare(tmp.path());

    run_new_skill(&cwd, &skill_dir, &[]);

    let treatment = prompt_for(&cwd, "with_skill");
    assert!(treatment.contains(FRAMING), "{treatment}");
    assert!(
        treatment.contains("Codebase overlay files:\n  - TASK.md"),
        "{treatment}"
    );
    assert!(
        treatment.contains("registered under the identifier"),
        "{treatment}"
    );
    assert_eq!(
        env_staged_entries(&cwd),
        [
            "helper-skill".to_string(),
            cli_staged_slug(&cwd, "claude-code", "with_skill", "mr-review"),
        ]
    );
    let conditions = read_json(&iteration_dir(&cwd).join("conditions.json"));
    assert!(conditions.get("neutral_prompt").is_none(), "{conditions}");
}

#[test]
fn neutral_prompt_conflicts_with_stage_name() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = prepare(tmp.path());

    let output = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "new-skill",
            "--harness",
            "claude-code",
            "--no-guard",
            "--neutral-prompt",
            "--stage-name",
            "x",
        ])
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&output.get_output().stderr).into_owned();
    assert!(stderr.contains("--neutral-prompt"), "{stderr}");
    assert!(stderr.contains("--stage-name"), "{stderr}");
}

#[test]
fn neutral_prompt_in_revision_mode_stages_the_real_name_in_both_envs() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), &overlay_evals());
    fs::write(skill_dir.join("mr-review/evals/TASK.md"), "task\n").unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["snapshot", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--label", "baseline"])
        .assert()
        .success();
    fs::write(
        skill_dir.join("mr-review/SKILL.md"),
        "---\nname: mr-review\ndescription: review merge requests\n---\n\nNEW BODY\n",
    )
    .unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--mode",
            "revision",
            "--harness",
            "claude-code",
            "--no-guard",
            "--neutral-prompt",
        ])
        .assert()
        .success();

    for condition in ["old_skill", "new_skill"] {
        let skills = cli_env_dir(&cwd, "g1", condition).join(".claude/skills");
        assert_eq!(staged_entries(&skills), ["mr-review"], "{condition}");
        let staged = read_str(&skills.join("mr-review/SKILL.md"));
        if condition == "old_skill" {
            assert!(staged.contains("body"), "{staged}");
            assert!(!staged.contains("NEW BODY"), "{staged}");
        } else {
            assert!(staged.contains("NEW BODY"), "{staged}");
        }
        let prompt = prompt_for(&cwd, condition);
        assert!(
            !prompt.contains("registered under the identifier"),
            "{condition}: {prompt}"
        );
    }
}

#[test]
fn a_list_treatment_stages_every_member_under_its_own_name() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = json!({
        "skill_name": ["mr-review", "supporting-skill"],
        "evals": [{
            "id": "e1",
            "prompt": "review this MR",
            "expected_output": "a review"
        }]
    });
    let (skill_dir, cwd) = setup(tmp.path(), &evals.to_string());
    add_skill(&skill_dir, "supporting-skill");
    add_skill(&skill_dir, "ambient-skill");

    run_new_skill(&cwd, &skill_dir, &["--neutral-prompt"]);

    assert_eq!(
        env_staged_entries(&cwd),
        ["ambient-skill", "mr-review", "supporting-skill"]
    );
    assert_eq!(
        staged_entries(&cli_env_dir(&cwd, "g1", "without_skill").join(".claude/skills")),
        ["ambient-skill"]
    );
    let treatment = prompt_for(&cwd, "with_skill");
    assert!(treatment.contains("- mr-review:"), "{treatment}");
    assert!(treatment.contains("- supporting-skill:"), "{treatment}");
    assert!(
        !treatment.contains("registered under the identifier"),
        "{treatment}"
    );
}
