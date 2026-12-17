//! `--evals-dir`: a suite that lives outside every skill, such as a whole-plugin suite at
//! `evals/plugin/` beside a `skills/` directory. The suite's `skill_name` is the whole treatment,
//! no member owns it, and the suite names the workspace, the records and the reports.

use crate::helpers::*;
use eval_magic::core::layout;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

mod baseline;
mod calibration;
mod pipeline;
mod validate;

/// A plugin checkout: `skills/{alpha,beta,ambient}`, a suite at `evals/plugin` outside the
/// skills, a codebase and a `work` cwd. `alpha` keeps a per-skill suite of its own, which a
/// plugin-level run must neither read nor stage.
pub(super) struct Plugin {
    pub skills: PathBuf,
    pub suite: PathBuf,
    pub cwd: PathBuf,
}

pub(super) fn plugin(root: &Path, skill_name: Value) -> Plugin {
    let skills = root.join("skills");
    for name in ["alpha", "beta", "ambient"] {
        let dir = skills.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name} description\n---\n\n{name} body\n"),
        )
        .unwrap();
    }
    let alpha_evals = skills.join("alpha/evals");
    fs::create_dir_all(&alpha_evals).unwrap();
    fs::write(
        alpha_evals.join("evals.json"),
        json!({
            "skill_name": "alpha",
            "evals": [{ "id": "alpha-only", "prompt": "p", "expected_output": "o" }]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(alpha_evals.join("fixture.txt"), "from alpha's own suite\n").unwrap();

    let codebase = root.join("codebase");
    fs::create_dir_all(&codebase).unwrap();
    fs::write(codebase.join("README.md"), "# Test codebase\n").unwrap();

    let suite = root.join("evals").join("plugin");
    fs::create_dir_all(suite.join("calibration")).unwrap();
    fs::write(suite.join("fixture.txt"), "from the plugin suite\n").unwrap();
    fs::write(suite.join("calibration/held-out.json"), "{}").unwrap();
    write_suite(
        &suite,
        &json!({
            "skill_name": skill_name,
            "codebase": { "path": codebase.to_string_lossy() },
            "evals": [{
                "id": "e1",
                "prompt": "use the plugin",
                "expected_output": "the plugin was used",
                "files": ["fixture.txt"]
            }]
        }),
    );

    let cwd = root.join("work");
    fs::create_dir_all(&cwd).unwrap();
    Plugin { skills, suite, cwd }
}

pub(super) fn write_suite(suite: &Path, config: &Value) {
    fs::write(
        suite.join("evals.json"),
        serde_json::to_string_pretty(config).unwrap(),
    )
    .unwrap();
}

/// `eval-magic <command> --skill-dir <skills> --evals-dir ../evals/plugin <extra>`, from the
/// `work` cwd. The relative suite path is deliberate: the run has to absolutize it.
pub(super) fn suite_command(plugin: &Plugin, command: &str, extra: &[&str]) -> assert_cmd::Command {
    let mut cmd = skill_eval();
    cmd.current_dir(&plugin.cwd)
        .arg(command)
        .arg("--skill-dir")
        .arg(&plugin.skills)
        .args(["--evals-dir", "../evals/plugin"])
        .args(extra);
    cmd
}

pub(super) fn run_suite(plugin: &Plugin, extra: &[&str]) -> assert_cmd::assert::Assert {
    suite_command(plugin, "run", &[&["--no-guard"], extra].concat())
        .assert()
        .success()
}

/// The one workspace namespace under the test's eval home.
pub(super) fn namespace(cwd: &Path) -> PathBuf {
    let mut names = fs::read_dir(cwd.join(".eval-magic"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names.len(), 1, "one namespace: {names:?}");
    cwd.join(".eval-magic").join(&names[0])
}

pub(super) fn suite_iteration(cwd: &Path) -> PathBuf {
    namespace(cwd).join("iteration-1")
}

fn env(cwd: &Path, condition: &str) -> PathBuf {
    layout::env_dir(&suite_iteration(cwd), "g1", condition, None)
}

fn staged(cwd: &Path, condition: &str) -> Vec<String> {
    staged_entries(&env(cwd, condition).join(".claude/skills"))
}

fn prompt(cwd: &Path, condition: &str) -> String {
    let dispatch = read_json(&suite_iteration(cwd).join("dispatch.json"));
    let task = dispatch["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["condition"] == condition)
        .unwrap_or_else(|| panic!("no task for condition {condition}"))
        .clone();
    read_str(&resolve_task_path(cwd, &task["dispatch_prompt_path"]))
}

#[test]
fn a_multi_skill_suite_outside_the_skills_runs_from_its_evals_dir() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "beta"]));
    let suite = resolved(&plugin.suite);

    let assert = run_suite(&plugin, &[]);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();

    // The suite, not a skill, names the namespace and the plan.
    let namespace = namespace(&plugin.cwd);
    let name = namespace
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(name.starts_with("plugin-"), "{name}");
    assert!(
        stdout.contains("Preparing plugin iteration-1 (new-skill)"),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("eval suite: {}", wire_path(&suite))),
        "{stdout}"
    );
    // Every printed follow-up re-selects the same suite, and none names an owner.
    assert!(
        stdout.contains(&format!("--evals-dir {}", wire_path(&suite))),
        "{stdout}"
    );
    assert!(!stdout.contains("--skill "), "{stdout}");

    let iteration = suite_iteration(&plugin.cwd);
    let conditions = read_json(&iteration.join("conditions.json"));
    let source = &conditions["skill_source"];
    assert_eq!(source["suite"]["name"], "plugin");
    assert_eq!(source["suite"]["resolved_path"], wire_path(&suite));
    assert!(source.get("eval_owner").is_none(), "{source}");
    assert_eq!(
        source["skills"]
            .as_array()
            .unwrap()
            .iter()
            .map(|skill| skill["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["alpha", "beta"]
    );
    assert_eq!(source["siblings"], json!(["ambient"]));
    let treatment = &conditions["conditions"][0];
    assert_eq!(treatment["skills"].as_array().unwrap().len(), 2);
    assert!(treatment["skill_path"].is_null(), "{treatment}");

    let dispatch = read_json(&iteration.join("dispatch.json"));
    assert_eq!(dispatch["skill_name"], json!(["alpha", "beta"]));

    // The treatment arm holds both members, the control only the ambient skill.
    let with_skill = staged(&plugin.cwd, "with_skill");
    assert_eq!(with_skill.len(), 3, "{with_skill:?}");
    assert!(with_skill.contains(&"ambient".to_string()));
    for member in ["alpha", "beta"] {
        let slug = with_skill
            .iter()
            .find(|entry| entry.ends_with(&format!("__{member}")))
            .unwrap_or_else(|| panic!("{member} staged: {with_skill:?}"));
        // A skill's own evals/ is never staged.
        assert!(
            !env(&plugin.cwd, "with_skill")
                .join(".claude/skills")
                .join(slug)
                .join("evals")
                .exists()
        );
    }
    assert_eq!(staged(&plugin.cwd, "without_skill"), ["ambient"]);

    // Overlays come from the suite, never from a member's own evals/.
    for condition in ["with_skill", "without_skill"] {
        assert_eq!(
            read_str(&env(&plugin.cwd, condition).join("fixture.txt")),
            "from the plugin suite\n"
        );
    }

    // The iteration freezes the suite, without the fixtures a calibration judge is measured by.
    assert!(iteration.join(".suite/evals.json").is_file());
    assert!(iteration.join(".suite/fixture.txt").is_file());
    assert!(!iteration.join(".suite/calibration").exists());

    let runbook = read_str(&iteration.join("RUNBOOK.md"));
    assert!(runbook.contains("# Eval run — plugin"), "{runbook}");
    assert!(
        runbook.contains("- **Eval suite:** plugin — treatment: alpha, beta"),
        "{runbook}"
    );
    assert!(
        runbook.contains(&format!("--evals-dir {}", wire_path(&suite))),
        "{runbook}"
    );
    assert!(!runbook.contains("--skill "), "{runbook}");

    // Nothing was written under the skills.
    assert!(!plugin.cwd.join(".eval-magic/alpha").exists());
}

#[test]
fn a_scalar_suite_runs_its_one_skill_without_making_it_the_owner() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!("beta"));

    run_suite(&plugin, &[]);

    let iteration = suite_iteration(&plugin.cwd);
    let conditions = read_json(&iteration.join("conditions.json"));
    let source = &conditions["skill_source"];
    assert_eq!(source["suite"]["name"], "plugin");
    assert!(source.get("eval_owner").is_none(), "{source}");
    assert!(source.get("skills").is_none(), "{source}");
    assert_eq!(
        source["resolved_path"],
        wire_path(&resolved(&plugin.skills.join("beta")))
    );
    assert_eq!(source["siblings"], json!(["alpha", "ambient"]));
    assert!(
        conditions["conditions"][0]["skill_path"]
            .as_str()
            .unwrap()
            .ends_with(".skills/beta/SKILL.md")
    );
    assert_eq!(
        read_json(&iteration.join("dispatch.json"))["skill_name"],
        "beta"
    );

    let with_skill = staged(&plugin.cwd, "with_skill");
    assert_eq!(with_skill.len(), 3, "{with_skill:?}");
    assert!(with_skill.iter().any(|entry| entry.ends_with("__beta")));
    assert!(with_skill.contains(&"alpha".to_string()));
    assert_eq!(staged(&plugin.cwd, "without_skill"), ["alpha", "ambient"]);
    assert!(prompt(&plugin.cwd, "with_skill").contains("The `beta` skill is registered"));
}

