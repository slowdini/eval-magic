use super::*;
use std::path::PathBuf;

/// The guard marker `run --guard` arms in an env's skills directory.
fn guard_marker(cwd: &Path, condition: &str) -> PathBuf {
    cli_env_dir(cwd, "g1", condition).join(".claude/skills/.write-guard.json")
}

/// Run `mr-review` with the write guard armed in every env; returns `(skill_dir, cwd)`.
fn armed_run(root: &Path) -> (PathBuf, PathBuf) {
    let (skill_dir, cwd) = setup(root, DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--guard"])
        .assert()
        .success();
    (skill_dir, cwd)
}

/// `--discard` removes the named iteration although it holds results that were never
/// promoted, together with the task environments that live outside its directory.
#[test]
fn teardown_discard_removes_an_iteration_with_unpromoted_results_and_its_envs() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = armed_run(tmp.path());
    fs::write(iteration_dir(&cwd).join("benchmark.json"), "{}").unwrap();
    let scope = cli_env_dir(&cwd, "g1", "with_skill")
        .parent()
        .unwrap()
        .to_path_buf();
    assert!(scope.is_dir());

    skill_eval()
        .current_dir(&cwd)
        .args(["teardown", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1", "--discard"])
        .assert()
        .success()
        .stdout(contains("Discarded iteration-1"));

    assert!(!iteration_dir(&cwd).exists());
    assert!(!scope.exists(), "the iteration's envs outlived it");
}

/// A `--iteration` that names nothing fails before any guard is disarmed or anything is
/// deleted: `--discard` is permanent, so a typo must cost nothing.
#[test]
fn teardown_of_a_missing_iteration_leaves_env_guards_armed() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = armed_run(tmp.path());
    assert!(guard_marker(&cwd, "with_skill").exists());

    for extra in [&[][..], &["--discard"][..]] {
        skill_eval()
            .current_dir(cli_env_dir(&cwd, "g1", "with_skill"))
            .args(["teardown", "--skill-dir"])
            .arg(&skill_dir)
            .args(["--skill", "mr-review", "--workspace-dir"])
            .arg(cwd.join(".eval-magic"))
            .args(["--iteration", "9"])
            .args(extra)
            .assert()
            .failure()
            .stderr(contains("not found:"));

        assert!(guard_marker(&cwd, "with_skill").exists());
        assert!(iteration_dir(&cwd).exists());
    }
}

/// A `--runs 2` iteration keeps each run's `run.json` in a `run-<k>/` slot below the cell, not
/// in the cell itself. `teardown` must treat an ingested one as holding results.
#[test]
fn teardown_keeps_an_ingested_multi_run_iteration() {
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
            "--no-guard",
            "--runs",
            "2",
        ])
        .assert()
        .success();

    let slot = layout::cell_dir(&iteration_dir(&cwd), "e1", "with_skill").join("run-1");
    fs::create_dir_all(&slot).unwrap();
    fs::write(slot.join("run.json"), r#"{"eval_id":"e1"}"#).unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["teardown", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review"])
        .assert()
        .success()
        .stderr(contains("Kept 1 workspace iteration(s)"));

    assert!(iteration_dir(&cwd).exists());
}

/// From inside a task env, a bare `teardown-guard` has no target flags to resolve a run
/// from; the env's own path names its siblings, so every env of the iteration is disarmed,
/// not only the one the operator stands in.
#[test]
fn bare_teardown_guard_inside_a_task_env_disarms_every_env_of_the_iteration() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = armed_run(tmp.path());
    assert!(guard_marker(&cwd, "with_skill").exists());
    assert!(guard_marker(&cwd, "without_skill").exists());

    skill_eval()
        .current_dir(cli_env_dir(&cwd, "g1", "with_skill"))
        .arg("teardown-guard")
        .assert()
        .success()
        .stdout(contains("Write guard removed"))
        .stdout(contains("1 task env in iteration 1"))
        .stderr(contains("Task env guards were not checked").not());

    assert!(!guard_marker(&cwd, "with_skill").exists());
    assert!(!guard_marker(&cwd, "without_skill").exists());
}

