//! The skill under test as a sourced, copied input.
//!
//! Asserted across the run boundary rather than in unit tests because the
//! property spans resolution, the copy, staging, and every provenance artifact —
//! the same reason `codebase.rs` sits here.

use crate::helpers::*;
use serde_json::Value;
use std::fs;
use std::path::Path;

/// Prepare an iteration from `skill_dir` and return its directory.
fn prepare(cwd: &Path, skill_dir: &Path, extra: &[&str]) -> std::path::PathBuf {
    let mut cmd = skill_eval();
    cmd.current_dir(cwd)
        .args(["run", "--skill-dir"])
        .arg(skill_dir)
        .args(["--skill", "mr-review", "--no-guard"])
        .args(extra);
    cmd.assert().success();
    iteration_dir(cwd)
}

/// The isolation claim in one assertion: what a condition stages is a copy the
/// runner placed in the eval home, never the operator's own tree.
#[test]
fn a_condition_stages_the_copy_in_the_eval_home_not_the_live_tree() {
    let tmp = tempfile::TempDir::new().unwrap();
    // realpath: this test compares paths the CLI emits, and the CLI resolves
    // its roots once, so the expectation has to be built from a resolved root.
    let (skill_dir, cwd) = setup(&resolved(tmp.path()), DEFAULT_EVALS);

    let iteration = prepare(&cwd, &skill_dir, &["--mode", "new-skill"]);

    let copy = iteration.join(".skills").join("mr-review").join("SKILL.md");
    assert!(
        copy.exists(),
        "the skill was not copied into {}",
        iteration.join(".skills").display()
    );

    let conditions = read_json(&iteration.join("conditions.json"));
    let staged_from = conditions["conditions"][0]["skill_path"]
        .as_str()
        .expect("the staging arm names a skill path");
    assert_eq!(staged_from, wire_path(&copy));
    assert!(
        !staged_from.contains("skill-dir"),
        "still staging from the live tree: {staged_from}"
    );
}

/// A judge can read the iteration's skill copy, and nothing reads the
/// calibration fixtures from it: `calibrate` takes them from the live tree.
#[test]
fn the_skill_copy_leaves_out_calibration_fixtures() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let fixtures = skill_dir
        .join("mr-review")
        .join("evals")
        .join("calibration");
    fs::create_dir_all(&fixtures).unwrap();
    fs::write(fixtures.join("f1.json"), r#"{"expected_points": 1}"#).unwrap();

    let iteration = prepare(&cwd, &skill_dir, &["--mode", "new-skill"]);

    let evals = iteration.join(".skills").join("mr-review").join("evals");
    assert!(
        !evals.join("calibration").exists(),
        "the calibration fixtures were copied into {}",
        evals.display()
    );
    assert!(
        evals.join("evals.json").exists(),
        "evals.json was not copied"
    );
}

/// The copy is taken from the working tree, not from a commit. Mode B's new arm
/// *is* the uncommitted edit under test, and Mode A's ordinary loop is
/// edit-then-run; a committed-state copy would measure the wrong bytes.
#[test]
fn the_copy_carries_an_uncommitted_edit() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    fs::write(
        skill_dir.join("mr-review").join("SKILL.md"),
        "---\nname: mr-review\ndescription: review merge requests\n---\n\nEDITED BUT NEVER COMMITTED\n",
    )
    .unwrap();

    let iteration = prepare(&cwd, &skill_dir, &["--mode", "new-skill"]);

    let copied = read_str(&iteration.join(".skills").join("mr-review").join("SKILL.md"));
    assert!(
        copied.contains("EDITED BUT NEVER COMMITTED"),
        "copied: {copied}"
    );
}

/// `evals/` is the eval author's material, not the agent's. It rides into the
/// copy because overlay sources are read from there, and must still be filtered out of
/// what the agent can discover.
#[test]
fn the_copy_keeps_evals_while_the_staged_skill_still_excludes_them() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);

    let iteration = prepare(&cwd, &skill_dir, &["--mode", "new-skill"]);

    assert!(
        iteration
            .join(".skills")
            .join("mr-review")
            .join("evals")
            .join("evals.json")
            .exists(),
        "the copy dropped evals/, which overlay sources are read from"
    );
    let staged = cli_env_dir(&cwd, "g1", "with_skill")
        .join(".claude/skills")
        .join(cli_staged_slug(
            &cwd,
            "claude-code",
            "with_skill",
            "mr-review",
        ));
    assert!(staged.join("SKILL.md").exists(), "skill was not staged");
    assert!(
        !staged.join("evals").exists(),
        "the staged skill exposes the eval definitions to the agent"
    );
}

