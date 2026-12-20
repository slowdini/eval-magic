//! `run --bootstrap-scope`: `all` (the default) inlines the `--bootstrap` file into every
//! condition; `treatment` inlines it only where the treatment skill set is loaded, so a
//! skill-free arm reads as a run without `--bootstrap` would build it.

use crate::helpers::*;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

const BOOTSTRAP: &str = "# Plugin bootstrap\n\nPLUGIN-SESSION-START\n\n* **`helper-skill`**\n  * *Trigger:* when helping.\n";

fn add_skill(skill_dir: &Path, name: &str) {
    let root = skill_dir.join(name);
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {name} description\n---\n\n{name} body\n"),
    )
    .unwrap();
}

fn one_eval(skill_name: Value) -> String {
    json!({
        "skill_name": skill_name,
        "evals": [{ "id": "e1", "prompt": "review this MR", "expected_output": "a review" }]
    })
    .to_string()
}

/// `mr-review` plus an ambient `helper-skill`, and the bootstrap file; returns
/// `(skill_dir, cwd, bootstrap)`.
fn prepare(root: &Path, skill_name: Value) -> (PathBuf, PathBuf, PathBuf) {
    let (skill_dir, cwd) = setup(root, &one_eval(skill_name));
    add_skill(&skill_dir, "helper-skill");
    let bootstrap = root.join("bootstrap.md");
    fs::write(&bootstrap, BOOTSTRAP).unwrap();
    (skill_dir, cwd, bootstrap)
}

fn run(cwd: &Path, skill_dir: &Path, extra: &[&str]) -> assert_cmd::assert::Assert {
    skill_eval()
        .current_dir(cwd)
        .args(["run", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--harness",
            "claude-code",
            "--no-guard",
        ])
        .args(extra)
        .assert()
}

fn prompt_for(cwd: &Path, condition: &str) -> String {
    let dispatch = read_json(&iteration_dir(cwd).join("dispatch.json"));
    let task = dispatch["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["condition"] == condition)
        .unwrap_or_else(|| panic!("no task for condition {condition}"))
        .clone();
    read_str(&resolve_task_path(cwd, &task["dispatch_prompt_path"]))
}

fn conditions(cwd: &Path) -> Value {
    read_json(&iteration_dir(cwd).join("conditions.json"))
}

#[test]
fn treatment_scope_withholds_the_bootstrap_from_the_skill_free_arm() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, bootstrap) = prepare(tmp.path(), json!("mr-review"));

    let output = run(
        &cwd,
        &skill_dir,
        &[
            "--bootstrap",
            bootstrap.to_str().unwrap(),
            "--bootstrap-scope",
            "treatment",
        ],
    )
    .success();
    let stdout = String::from_utf8_lossy(&output.get_output().stdout).into_owned();
    assert!(
        stdout.contains("  bootstrap: treatment arms only (--bootstrap-scope treatment)"),
        "the run plan should announce the scope:\n{stdout}"
    );

    let treatment = prompt_for(&cwd, "with_skill");
    assert!(
        treatment.starts_with("<session-start-context>"),
        "{treatment}"
    );
    assert!(treatment.contains("PLUGIN-SESSION-START"), "{treatment}");

    let control = prompt_for(&cwd, "without_skill");
    assert!(!control.contains("<session-start-context>"), "{control}");
    assert!(!control.contains("PLUGIN-SESSION-START"), "{control}");
    assert!(!control.contains("loaded at session start"), "{control}");

    assert_eq!(conditions(&cwd)["bootstrap_scope"], "treatment");
}

#[test]
fn default_scope_reaches_both_arms_and_is_recorded_as_all() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, bootstrap) = prepare(tmp.path(), json!("mr-review"));

    let output = run(
        &cwd,
        &skill_dir,
        &["--bootstrap", bootstrap.to_str().unwrap()],
    )
    .success();
    let stdout = String::from_utf8_lossy(&output.get_output().stdout).into_owned();
    assert!(!stdout.contains("bootstrap:"), "{stdout}");

    for condition in ["with_skill", "without_skill"] {
        let prompt = prompt_for(&cwd, condition);
        assert!(
            prompt.starts_with(&format!(
                "<session-start-context>\n{}</session-start-context>",
                BOOTSTRAP
            )),
            "{prompt}"
        );
        assert!(
            prompt.contains("PLUGIN-SESSION-START"),
            "{condition}: {prompt}"
        );
    }
    assert_eq!(conditions(&cwd)["bootstrap_scope"], "all");
}