/// The command line a whole-plugin eval runs: the bootstrap reaches only the arm that loads the
/// plugin, and the control is a session with no plugin at all.
#[test]
fn a_whole_plugin_run_keeps_the_bootstrap_out_of_the_control() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "beta"]));
    fs::write(
        tmp.path().join("bootstrap.md"),
        "The plugin's session-start guidance.\n",
    )
    .unwrap();

    run_suite(
        &plugin,
        &[
            "--bootstrap",
            "../bootstrap.md",
            "--bootstrap-scope",
            "treatment",
            "--neutral-prompt",
        ],
    );

    assert!(prompt(&plugin.cwd, "with_skill").contains("The plugin's session-start guidance."));
    let control = prompt(&plugin.cwd, "without_skill");
    assert!(!control.contains("session-start-context"), "{control}");
    assert!(!control.contains("plugin's session-start"), "{control}");
    let conditions = read_json(&suite_iteration(&plugin.cwd).join("conditions.json"));
    assert_eq!(conditions["bootstrap_scope"], "treatment");
    assert_eq!(conditions["neutral_prompt"], true);
}

#[test]
fn setup_commands_see_the_suite_as_the_evals_directory() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "beta"]));
    let mut config = read_json(&plugin.suite.join("evals.json"));
    config["evals"][0]["baseline_check"] = json!({
        "command": fixture(&["--echo-env", "EVAL_MAGIC_EVALS_DIR", "--write", "evals-dir.txt"])
    });
    write_suite(&plugin.suite, &config);

    run_suite(&plugin, &[]);

    for condition in ["with_skill", "without_skill"] {
        let seen = read_str(&env(&plugin.cwd, condition).join("evals-dir.txt"));
        assert_eq!(resolved(Path::new(seen.trim())), resolved(&plugin.suite));
    }
}