/// Provenance: the resolved skill source reaches `conditions.json`, so a report
/// can name the tree it measured on the skill side as well as the codebase side.
#[test]
fn the_resolved_skill_source_reaches_conditions() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);

    let iteration = prepare(&cwd, &skill_dir, &["--mode", "new-skill"]);

    let conditions = read_json(&iteration.join("conditions.json"));
    let source = &conditions["skill_source"];
    assert_eq!(source["kind"], Value::from("path"));
    assert_eq!(
        source["resolved_path"],
        Value::from(wire_path(&resolved(&skill_dir.join("mr-review"))))
    );
    assert_eq!(
        source["host_local"],
        Value::from(true),
        "a skill named by path is not resolvable off this host"
    );
}

/// The roster is captured once, at resolution, rather than rescanned from the
/// live tree while each environment is staged.
#[test]
fn the_sibling_roster_is_recorded_and_each_sibling_is_copied_once() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let helper = skill_dir.join("helper-skill");
    fs::create_dir_all(&helper).unwrap();
    fs::write(
        helper.join("SKILL.md"),
        "---\nname: helper-skill\ndescription: helper\n---\n\nhelper\n",
    )
    .unwrap();

    let iteration = prepare(&cwd, &skill_dir, &["--mode", "new-skill"]);

    let conditions = read_json(&iteration.join("conditions.json"));
    assert_eq!(
        conditions["skill_source"]["siblings"],
        Value::from(vec!["helper-skill"])
    );
    assert!(
        iteration
            .join(".skills")
            .join("helper-skill")
            .join("SKILL.md")
            .exists(),
        "the sibling was not copied into the eval home"
    );
}

/// `--workspace-dir` may legitimately land inside the skill tree — pointing it at
/// `.eval-magic` from inside a skill is the obvious way to keep artifacts next to
/// the work. The copy must not then contain itself.
#[test]
fn a_workspace_inside_the_skill_tree_is_not_copied_into_itself() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, _cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let skill_sub = skill_dir.join("mr-review");

    skill_eval()
        .current_dir(&skill_sub)
        .args(["run", "--mode", "new-skill", "--no-guard"])
        .assert()
        .success();

    let copy = skill_sub
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1")
        .join(".skills")
        .join("mr-review");
    assert!(copy.join("SKILL.md").exists(), "the skill was not copied");
    assert!(
        !copy.join(".eval-magic").exists(),
        "the copy swallowed the workspace it lives in"
    );
}

/// The copy carries uncommitted work, so the warning has to say the run is
/// *measuring* it — the opposite of the codebase warning, where a clean checkout
/// leaves it behind. One sentence for both subjects would be wrong for one.
#[test]
fn an_uncommitted_skill_warns_that_the_run_measures_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let skill_sub = skill_dir.join("mr-review");
    fs::create_dir_all(skill_sub.join("evals")).unwrap();
    // A repository, so there is a revision the uncommitted edit departs from.
    for args in [
        vec!["init", "--quiet", "--initial-branch", "main", "."],
        vec!["add", "--all"],
    ] {
        git_command()
            .args(&args)
            .current_dir(&skill_dir)
            .status()
            .unwrap();
    }
    git_command()
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@localhost",
            "commit",
            "--quiet",
            "--no-gpg-sign",
            "-m",
            "initial",
        ])
        .current_dir(&skill_dir)
        .status()
        .unwrap();
    fs::write(
        skill_sub.join("SKILL.md"),
        "---\nname: mr-review\ndescription: d\n---\n\nedited\n",
    )
    .unwrap();

    let output = skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--no-guard"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    assert!(
        stderr.contains("uncommitted"),
        "no uncommitted-work warning; stderr was: {stderr}"
    );
    assert!(
        !stderr.contains("does not include them"),
        "the skill was told its edit was dropped, but the copy carries it: {stderr}"
    );

    let iteration = iteration_dir(&cwd);
    let conditions = read_json(&iteration.join("conditions.json"));
    assert_eq!(conditions["skill_source"]["dirty"], Value::from(true));
}