/// The iteration directory holds `dispatch.json`, which marks it as a run's, so a bare
/// `teardown-guard` run there reaches the iteration's envs too.
#[test]
fn bare_teardown_guard_in_the_iteration_directory_disarms_every_env() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = armed_run(tmp.path());

    skill_eval()
        .current_dir(iteration_dir(&cwd))
        .arg("teardown-guard")
        .assert()
        .success()
        .stdout(contains("2 task envs in iteration 1"))
        .stderr(contains("Task env guards were not checked").not());

    assert!(!guard_marker(&cwd, "with_skill").exists());
    assert!(!guard_marker(&cwd, "without_skill").exists());
}

/// A target flag is a statement about which run to disarm. When it resolves nothing,
/// `teardown-guard` says so rather than guessing a run from the working directory.
#[test]
fn teardown_guard_with_target_flags_does_not_fall_back_to_discovery() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = armed_run(tmp.path());

    skill_eval()
        .current_dir(cli_env_dir(&cwd, "g1", "with_skill"))
        .args(["teardown-guard", "--skill", "no-such-skill"])
        .assert()
        .success()
        .stderr(contains("Task env guards were not checked"))
        .stderr(contains("Add the run's target flags"))
        .stderr(contains("this directory is not inside a run").not());

    // The cwd sweep still ran; the sibling env was not reached.
    assert!(!guard_marker(&cwd, "with_skill").exists());
    assert!(guard_marker(&cwd, "without_skill").exists());
}