/// A revision of the whole plugin: `snapshot` captures every member the suite names, and the
/// revision run stages the snapshot in one arm and the working tree in the other.
#[test]
fn a_suite_snapshot_feeds_a_revision_run() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "beta"]));

    suite_command(&plugin, "snapshot", &[])
        .assert()
        .success()
        .stdout(contains("Snapshotted plugin"));
    let snapshot = namespace(&plugin.cwd).join("snapshots/baseline/skills");
    assert!(snapshot.join("alpha/SKILL.md").is_file());
    assert!(snapshot.join("beta/SKILL.md").is_file());
    assert!(!snapshot.join("ambient").exists());

    run_suite(&plugin, &["--mode", "revision"]);

    let conditions = read_json(&suite_iteration(&plugin.cwd).join("conditions.json"));
    for condition in conditions["conditions"].as_array().unwrap() {
        assert_eq!(
            condition["skills"].as_array().unwrap().len(),
            2,
            "{condition}"
        );
    }
}

#[test]
fn an_evals_dir_needs_a_skill_dir_and_excludes_a_skill() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "beta"]));

    skill_eval()
        .current_dir(&plugin.cwd)
        .args(["run", "--evals-dir", "../evals/plugin"])
        .assert()
        .failure()
        .stderr(contains("--skill-dir"));
    suite_command(&plugin, "run", &["--skill", "alpha"])
        .assert()
        .failure()
        .stderr(contains("--skill").and(contains("--evals-dir")));
}

