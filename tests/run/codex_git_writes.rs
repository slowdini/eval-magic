use super::helpers::*;
use predicates::str::contains;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

fn cli(cwd: &Path, skill: &Path, action: &str) -> assert_cmd::Command {
    let mut c = skill_eval();
    c.current_dir(cwd)
        .args([action, "--skill-dir"])
        .arg(skill)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "codex",
        ]);
    c
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = git_command().current_dir(root).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn prepare(cwd: &Path, skill: &Path) -> PathBuf {
    cli(cwd, skill, "run")
        .arg("--codex-git-writes")
        .assert()
        .success();
    let dispatch = read_json(&iteration_dir(cwd).join("dispatch.json"));
    PathBuf::from(dispatch["tasks"][0]["eval_root"].as_str().unwrap())
}

#[test]
fn only_opted_in_codex_agents_get_private_git_on_open_and_resume() {
    let tmp = tempfile::tempdir().unwrap();
    let (skill, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let code = tmp.path().join("codebase");
    git(&code, &["init", "-b", "work"]);
    git(&code, &["add", "README.md"]);
    git(
        &code,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@localhost",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-m",
            "initial",
        ],
    );
    cli(&cwd, &skill, "run")
        .args(["--codex-git-writes", "--dry-run"])
        .assert()
        .success()
        .stderr(contains("full-copy budget for 2 task environments"))
        .stdout(contains("--codex-git-writes"));
    assert!(!iteration_dir(&cwd).exists());
    prepare(&cwd, &skill);
    let dir = iteration_dir(&cwd);
    let dispatch = read_json(&dir.join("dispatch.json"));
    assert_eq!(
        read_json(&dir.join("conditions.json"))["codex_git_writes"],
        true
    );
    assert_eq!(dispatch["codex_git_writes"], true);
    let desc = &dispatch["harness_descriptor"];
    let exec = desc["dispatch"]["exec_template"].as_str().unwrap();
    let resume = desc["conversation"]["resume_exec_template"]
        .as_str()
        .unwrap();
    assert!(!exec.contains("{codex_git_args}") && !resume.contains("{codex_git_args}"));
    for phase in ["initial", "resume"] {
        let launch = &dispatch["capture_capabilities"][phase];
        assert_eq!(launch["profile"], "codex-app-server");
        assert_eq!(launch["runner_modes"], serde_json::json!(["act"]));
    }
    for task in dispatch["tasks"].as_array().unwrap() {
        assert!(task["codex_git_dir"]["app_server"]["baseline"].is_string());
        assert!(task["interaction"].is_null());
    }
    for role in ["judge_exec_template", "responder_exec_template"] {
        let text = desc["dispatch"][role].as_str().unwrap();
        assert!(
            text.contains("--sandbox workspace-write")
                && !text.contains("codex_git_args")
                && !text.contains("{guard_args}")
        );
    }
    let id = git(&code, &["rev-parse", "HEAD"]);
    for task in dispatch["tasks"].as_array().unwrap() {
        let root = Path::new(task["eval_root"].as_str().unwrap());
        assert!(!root.join(".codex/hooks.json").exists());
        assert!(root.join(".agents/skills/.write-guard.json").is_file());
        let object = root.join(".git/objects").join(&id[..2]).join(&id[2..]);
        assert_eq!(fs::metadata(object).unwrap().nlink(), 1);
        assert_eq!(git(root, &["remote"]), "");
        assert_eq!(
            git(root, &["config", "--local", "maintenance.auto"]),
            "false"
        );
        assert_eq!(git(root, &["config", "--local", "gc.auto"]), "0");
        assert_eq!(fs::read(root.join(".git/commondir")).unwrap(), b".\n");
        assert_eq!(
            git(
                root,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"]
            ),
            root.join(".git").to_str().unwrap()
        );
        let worktrees = git(root, &["worktree", "list", "--porcelain"]);
        assert_eq!(
            worktrees.lines().next().unwrap(),
            format!("worktree {}", root.display())
        );
        assert_eq!(worktrees.matches("worktree ").count(), 1);
    }
    assert!(read_str(&dir.join("dispatch-manifest.md")).contains("--codex-git-writes"));
    let book = read_str(&dir.join("RUNBOOK.md"));
    assert!(book.contains("--codex-git-writes") && !book.contains("--sandbox workspace-write"));
    cli(&cwd, &skill, "teardown").assert().success();
    for t in dispatch["tasks"].as_array().unwrap() {
        assert!(
            !Path::new(t["eval_root"].as_str().unwrap())
                .join(".agents/skills/.write-guard.json")
                .exists()
        );
    }
}