#[test]
fn a_run_without_a_bootstrap_records_no_scope() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, _bootstrap) = prepare(tmp.path(), json!("mr-review"));

    run(&cwd, &skill_dir, &[]).success();

    let conditions = conditions(&cwd);
    assert!(conditions.get("bootstrap_scope").is_none(), "{conditions}");
}

#[test]
fn bootstrap_scope_requires_a_bootstrap() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, _bootstrap) = prepare(tmp.path(), json!("mr-review"));

    let output = run(&cwd, &skill_dir, &["--bootstrap-scope", "treatment"]).failure();
    let stderr = String::from_utf8_lossy(&output.get_output().stderr).into_owned();
    assert!(stderr.contains("--bootstrap"), "{stderr}");
}

#[test]
fn treatment_scope_reaches_both_arms_in_revision_mode() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, bootstrap) = prepare(tmp.path(), json!("mr-review"));
    skill_eval()
        .current_dir(&cwd)
        .args(["snapshot", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--label", "baseline"])
        .assert()
        .success();

    run(
        &cwd,
        &skill_dir,
        &[
            "--mode",
            "revision",
            "--bootstrap",
            bootstrap.to_str().unwrap(),
            "--bootstrap-scope",
            "treatment",
        ],
    )
    .success();

    for condition in ["old_skill", "new_skill"] {
        let prompt = prompt_for(&cwd, condition);
        assert!(
            prompt.starts_with(&format!(
                "<session-start-context>\n{}</session-start-context>",
                BOOTSTRAP
            )),
            "{prompt}"
        );
        assert!(
            prompt.contains("PLUGIN-SESSION-START"),
            "{condition}: {prompt}"
        );
    }
}

#[test]
fn treatment_scope_with_a_list_treatment_and_a_neutral_prompt() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, bootstrap) = prepare(tmp.path(), json!(["mr-review", "supporting-skill"]));
    add_skill(&skill_dir, "supporting-skill");

    run(
        &cwd,
        &skill_dir,
        &[
            "--neutral-prompt",
            "--bootstrap",
            bootstrap.to_str().unwrap(),
            "--bootstrap-scope",
            "treatment",
        ],
    )
    .success();

    let treatment = prompt_for(&cwd, "with_skill");
    assert!(
        treatment.starts_with("<session-start-context>\n# Plugin bootstrap"),
        "{treatment}"
    );
    let control = prompt_for(&cwd, "without_skill");
    assert!(!control.contains("<session-start-context>"), "{control}");
    assert!(!control.contains("PLUGIN-SESSION-START"), "{control}");
}

#[test]
fn treatment_scope_with_no_stage_reaches_only_the_inlined_treatment() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, bootstrap) = prepare(tmp.path(), json!("mr-review"));

    run(
        &cwd,
        &skill_dir,
        &[
            "--no-stage",
            "--bootstrap",
            bootstrap.to_str().unwrap(),
            "--bootstrap-scope",
            "treatment",
        ],
    )
    .success();

    let treatment = prompt_for(&cwd, "with_skill");
    assert!(treatment.contains("PLUGIN-SESSION-START"), "{treatment}");
    assert!(
        treatment.contains("<skill name=\"mr-review\">"),
        "{treatment}"
    );
    let control = prompt_for(&cwd, "without_skill");
    assert!(!control.contains("<session-start-context>"), "{control}");
    assert!(control.contains("No skill is loaded"), "{control}");
}

#[test]
fn bootstrap_keeps_the_authors_plugin_name_without_inventing_one() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skills, cwd, bootstrap) = prepare(tmp.path(), json!("mr-review"));
    fs::write(&bootstrap, "Use slow-powers here.").unwrap();
    run(&cwd, &skills, &["--bootstrap", bootstrap.to_str().unwrap()]).success();
    for arm in ["with_skill", "without_skill"] {
        let prompt = prompt_for(&cwd, arm);
        assert!(
            prompt.starts_with(
                "<session-start-context>\nUse slow-powers here.\n</session-start-context>"
            ),
            "{prompt}"
        );
    }
}