/// A suite inside a skill that is not under its `evals/` would be staged with that skill, and
/// the agent could read every assertion. The run refuses before anything is written.
#[test]
fn a_suite_that_would_be_staged_with_a_skill_is_refused() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "beta"]));
    let inside = plugin.skills.join("ambient/plugin-suite");
    fs::create_dir_all(&inside).unwrap();
    fs::copy(plugin.suite.join("evals.json"), inside.join("evals.json")).unwrap();
    fs::copy(plugin.suite.join("fixture.txt"), inside.join("fixture.txt")).unwrap();

    skill_eval()
        .current_dir(&plugin.cwd)
        .args(["run", "--no-guard", "--skill-dir"])
        .arg(&plugin.skills)
        .arg("--evals-dir")
        .arg(&inside)
        .assert()
        .failure()
        .stderr(contains("ambient").and(contains("staged")));
    assert!(!plugin.cwd.join(".eval-magic").exists());
}

#[test]
fn teardown_prints_a_scoped_command_for_a_quoted_suite() {
    use eval_magic::sandbox::GUARD_MARKER;

    let tmp = tempfile::TempDir::new().unwrap();
    let root = resolved(tmp.path());
    let plugin = plugin(&root, json!(["alpha", "beta"]));
    let ws = root.join("week's runs");
    let descriptor = root.join("week's harness.toml");
    fs::write(
        &descriptor,
        r#"label = "opencode"
[dispatch]
exec_template = "definitely-missing-cli{mode_args} <dispatch_prompt_path>"
"#,
    )
    .unwrap();
    let target = ["--workspace-dir", ws.to_str().unwrap()];
    run_suite(
        &plugin,
        &[
            &target[..],
            &["--harness-file", descriptor.to_str().unwrap()],
        ]
        .concat(),
    );
    run_suite(&plugin, &target);

    let namespace = fs::read_dir(&ws)
        .unwrap()
        .map(Result::unwrap)
        .find(|entry| entry.file_name().to_string_lossy().starts_with("plugin-"))
        .unwrap()
        .path();
    let older = namespace.join("iteration-1");
    let latest = namespace.join("iteration-2");
    for iter in [&older, &latest] {
        fs::write(iter.join("benchmark.json"), "{}").unwrap();
    }
    let marker = layout::env_dir(&older, "g1", "with_skill", None)
        .join(".opencode/skills")
        .join(GUARD_MARKER);
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    fs::write(&marker, r#"{"active":true}"#).unwrap();
    let expect = format!(
        r#"After iteration-1 has stopped, run:
     eval-magic teardown --skill-dir {}/skills --evals-dir {}/evals/plugin --workspace-dir '{}/week'"'"'s runs' --harness-file '{}/week'"'"'s harness.toml' --iteration 1 --harness opencode
"#,
        root.display(),
        root.display(),
        root.display(),
        root.display()
    );
    suite_command(&plugin, "teardown", &target)
        .assert()
        .success()
        .stderr(contains(expect));

    let latest_conditions = fs::read(latest.join("conditions.json")).unwrap();
    skill_eval()
        .current_dir(&root)
        .args(["teardown", "--skill-dir"])
        .arg(&plugin.skills)
        .arg("--evals-dir")
        .arg(&plugin.suite)
        .args(target)
        .arg("--harness-file")
        .arg(&descriptor)
        .args(["--iteration", "1", "--harness", "opencode"])
        .assert()
        .success();
    assert!(!marker.exists());
    assert!(older.join("benchmark.json").exists());
    assert_eq!(
        fs::read(latest.join("conditions.json")).unwrap(),
        latest_conditions
    );
}
