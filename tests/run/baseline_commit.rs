//! `files_commit` records an eval's overlay as its own commit, with the runner's
//! files in a separate `eval-magic task baseline` commit directly beneath it
//! (issue #356).

use crate::codebase_support::{codebase_repo, commit, git};
use crate::helpers::*;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

const SUBJECT: &str = "refactor(app): print a greeting";
const MESSAGE: &str = "refactor(app): print a greeting\n\nKeeps the entry point in one place.";
const DATE: &str = "2026-03-02T16:40:00-05:00";

fn files_commit() -> Value {
    json!({
        "message": MESSAGE,
        "author": "Priya Raman <priya@example.com>",
        "date": DATE,
    })
}

fn eval(id: &str, files: &[&str], files_commit: Option<Value>) -> Value {
    let mut eval = json!({
        "id": id,
        "prompt": "add a function",
        "expected_output": "a function",
        "files": files,
    });
    if let Some(files_commit) = files_commit {
        eval["files_commit"] = files_commit;
    }
    eval
}

fn run_no_guard(cwd: &Path, skill_dir: &Path) {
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
        .assert()
        .success();
}

/// Write the overlay sources every fixture shares under the skill's `evals/`.
fn write_overlay_sources(skill_dir: &Path) {
    let evals = skill_dir.join("mr-review/evals");
    fs::create_dir_all(evals.join("src")).unwrap();
    fs::create_dir_all(evals.join("build")).unwrap();
    fs::write(evals.join("TASK.md"), "task\n").unwrap();
    fs::write(
        evals.join("src/main.rs"),
        "fn main() { println!(\"hi\"); }\n",
    )
    .unwrap();
    fs::write(evals.join("build/gen.txt"), "generated\n").unwrap();
}

/// A codebase with real history that ignores `build/`, an eval overlaying a
/// tracked file, a new file and a gitignored file, and the prepared run.
fn prepared_run(root: &Path) -> (PathBuf, PathBuf) {
    let origin = codebase_repo(root, "origin", "main");
    let config = json!({
        "skill_name": "mr-review",
        "codebase": { "url": wire_path(&origin), "ref": "main" },
        "evals": [eval("e1", &["TASK.md", "src/main.rs", "build/gen.txt"], Some(files_commit()))],
    });
    let (skill_dir, cwd) = setup(root, &config.to_string());
    write_overlay_sources(&skill_dir);
    run_no_guard(&cwd, &skill_dir);
    (skill_dir, cwd)
}

/// Sorted file names `git show --name-only` lists for `rev`.
fn names(env: &Path, rev: &str) -> Vec<String> {
    let mut listed: Vec<String> = git(env, &["show", "--name-only", "--format=", rev])
        .lines()
        .map(str::to_string)
        .collect();
    listed.sort();
    listed
}

fn tree_names(env: &Path, rev: &str) -> Vec<String> {
    git(env, &["ls-tree", "-r", "--name-only", rev])
        .lines()
        .map(str::to_string)
        .collect()
}

const CONDITIONS: [&str; 2] = ["with_skill", "without_skill"];

/// The runner makes two commits when `files_commit` is declared; clearing the
/// reflog must come after both, and must leave the commits themselves alone.
#[test]
fn a_files_commit_env_has_no_reflog_and_keeps_both_commits() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = prepared_run(tmp.path());

    for condition in CONDITIONS {
        let env = cli_env_dir(&cwd, "g1", condition);
        assert!(
            !env.join(".git/logs").exists(),
            "{condition}: the env must start with no reflog"
        );
        assert_eq!(
            files_naming(&env.join(".git"), &[".codebase"]),
            Vec::<String>::new(),
            "{condition}: nothing under .git may spell the codebase cache path"
        );
        assert_eq!(
            git(&env, &["log", "-1", "--format=%s"]),
            SUBJECT,
            "{condition}"
        );
        assert!(
            git(&env, &["rev-list", "--count", "HEAD"])
                .parse::<u32>()
                .unwrap()
                >= 2,
            "{condition}: the framework and overlay commits stay in history"
        );
    }
}

