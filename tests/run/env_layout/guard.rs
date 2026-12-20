//! Check the runner-generated surfaces visible to both arms.

use super::*;

/// The guard and the sibling staging leave files in every task environment, control arm
/// included. Their file names, and the settings that point at the guard marker, must not
/// spell the eval or the project: an agent that reads its settings sees neither word.
#[test]
fn guard_and_staging_files_carry_no_eval_or_project_name() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill", "--guard"])
        .assert()
        .success();

    for condition in ["with_skill", "without_skill"] {
        let env = cli_env_dir(&cwd, "g1", condition);
        let files: Vec<String> = fs::read_dir(env.join(".claude/skills"))
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().is_file())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            files.iter().any(|name| name == ".write-guard.json"),
            "{condition}: the guard marker is missing from {files:?}"
        );
        for name in &files {
            assert!(
                !name.contains("eval") && !name.contains("slow-powers"),
                "{condition}: a guard or staging file names the eval or the project: {name}"
            );
        }

        let settings = fs::read_to_string(env.join(".claude/settings.local.json")).unwrap();
        assert!(
            settings.contains(".write-guard.json"),
            "{condition}: settings.local.json does not name the guard marker: {settings}"
        );
        assert!(
            !settings.contains("slow-powers-eval-guard"),
            "{condition}: settings.local.json names the old guard marker: {settings}"
        );
    }
}

#[test]
fn builtins_do_not_inject_plugin_branding_into_either_arm() {
    for (harness, skills_root) in [
        ("claude-code", ".claude/skills"),
        ("codex", ".agents/skills"),
        ("cline", ".cline/skills"),
        ("opencode", ".opencode/skills"),
        ("antigravity", ".agents/skills"),
    ] {
        for neutral in [false, true] {
            let tmp = tempfile::TempDir::new().unwrap();
            let (skills, cwd) = setup(tmp.path(), DEFAULT_EVALS);
            let bootstrap = tmp.path().join("guide.md");
            fs::write(&bootstrap, "Be precise.").unwrap();
            fs::write(skills.join("mr-review/SKILL.md"), "Review the change.").unwrap();
            let slug = if neutral {
                "mr-review"
            } else {
                "local-mr-review"
            };
            let owned = tmp.path().join("codebase").join(skills_root).join(slug);
            fs::create_dir_all(&owned).unwrap();
            fs::write(owned.join("SKILL.md"), "Project original.").unwrap();
            let mut cmd = skill_eval();
            cmd.current_dir(&cwd)
                .args(["run", "--skill-dir"])
                .arg(&skills)
                .args(["--skill", "mr-review", "--harness", harness, "--bootstrap"])
                .arg(&bootstrap);
            if neutral {
                cmd.arg("--neutral-prompt");
            }
            cmd.assert().success();
            for condition in ["with_skill", "without_skill"] {
                let env = cli_env_dir(&cwd, "g1", condition);
                let root = env.join(skills_root);
                assert!(root.join(".write-guard.json").exists());
                if condition == "with_skill" {
                    assert!(read_str(&root.join(STAGED_MANIFEST)).contains("skill-backup-"));
                }
                let leaks = files_naming(&env, &["slow-powers", "slowpowers", "staged eval skill"]);
                assert!(
                    leaks.is_empty(),
                    "{harness} {condition} neutral={neutral}: {leaks:?}"
                );
            }
            skill_eval()
                .current_dir(&cwd)
                .args(["teardown", "--skill-dir"])
                .arg(&skills)
                .args(["--skill", "mr-review", "--iteration", "1"])
                .assert()
                .success();
        }
    }
}