/// Grading reads the iteration's own copy for everything that defined what ran.
/// Editing the eval definitions between `run` and `grade` must not silently
/// change what a finished run is measured against.
///
/// Assertions are the deliberate exception (#295) — they are the measuring
/// instrument, authored from the run's own evidence — and are covered by the
/// `grade` tests. Here the live file drops the eval the run was built from
/// entirely: the iteration still grades `e1` from its own copy, and says so.
#[test]
fn grading_reads_the_eval_definitions_the_run_copied() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);

    let iteration = prepare(&cwd, &skill_dir, &["--mode", "new-skill"]);

    // Rename the eval in the live file, keeping the codebase the run resolved.
    let live_evals = skill_dir.join("mr-review").join("evals").join("evals.json");
    let mut authored: Value = read_json(&live_evals);
    authored["evals"][0]["id"] = Value::from("renamed");
    fs::write(
        &live_evals,
        serde_json::to_string_pretty(&authored).unwrap(),
    )
    .unwrap();

    let copied: Value = read_json(
        &iteration
            .join(".skills")
            .join("mr-review")
            .join("evals")
            .join("evals.json"),
    );
    assert_eq!(
        copied["evals"][0]["id"], "e1",
        "the copy should still hold what the run was built from"
    );

    let output = skill_eval()
        .current_dir(&cwd)
        .args(["grade", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1"])
        .assert()
        .success();
    let output = output.get_output();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        stdout.contains("Assertions:") && stdout.contains("unchanged since the run"),
        "grading still measures with what the run captured: {stdout}"
    );
    assert!(
        stderr.contains("eval 'e1' is no longer defined"),
        "the operator is told which eval kept its run-time definitions: {stderr}"
    );
    assert!(
        stderr.contains("'renamed'") && stderr.contains("never dispatched"),
        "and which live eval this iteration cannot grade: {stderr}"
    );
}

/// Mode B parity. The `old_skill` arm stages a snapshot the workspace already
/// held; the `new_skill` arm must stage the copy, so both arms are things the
/// runner placed and neither is read from the operator's tree.
#[test]
fn revision_mode_stages_the_snapshot_and_the_copy() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(&resolved(tmp.path()), DEFAULT_EVALS);

    skill_eval()
        .current_dir(&cwd)
        .args(["snapshot", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--label", "baseline"])
        .assert()
        .success();

    let iteration = prepare(&cwd, &skill_dir, &["--mode", "revision"]);

    let conditions = read_json(&iteration.join("conditions.json"));
    let arms = conditions["conditions"].as_array().unwrap();
    assert_eq!(arms[0]["name"], "old_skill");
    assert_eq!(arms[1]["name"], "new_skill");

    let old_arm = arms[0]["skill_path"].as_str().unwrap();
    assert!(
        old_arm.contains("/snapshots/baseline/"),
        "old arm should stage the snapshot, was {old_arm}"
    );

    let new_arm = arms[1]["skill_path"].as_str().unwrap();
    assert_eq!(
        new_arm,
        wire_path(&iteration.join(".skills").join("mr-review").join("SKILL.md"))
    );

    // Both arms name something the runner placed inside the eval home.
    for arm in [old_arm, new_arm] {
        assert!(
            arm.starts_with(&wire_path(&cwd.join(".eval-magic"))),
            "arm reads from outside the eval home: {arm}"
        );
    }

    assert_eq!(
        conditions["skill_source"]["kind"],
        Value::from("path"),
        "revision mode records the skill source too"
    );
}

/// `--no-stage` puts nothing in the harness skills directory, so recording a
/// roster of siblings "staged alongside" the skill would describe an environment
/// that never existed.
#[test]
fn no_stage_records_no_sibling_roster() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let helper = skill_dir.join("helper-skill");
    fs::create_dir_all(&helper).unwrap();
    fs::write(
        helper.join("SKILL.md"),
        "---\nname: helper-skill\ndescription: helper\n---\n\nhelper\n",
    )
    .unwrap();

    let iteration = prepare(&cwd, &skill_dir, &["--mode", "new-skill", "--no-stage"]);

    let conditions = read_json(&iteration.join("conditions.json"));
    assert!(
        conditions["skill_source"]["siblings"].is_null(),
        "recorded a roster nothing staged: {}",
        conditions["skill_source"]
    );
}