#[test]
fn private_storage_counts_both_arms_and_repeats_before_copying_and_tears_down_immediately() {
    let tmp = tempfile::tempdir().unwrap();
    let (skill, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let run = |dry: bool| {
        let mut cmd = cli(&cwd, &skill, "run");
        cmd.args(["--codex-git-writes", "--runs", "2"]);
        if dry {
            cmd.arg("--dry-run");
        }
        cmd.assert()
            .success()
            .stderr(contains("full-copy budget for 4 task environments"))
            .stderr(contains("inodes"))
            .stderr(contains("MiB"));
    };
    run(true);
    assert!(!iteration_dir(&cwd).exists());
    run(false);
    let plan = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let tasks = plan["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 4);
    for task in tasks {
        let root = Path::new(task["eval_root"].as_str().unwrap());
        assert_eq!(
            git(root, &["config", "--local", "maintenance.auto"]),
            "false"
        );
        assert_eq!(git(root, &["config", "--local", "gc.auto"]), "0");
    }
    cli(&cwd, &skill, "teardown").assert().success();
    assert!(
        tasks
            .iter()
            .all(|task| !Path::new(task["eval_root"].as_str().unwrap()).exists())
    );
}

#[test]
fn private_storage_preview_counts_per_eval_overrides_and_distinct_codebases() {
    let tmp = tempfile::tempdir().unwrap();
    let second = tmp.path().join("second");
    fs::create_dir(&second).unwrap();
    fs::write(second.join("large"), vec![0; 1024 * 1024]).unwrap();
    let mut suite: serde_json::Value = serde_json::from_str(DEFAULT_EVALS).unwrap();
    suite["evals"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "id": "e2", "prompt": "read", "expected_output": "contents", "runs": 2,
            "codebase": {"path": second}
        }));
    let (skill, cwd) = setup(tmp.path(), &suite.to_string());
    let result = cli(&cwd, &skill, "run")
        .args(["--codex-git-writes", "--dry-run", "--runs", "3"])
        .assert()
        .success();
    let warning = String::from_utf8_lossy(&result.get_output().stderr);
    let (_, budget) = warning
        .split_once("full-copy budget for 10 task environments is ")
        .unwrap();
    // Four copies and four baseline reserves for the second codebase
    // alone cost 8 MiB, before allocation rounding and the first codebase.
    assert!(budget.split_once(" MiB").unwrap().0.parse::<u64>().unwrap() > 8);
    assert!(!iteration_dir(&cwd).exists());
}

#[test]
fn opt_in_refuses_unguarded_or_non_codex_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let (skill, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    for flag in ["--no-guard", "--no-stage"] {
        cli(&cwd, &skill, "run")
            .args(["--codex-git-writes", flag])
            .assert()
            .failure()
            .stderr(contains("--codex-git-writes"));
    }
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill)
        .args([
            "--skill",
            "mr-review",
            "--harness",
            "claude-code",
            "--codex-git-writes",
        ])
        .assert()
        .failure()
        .stderr(contains("requires a staged, guarded Codex run"));
    assert!(!iteration_dir(&cwd).exists());
}