#[test]
fn teardown_reports_retained_guards_and_leaves_other_envs_intact() {
    use eval_magic::sandbox::{GUARD_MANIFEST, GUARD_MARKER};

    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = armed_run(tmp.path());
    let ws = cwd.join(".eval-magic");
    let namespace = iteration_dir(&cwd).parent().unwrap().to_path_buf();
    for (n, flag) in [(2, "--guard"), (3, "--guard")] {
        skill_eval()
            .current_dir(&cwd)
            .args(["run", "--skill-dir"])
            .arg(&skill_dir)
            .args(["--skill", "mr-review", "--mode", "new-skill", flag])
            .assert()
            .success();
        assert!(namespace.join(format!("iteration-{n}")).is_dir());
    }
    let first = namespace.join("iteration-1");
    let older = namespace.join("iteration-2");
    let latest = namespace.join("iteration-3");
    for dir in [&first, &older, &latest] {
        fs::write(dir.join("benchmark.json"), "{}").unwrap();
    }
    for condition in ["with_skill", "without_skill"] {
        let env = layout::env_dir(&first, "g1", condition, None);
        assert!(eval_magic::sandbox::teardown_guard(&env));
    }
    let older_env = layout::env_dir(&older, "g1", "with_skill", None);
    let expired = layout::env_dir(&older, "g1", "without_skill", None)
        .join(".claude/skills")
        .join(GUARD_MARKER);
    fs::write(
        &expired,
        r#"{"active":true,"expiresAt":"2000-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    let malformed = older_env.join(".opencode/skills").join(GUARD_MARKER);
    fs::create_dir_all(malformed.parent().unwrap()).unwrap();
    fs::write(&malformed, "{").unwrap();

    let sibling_files = [
        older_env.join(".claude/skills").join(GUARD_MARKER),
        older_env.join(".claude/skills").join(GUARD_MANIFEST),
        older_env.join(".claude/settings.local.json"),
        expired,
        malformed,
        older.join("benchmark.json"),
    ]
    .map(|p| (fs::read(&p).unwrap(), p));
    let scratch = layout::judges_dir(&older);
    fs::create_dir_all(&scratch).unwrap();
    fs::write(scratch.join("raw.txt"), "judge evidence").unwrap();

    let untouched = tmp
        .path()
        .join("unrelated/.claude/skills")
        .join(GUARD_MARKER);
    fs::create_dir_all(untouched.parent().unwrap()).unwrap();
    fs::write(&untouched, r#"{"active":true}"#).unwrap();

    let latest_env = layout::env_dir(&latest, "g1", "with_skill", None);
    let deps = latest_env.join("node_modules/package.txt");
    fs::create_dir_all(deps.parent().unwrap()).unwrap();
    fs::write(&deps, "setup output").unwrap();

    skill_eval()
        .current_dir(&older_env)
        .args(["teardown", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--workspace-dir"])
        .arg(&ws)
        .assert()
        .success()
        .stdout(contains("🧹 Teardown for iteration-3: write guard disarmed in 2 task envs."))
        .stderr(contains("iteration-1 (unpromoted results, no active guard markers found)"))
        .stderr(contains("iteration-2 (unpromoted results, 2 markers with active=true, of which 1 expired, marker status unknown for 1 path(s))"))
        .stderr(contains("After iteration-2 has stopped, run:"));

    for (expected, path) in sibling_files {
        assert_eq!(fs::read(path).unwrap(), expected);
    }
    assert!(scratch.join("raw.txt").exists());
    assert_eq!(fs::read_to_string(untouched).unwrap(), r#"{"active":true}"#);
    assert!(latest.join("benchmark.json").exists());
    assert!(deps.exists());
    assert!(
        !latest_env
            .join(".claude/skills")
            .join(GUARD_MARKER)
            .exists()
    );
    assert!(
        !latest_env
            .join(".claude/skills")
            .join(GUARD_MANIFEST)
            .exists()
    );
    assert!(!latest_env.join(".claude/settings.local.json").exists());
}

#[test]
fn teardown_accepts_descriptor_drift_that_preserves_the_staging_layout() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = armed_run(tmp.path());
    let dir = iteration_dir(&cwd);
    let dispatch_path = dir.join("dispatch.json");
    let mut dispatch = read_json(&dispatch_path);
    dispatch["harness_descriptor"]["dispatch"]["exec_template"] =
        serde_json::json!("old-cli <dispatch_prompt_path>");
    let prep_digest = eval_magic::core::fs::fnv1a_hex(
        &serde_json::to_vec(&dispatch["harness_descriptor"]).unwrap(),
    );
    fs::write(dispatch_path, serde_json::to_vec(&dispatch).unwrap()).unwrap();
    let conditions_path = dir.join("conditions.json");
    let mut conditions = read_json(&conditions_path);
    conditions["harness_descriptor_digest"] = serde_json::json!(prep_digest);
    fs::write(conditions_path, serde_json::to_vec(&conditions).unwrap()).unwrap();
    fs::write(dir.join("benchmark.json"), "{}").unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["teardown", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1"])
        .assert()
        .success()
        .stdout(contains("write guard disarmed in 2 task envs."));
    assert!(!guard_marker(&cwd, "with_skill").exists());
    assert!(dir.join("benchmark.json").exists());
}

/// Simulate an iteration prepared with the historical plugin file and digest.
fn prepare_legacy_plugin(
    root: &Path,
    harness: &str,
    plugin: &str,
    skills_rel: &str,
) -> (PathBuf, PathBuf) {
    let (skills, cwd) = setup(root, DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skills)
        .args(["--skill", "mr-review", "--harness", harness])
        .assert()
        .success();
    let dir = iteration_dir(&cwd);
    fs::write(dir.join("benchmark.json"), "{}").unwrap();
    let dispatch_path = dir.join("dispatch.json");
    let mut dispatch = read_json(&dispatch_path);
    let descriptor = &mut dispatch["harness_descriptor"];
    descriptor["guard"]["plugin_file"] = serde_json::json!(plugin);
    let digest = eval_magic::core::fs::fnv1a_hex(&serde_json::to_vec(descriptor).unwrap());
    fs::write(dispatch_path, serde_json::to_vec(&dispatch).unwrap()).unwrap();
    let path = dir.join("conditions.json");
    let mut conditions = read_json(&path);
    conditions["harness_descriptor_digest"] = serde_json::json!(digest);
    fs::write(path, serde_json::to_vec(&conditions).unwrap()).unwrap();

    for condition in ["with_skill", "without_skill"] {
        let env = cli_env_dir(&cwd, "g1", condition);
        let manifest_path = env.join(skills_rel).join(".write-guard-manifest.json");
        let mut manifest = read_json(&manifest_path);
        let target = fs::canonicalize(&env).unwrap().join(plugin);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        let staged = PathBuf::from(manifest["settings_path"].as_str().unwrap());
        if staged != target {
            fs::rename(staged, &target).unwrap();
        }
        manifest["settings_path"] = serde_json::json!(target);
        if condition == "with_skill" {
            manifest["settings_existed"] = serde_json::json!(true);
            manifest["settings_backup"] = serde_json::json!("project plugin\n");
        }
        fs::write(manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    }
    (skills, cwd)
}

#[test]
fn legacy_guard_teardown_restores_only_the_recorded_plugin() {
    for (harness, plugin, skills_rel) in [
        (
            "opencode",
            ".opencode/plugins/slow-powers-eval-guard.js",
            ".opencode/skills",
        ),
        (
            "cline",
            ".cline/plugins/slow-powers-eval-guard/index.js",
            ".cline/skills",
        ),
    ] {
        for command in ["teardown", "teardown-guard"] {
            let tmp = tempfile::TempDir::new().unwrap();
            let (skills, cwd) = prepare_legacy_plugin(tmp.path(), harness, plugin, skills_rel);
            let control = cli_env_dir(&cwd, "g1", "without_skill");
            let other = control.join(plugin.replace("slow-powers-eval-guard", "write-guard"));
            fs::create_dir_all(other.parent().unwrap()).unwrap();
            fs::write(&other, "independent").unwrap();
            skill_eval()
                .current_dir(&cwd)
                .args([command, "--skill-dir"])
                .arg(&skills)
                .args([
                    "--skill",
                    "mr-review",
                    "--iteration",
                    "1",
                    "--harness",
                    harness,
                ])
                .assert()
                .success();
            assert_eq!(
                read_str(&cli_env_dir(&cwd, "g1", "with_skill").join(plugin)),
                "project plugin\n"
            );
            assert!(!control.join(plugin).exists());
            if harness == "cline" {
                assert!(!control.join(plugin).parent().unwrap().exists());
            }
            assert_eq!(read_str(&other), "independent");
            assert!(!control.join(skills_rel).join(".write-guard.json").exists());
        }
    }
}

#[test]
fn checked_teardown_rejects_unrelated_plugin_paths_and_descriptor_tampering() {
    for (plugin, tamper) in [
        (".opencode/plugins/unrelated.js", false),
        (".opencode/plugins/slow-powers-eval-guard.js", true),
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (skills, cwd) =
            prepare_legacy_plugin(tmp.path(), "opencode", plugin, ".opencode/skills");
        if tamper {
            let path = iteration_dir(&cwd).join("conditions.json");
            let mut conditions = read_json(&path);
            conditions["harness_descriptor_digest"] = serde_json::json!("mismatch");
            fs::write(path, serde_json::to_vec(&conditions).unwrap()).unwrap();
        }
        let control = cli_env_dir(&cwd, "g1", "without_skill");
        skill_eval()
            .current_dir(&cwd)
            .args(["teardown", "--skill-dir"])
            .arg(&skills)
            .args([
                "--skill",
                "mr-review",
                "--iteration",
                "1",
                "--harness",
                "opencode",
            ])
            .assert()
            .success()
            .stderr(contains(
                "could not verify the prep-time harness descriptor",
            ));
        assert!(control.join(plugin).is_file());
        assert!(control.join(".opencode/skills/.write-guard.json").is_file());
    }
}

#[test]
fn legacy_plugin_manifest_must_agree_with_the_frozen_destination() {
    let tmp = tempfile::TempDir::new().unwrap();
    let legacy = ".opencode/plugins/slow-powers-eval-guard.js";
    let (skills, cwd) = prepare_legacy_plugin(tmp.path(), "opencode", legacy, ".opencode/skills");
    let env = cli_env_dir(&cwd, "g1", "without_skill")
        .canonicalize()
        .unwrap();
    let manifest_path = env.join(".opencode/skills/.write-guard-manifest.json");
    let another = env.join(".opencode/plugins/write-guard.js");
    fs::write(&another, "independent").unwrap();
    let mut manifest = read_json(&manifest_path);
    manifest["settings_path"] = serde_json::json!(another);
    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    skill_eval()
        .current_dir(&cwd)
        .args(["teardown", "--skill-dir"])
        .arg(&skills)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "opencode",
        ])
        .assert()
        .success()
        .stderr(contains("guard plugin path"));
    assert!(env.join(legacy).is_file());
    assert_eq!(read_str(&another), "independent");
    assert!(manifest_path.is_file());
}