#[test]
fn files_commit_makes_the_overlay_the_newest_commit_under_the_suppliers_identity() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = prepared_run(tmp.path());

    for condition in CONDITIONS {
        let env = cli_env_dir(&cwd, "g1", condition);
        assert_eq!(
            git(&env, &["log", "-1", "--format=%an|%ae|%aI|%cn|%ce|%cI|%s"]),
            format!(
                "Priya Raman|priya@example.com|{DATE}|Priya Raman|priya@example.com|{DATE}|{SUBJECT}"
            ),
            "{condition}"
        );
        assert_eq!(
            git(&env, &["log", "-1", "--format=%b"]),
            "Keeps the entry point in one place.",
            "{condition}"
        );
        assert_eq!(
            names(&env, "HEAD"),
            ["TASK.md", "build/gen.txt", "src/main.rs"],
            "{condition}"
        );
    }
}

#[test]
fn the_framework_commit_sits_beneath_the_overlay_commit_in_both_arms() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = prepared_run(tmp.path());

    for condition in CONDITIONS {
        let env = cli_env_dir(&cwd, "g1", condition);
        assert_eq!(
            git(&env, &["rev-list", "--count", "HEAD"]),
            "4",
            "{condition}"
        );
        assert_eq!(
            git(&env, &["log", "-1", "--format=%an|%ae|%aI|%s", "HEAD~1"]),
            format!("eval-magic|eval-magic@localhost|{DATE}|eval-magic task baseline"),
            "{condition}"
        );
        assert_eq!(
            git(&env, &["log", "-1", "--format=%s", "HEAD~2"]),
            "second",
            "{condition}"
        );
        assert_eq!(
            git(&env, &["show", "HEAD~1:src/main.rs"]),
            "fn main() {}",
            "the overlaid file keeps the codebase's content beneath the overlay commit"
        );

        let beneath = tree_names(&env, "HEAD~1");
        for overlay in ["TASK.md", "build/gen.txt"] {
            assert!(
                !beneath.iter().any(|name| name == overlay),
                "{condition}: {overlay} leaked into the framework commit: {beneath:?}"
            );
        }

        let framework = names(&env, "HEAD~1");
        for name in &framework {
            assert!(
                !["TASK.md", "src/main.rs", "build/gen.txt"].contains(&name.as_str()),
                "{condition}: overlay path {name} in the framework commit: {framework:?}"
            );
            assert!(
                name.starts_with(".claude/"),
                "{condition}: {name} is not a runner-placed path: {framework:?}"
            );
        }
        if condition == "with_skill" {
            assert!(
                framework
                    .iter()
                    .any(|name| name.starts_with(".claude/skills/")),
                "the staged skill is in the framework commit: {framework:?}"
            );
        }

        assert_eq!(
            git(&env, &["status", "--porcelain", "--untracked-files=all"]),
            "",
            "{condition}"
        );
    }
}

#[test]
fn files_commit_keeps_the_baseline_ref_at_head_with_every_local_branch_reachable() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = prepared_run(tmp.path());

    for condition in CONDITIONS {
        let env = cli_env_dir(&cwd, "g1", condition);
        assert_eq!(
            git(&env, &["log", "-1", "--format=%s"]),
            SUBJECT,
            "{condition}: HEAD is the overlay commit"
        );
        assert_eq!(
            git(&env, &["rev-parse", "refs/eval-magic/baseline"]),
            git(&env, &["rev-parse", "HEAD"]),
            "{condition}"
        );
        let branches = git(&env, &["for-each-ref", "--format=%(refname)", "refs/heads"]);
        let branches: Vec<&str> = branches.lines().collect();
        assert!(branches.contains(&"refs/heads/main"), "{branches:?}");
        for branch in branches {
            // `git()` panics on a non-zero exit, which is the assertion.
            git(
                &env,
                &[
                    "merge-base",
                    "--is-ancestor",
                    branch,
                    "refs/eval-magic/baseline",
                ],
            );
        }
    }
}

#[test]
fn a_gitignored_overlay_file_is_committed_in_the_overlay_commit_and_absent_beneath() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = prepared_run(tmp.path());

    for condition in CONDITIONS {
        let env = cli_env_dir(&cwd, "g1", condition);
        assert_eq!(
            names(&env, "HEAD"),
            ["TASK.md", "build/gen.txt", "src/main.rs"],
            "{condition}: the overlay commit holds the gitignored file too"
        );
        assert!(
            tree_names(&env, "HEAD").contains(&"build/gen.txt".to_string()),
            "{condition}: the gitignored overlay file is in the overlay commit"
        );
        assert!(
            !tree_names(&env, "HEAD~1").contains(&"build/gen.txt".to_string()),
            "{condition}: and not beneath it"
        );
    }
}