#[test]
fn dispatch_rechecks_the_owned_git_dir_and_guard_before_launch() {
    let tmp = tempfile::tempdir().unwrap();
    let (skill, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let root = prepare(&cwd, &skill);
    let reject = |reason: &str| {
        cli(&cwd, &skill, "dispatch")
            .args(["--task-index", "0"])
            .assert()
            .failure()
            .stderr(contains(reason));
        assert!(!root.join(".eval-magic-outputs/task/turn-1").exists());
    };
    let private = root.join(".git");
    let moved = tmp.path().join("outside");
    fs::rename(&private, &moved).unwrap();
    fs::write(&private, format!("gitdir: {}\n", moved.display())).unwrap();
    reject("private .git directory");
    fs::remove_file(&private).unwrap();
    git(&root, &["init", "-q"]);
    reject("replaced");
    fs::rename(&private, tmp.path().join("replacement")).unwrap();
    fs::rename(&moved, &private).unwrap();
    git(&root, &["remote", "add", "origin", "file:///unused"]);
    reject("remotes");
    git(&root, &["remote", "remove", "origin"]);
    let common = private.join("commondir");
    for bad in ["../outside", "", ".", "./\n", ".\n\n"] {
        fs::write(&common, bad).unwrap();
        reject("commondir");
    }
    fs::write(&common, ".\n").unwrap();
    let original = tmp.path().join("original");
    fs::rename(&common, &original).unwrap();
    reject("commondir");
    fs::write(&common, ".\n").unwrap();
    reject("commondir");
    fs::rename(&original, &common).unwrap();
    let linked = tmp.path().join("linked");
    git(
        &root,
        &["worktree", "add", "--detach", linked.to_str().unwrap()],
    );
    reject("worktrees");
    git(&root, &["worktree", "remove", linked.to_str().unwrap()]);
    let alternate = private.join("objects/info/alternates");
    fs::create_dir_all(alternate.parent().unwrap()).unwrap();
    fs::write(&alternate, "/unused").unwrap();
    reject("alternates");
    fs::remove_file(alternate).unwrap();
    let shared = tmp.path().join("shared");
    fs::hard_link(private.join("HEAD"), &shared).unwrap();
    reject("shared or foreign");
    fs::remove_file(shared).unwrap();
    let marker = root.join(".agents/skills/.write-guard.json");
    let mut json = read_json(&marker);
    let valid = json.clone();
    json["allowedRoots"] = serde_json::json!([tmp.path()]);
    fs::write(&marker, json.to_string()).unwrap();
    reject("inconsistent");
    json = valid;
    json["expiresAt"] = "2000-01-01T00:00:00Z".into();
    fs::write(marker, json.to_string()).unwrap();
    reject("expired");
}

#[test]
fn codex_git_pins_the_post_setup_baseline_and_rejects_a_different_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let mut suite: serde_json::Value = serde_json::from_str(DEFAULT_EVALS).unwrap();
    suite["evals"][0]["setup"] = serde_json::json!({
        "command": fixture(&["--write", "prepared", "--text", "ready"]),
    });
    let (skill, cwd) = setup(tmp.path(), &suite.to_string());
    let root = prepare(&cwd, &skill);
    let plan = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let baseline = git(&root, &["rev-parse", BASELINE_REF]);
    assert_ne!(baseline, git(&root, &["rev-parse", "HEAD"]));
    assert_eq!(
        plan["tasks"][0]["codex_git_dir"]["app_server"]["baseline"],
        baseline
    );
    assert_eq!(
        git(&root, &["show", &format!("{BASELINE_REF}:prepared")]),
        "ready"
    );
    git(&root, &["update-ref", BASELINE_REF, "HEAD"]);
    cli(&cwd, &skill, "dispatch")
        .args(["--task-index", "0"])
        .assert()
        .failure()
        .stderr(contains("baseline changed"));
}

#[test]
fn codex_git_setup_cannot_redirect_the_runner_or_leave_a_launchable_plan() {
    let tmp = tempfile::tempdir().unwrap();
    let mut suite: serde_json::Value = serde_json::from_str(DEFAULT_EVALS).unwrap();
    suite["evals"][0]["setup"] = serde_json::json!({
        "command": fixture(&["--write", ".git/commondir", "--text", "../outside"]),
    });
    let (skill, cwd) = setup(tmp.path(), &suite.to_string());
    cli(&cwd, &skill, "run")
        .arg("--codex-git-writes")
        .assert()
        .failure()
        .stderr(contains("commondir"));
    cli(&cwd, &skill, "dispatch")
        .args(["--task-index", "0"])
        .assert()
        .failure()
        .stderr(contains("incomplete --codex-git-writes plan"));
    cli(&cwd, &skill, "teardown").assert().success();
}

#[test]
fn codex_git_legacy_plans_still_require_an_absent_commondir() {
    let tmp = tempfile::tempdir().unwrap();
    let (skill, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let root = prepare(&cwd, &skill);
    let path = iteration_dir(&cwd).join("dispatch.json");
    let mut plan = read_json(&path);
    let reject = |reason: &str| {
        cli(&cwd, &skill, "dispatch")
            .args(["--task-index", "0"])
            .assert()
            .failure()
            .stderr(contains(reason));
    };
    // Old exec plans pin the CLI profile slot in both commands.
    let desc = &mut plan["harness_descriptor"];
    let command = &mut desc["dispatch"]["exec_template"];
    *command = command
        .as_str()
        .unwrap()
        .replace("--sandbox workspace-write", "{codex_git_args}")
        .into();
    let resume = &mut desc["conversation"]["resume_exec_template"];
    *resume = resume
        .as_str()
        .unwrap()
        .replace("exec resume", "exec {codex_git_args} resume")
        .into();
    fs::write(&path, plan.to_string()).unwrap();
    reject("incomplete --codex-git-writes plan");
    for task in plan["tasks"].as_array_mut().unwrap() {
        let frozen = task["codex_git_dir"]["app_server"].take();
        task["codex_git_dir"] = serde_json::json!({"v1": frozen});
    }
    fs::write(&path, plan.to_string()).unwrap();
    let marker = root.join(".agents/skills/.write-guard.json");
    let mut policy = read_json(&marker);
    policy["expiresAt"] = "2000-01-01T00:00:00Z".into();
    fs::write(&marker, policy.to_string()).unwrap();
    reject("expired");
    let legacy = |task: &mut serde_json::Value| {
        task["codex_git_dir"] = task["codex_git_dir"]["v1"]["directory"].take();
        assert!(task["codex_git_dir"]["device"].is_u64());
    };
    legacy(&mut plan["tasks"][0]);
    fs::write(&path, plan.to_string()).unwrap();
    reject("incomplete --codex-git-writes plan");
    legacy(&mut plan["tasks"][1]);
    fs::write(&path, plan.to_string()).unwrap();
    reject("commondir");
    let common = root.join(".git/commondir");
    fs::remove_file(&common).unwrap();
    reject("expired");
    assert!(!common.exists());
}

#[test]
fn codex_git_requires_the_runner_launch_templates_and_guard_arguments() {
    let tmp = tempfile::tempdir().unwrap();
    let (skill, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let overlay = tmp.path().join("override.toml");
    fs::write(
        &overlay,
        "label = \"codex\"\n[dispatch]\nguard_args = \" --custom\"\n",
    )
    .unwrap();
    cli(&cwd, &skill, "run")
        .arg("--codex-git-writes")
        .arg("--harness-file")
        .arg(&overlay)
        .assert()
        .failure()
        .stderr(contains("built-in Codex"));
    prepare(&cwd, &skill);
    let plan = iteration_dir(&cwd).join("dispatch.json");
    let mut data = read_json(&plan);
    data["harness_descriptor"]["dispatch"]["guard_args"] = "".into();
    fs::write(plan, data.to_string()).unwrap();
    cli(&cwd, &skill, "dispatch")
        .args(["--task-index", "0"])
        .assert()
        .failure()
        .stderr(contains("incomplete --codex-git-writes plan"));
}

#[test]
fn codex_git_default_keeps_the_project_hook_and_workspace_sandbox() {
    let tmp = tempfile::tempdir().unwrap();
    let (skill, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    use predicates::prelude::PredicateBooleanExt;
    cli(&cwd, &skill, "run")
        .assert()
        .success()
        .stderr(contains("full-copy budget").not());
    let plan = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let task = &plan["tasks"][0];
    let root = Path::new(task["eval_root"].as_str().unwrap());
    assert_eq!(
        git(root, &["config", "--local", "maintenance.auto"]),
        "false"
    );
    assert!(plan.get("codex_git_writes").is_none() && task.get("codex_git_dir").is_none());
    assert!(
        plan["harness_descriptor"]["dispatch"]["exec_template"]
            .as_str()
            .unwrap()
            .contains("--sandbox workspace-write")
    );
    assert!(
        Path::new(task["eval_root"].as_str().unwrap())
            .join(".codex/hooks.json")
            .is_file()
    );
}

#[test]
fn codex_git_writes_is_discoverable_at_preparation_and_dispatch() {
    for args in [
        ["run", "--help"],
        ["dispatch", "--help"],
        ["docs", "isolation"],
    ] {
        skill_eval()
            .args(args)
            .assert()
            .success()
            .stdout(contains("--codex-git-writes"));
    }
}

#[test]
fn codex_git_writes_rejects_an_alternate_subject_command() {
    let tmp = tempfile::tempdir().unwrap();
    let (skill, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let overlay = tmp.path().join("inline.toml");
    let initial_subject = serde_json::json!({
        "stdin": "text",
        "exec_template": "fixture{guard_args}{model_arg} > <outputs_dir>/codex-events.jsonl",
    });
    fs::write(&overlay, format!(
        "label = \"codex\"\n[dispatch.initial_subject]\nstdin = \"text\"\nexec_template = '{}'\n",
        initial_subject["exec_template"].as_str().unwrap()
    )).unwrap();

    cli(&cwd, &skill, "run")
        .arg("--codex-git-writes")
        .arg("--harness-file")
        .arg(&overlay)
        .assert()
        .failure()
        .stderr(contains(
            "requires the built-in Codex /dispatch/initial_subject",
        ));
    prepare(&cwd, &skill);
    let plan = iteration_dir(&cwd).join("dispatch.json");
    let mut data = read_json(&plan);
    data["harness_descriptor"]["dispatch"]["initial_subject"] = initial_subject;
    fs::write(plan, data.to_string()).unwrap();
    cli(&cwd, &skill, "dispatch")
        .args(["--task-index", "0"])
        .assert()
        .failure()
        .stderr(contains("incomplete --codex-git-writes plan"));
}

#[test]
fn codex_git_failed_pilot_cannot_turn_into_a_grade() {
    let tmp = tempfile::tempdir().unwrap();
    let (skill, cwd) = setup(tmp.path(), DEFAULT_EVALS);
    let root = prepare(&cwd, &skill);
    let plan = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    let cell = Path::new(plan["tasks"][0]["run_record_path"].as_str().unwrap())
        .parent()
        .unwrap();
    fs::remove_file(root.join(".agents/skills/.write-guard.json")).unwrap();
    cli(&cwd, &skill, "dispatch")
        .args(["--task-index", "0"])
        .assert()
        .failure()
        .stderr(contains("guard marker"));
    cli(&cwd, &skill, "grade")
        .arg("--finalize")
        .assert()
        .success();
    assert!(!cell.join("grading.json").exists());
}