#[test]
fn a_source_without_history_gets_a_root_framework_commit_and_the_overlay_commit_on_top() {
    let tmp = tempfile::TempDir::new().unwrap();
    let config = json!({
        "skill_name": "mr-review",
        "evals": [eval("e1", &["TASK.md"], Some(files_commit()))],
    });
    let (skill_dir, cwd) = setup(tmp.path(), &config.to_string());
    write_overlay_sources(&skill_dir);
    run_no_guard(&cwd, &skill_dir);

    for condition in CONDITIONS {
        let env = cli_env_dir(&cwd, "g1", condition);
        assert_eq!(
            git(&env, &["rev-list", "--count", "HEAD"]),
            "2",
            "{condition}"
        );
        assert_eq!(
            git(&env, &["rev-list", "--max-parents=0", "HEAD"]),
            git(&env, &["rev-parse", "HEAD~1"]),
            "{condition}: the framework commit is the root"
        );
        assert_eq!(
            git(&env, &["log", "-1", "--format=%s", "HEAD~1"]),
            "eval-magic task baseline",
            "{condition}"
        );
        let beneath = tree_names(&env, "HEAD~1");
        assert!(beneath.contains(&"README.md".to_string()), "{beneath:?}");
        assert!(!beneath.contains(&"TASK.md".to_string()), "{beneath:?}");
        assert_eq!(names(&env, "HEAD"), ["TASK.md"], "{condition}");
    }
}

#[test]
fn files_commit_applies_only_to_the_eval_that_declares_it() {
    let tmp = tempfile::TempDir::new().unwrap();
    let origin = codebase_repo(tmp.path(), "origin", "main");
    let config = json!({
        "skill_name": "mr-review",
        "codebase": { "url": wire_path(&origin), "ref": "main" },
        "evals": [
            eval("e1", &["TASK.md"], Some(files_commit())),
            eval("e2", &["TASK.md"], None),
        ],
    });
    let (skill_dir, cwd) = setup(tmp.path(), &config.to_string());
    write_overlay_sources(&skill_dir);
    run_no_guard(&cwd, &skill_dir);

    let declared = cli_env_dir(&cwd, "g1", "with_skill");
    assert_eq!(git(&declared, &["rev-list", "--count", "HEAD"]), "4");

    let plain = cli_env_dir(&cwd, "g2", "with_skill");
    assert_eq!(git(&plain, &["rev-list", "--count", "HEAD"]), "3");
    assert_eq!(
        git(&plain, &["log", "-1", "--format=%s"]),
        "eval-magic task baseline"
    );
    assert_eq!(
        git(&plain, &["log", "-1", "--format=%aI"]).replace("+00:00", "Z"),
        "2000-01-01T00:00:00Z"
    );
}

#[test]
fn a_nested_repository_overlay_is_committed_as_a_gitlink_in_the_overlay_commit() {
    let tmp = tempfile::TempDir::new().unwrap();
    let origin = codebase_repo(tmp.path(), "origin", "main");
    let config = json!({
        "skill_name": "mr-review",
        "codebase": { "url": wire_path(&origin), "ref": "main" },
        "evals": [eval("e1", &["vendor"], Some(files_commit()))],
    });
    let (skill_dir, cwd) = setup(tmp.path(), &config.to_string());
    let vendor = skill_dir.join("mr-review/evals/vendor");
    fs::create_dir_all(&vendor).unwrap();
    git(
        &vendor,
        &["init", "--quiet", "--initial-branch", "nested", "."],
    );
    fs::write(vendor.join("source.txt"), "nested\n").unwrap();
    commit(&vendor, "nested baseline");
    run_no_guard(&cwd, &skill_dir);

    for condition in CONDITIONS {
        let env = cli_env_dir(&cwd, "g1", condition);
        assert_eq!(names(&env, "HEAD"), ["vendor"], "{condition}");
        assert!(
            git(&env, &["ls-tree", "HEAD", "vendor"]).starts_with("160000 commit"),
            "{condition}"
        );
        assert!(
            !tree_names(&env, "HEAD~1")
                .iter()
                .any(|name| name == "vendor"),
            "{condition}: the nested repository is not beneath the overlay commit"
        );
        assert_eq!(
            git(&env, &["status", "--porcelain", "--untracked-files=all"]),
            "",
            "{condition}"
        );
        assert!(env.join("vendor/source.txt").exists(), "{condition}");
    }
}
