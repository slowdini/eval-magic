//! The per-eval `starting_state`: a branch the environment starts on and files left uncommitted,
//! applied between `setup` and `baseline_check` and part of the start state the baseline ref names.

use super::env_prep::{envs, record, rev, run_ok};
use super::env_setup::{evals_with_fields, run_fails};
use crate::codebase_support::codebase_repo;
use crate::helpers::*;
use eval_magic::core::layout;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

/// What the declared `src/lib.rs` holds: different from the codebase's own.
const NEW_LIB: &str = "pub fn one() -> u32 { 2 }\n";
const WIP_NOTES: &str = "unfinished thoughts\n";

/// A `codebase` whose source is a git repository on `main`.
fn codebase_from(tmp: &Path) -> Value {
    let origin = codebase_repo(tmp, "origin", "main");
    json!({ "url": wire_path(&origin), "ref": "main" })
}

/// A workspace whose one eval `e1` starts from the codebase and declares `eval_fields`.
fn workspace(tmp: &Path, eval_fields: Value) -> (PathBuf, PathBuf) {
    let config = json!({ "codebase": codebase_from(tmp) });
    setup(tmp, &evals_with_fields(config, eval_fields))
}

/// Write the source of a declared file, beneath the skill's `evals/` directory.
fn write_source(skill_dir: &Path, name: &str, text: &str) {
    let path = skill_dir.join("mr-review/evals").join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// An eval that leaves `src/lib.rs` modified and `notes/wip.md` new, already run.
fn prepared_with_wip(tmp: &Path) -> (PathBuf, PathBuf) {
    let (skill_dir, cwd) = workspace(
        tmp,
        json!({ "starting_state": { "uncommitted_files": ["src/lib.rs", "notes/wip.md"] } }),
    );
    write_source(&skill_dir, "src/lib.rs", NEW_LIB);
    write_source(&skill_dir, "notes/wip.md", WIP_NOTES);
    run_ok(&cwd, &skill_dir);
    (skill_dir, cwd)
}

fn ingest(cwd: &Path, skill_dir: &Path) {
    skill_eval()
        .current_dir(cwd)
        .args(["ingest", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--harness",
            "claude-code",
        ])
        .assert()
        .success();
}

#[test]
fn the_environment_starts_on_the_declared_branch() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = workspace(
        tmp.path(),
        json!({ "starting_state": { "branch": "feature/shopping-list" } }),
    );

    run_ok(&cwd, &skill_dir);

    for env in envs(&cwd) {
        assert_eq!(
            git_stdout(&env, &["branch", "--show-current"]).trim(),
            "feature/shopping-list"
        );
        assert_eq!(
            rev(&env, "main"),
            rev(&env, "feature/shopping-list"),
            "the codebase's own branch stays at the same commit"
        );
        assert_eq!(git_stdout(&env, &["status", "--porcelain"]), "");
        assert_eq!(rev(&env, BASELINE_REF), rev(&env, "HEAD"));
        assert!(
            !env.join(".git/logs").exists(),
            "switching branch leaves no reflog"
        );
    }
}

#[test]
fn uncommitted_files_arrive_modified_untracked_and_unstaged() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = prepared_with_wip(tmp.path());

    for env in envs(&cwd) {
        assert_eq!(
            git_stdout(&env, &["status", "--porcelain", "--untracked-files=all"]),
            " M src/lib.rs\n?? notes/wip.md\n"
        );
        assert_eq!(git_stdout(&env, &["diff", "--cached", "--name-only"]), "");
        assert_eq!(read_str(&env.join("src/lib.rs")), NEW_LIB);
        assert_eq!(read_str(&env.join("notes/wip.md")), WIP_NOTES);
        assert_eq!(
            git_stdout(&env, &["log", "-1", "--format=%s"]).trim(),
            "eval-magic task baseline",
            "nothing was committed"
        );
    }
}

#[test]
fn the_baseline_ref_names_the_tree_the_agent_starts_from() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_skill_dir, cwd) = prepared_with_wip(tmp.path());

    for env in envs(&cwd) {
        assert_eq!(
            git_stdout(&env, &["show", &format!("{BASELINE_REF}:src/lib.rs")]),
            NEW_LIB
        );
        let tree = git_stdout(&env, &["ls-tree", "-r", "--name-only", BASELINE_REF]);
        assert!(tree.lines().any(|name| name == "notes/wip.md"), "{tree}");
        assert_eq!(
            git_stdout(&env, &["log", "-1", "--format=%s", BASELINE_REF]).trim(),
            "eval-magic start state"
        );
        assert_eq!(rev(&env, &format!("{BASELINE_REF}^")), rev(&env, "HEAD"));
        assert_eq!(
            git_stdout(
                &env,
                &["for-each-ref", "--no-merged", BASELINE_REF, "refs/heads"]
            ),
            "",
            "the branch is reachable from the ref, so measurement sees it as unmoved"
        );
    }
}

#[test]
fn only_the_agents_own_edit_is_its_change() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = prepared_with_wip(tmp.path());

    let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
    for task in dispatch["tasks"].as_array().unwrap() {
        write_default_task_result(&cwd, task, "done");
        if task["condition"] == "with_skill" {
            let eval_root = Path::new(task["eval_root"].as_str().unwrap());
            fs::write(eval_root.join("notes/wip.md"), "finished\n").unwrap();
        }
    }
    ingest(&cwd, &skill_dir);

    let with = read_json(
        &layout::cell_dir(&iteration_dir(&cwd), "e1", "with_skill").join("diff-scope.json"),
    );
    assert_eq!(with["files_touched"], 1, "{with}");
    // Named fields, not the whole record: a file entry can carry more than these.
    let files = with["diffs"][0]["files"].as_array().unwrap();
    assert_eq!(
        files.len(),
        1,
        "src/lib.rs, declared and untouched, is not the agent's change: {with}"
    );
    assert_eq!(files[0]["path"], "notes/wip.md", "{with}");
    assert_eq!(files[0]["status"], "modified", "{with}");
    assert_eq!(files[0]["lines_added"], 1, "{with}");
    assert_eq!(files[0]["lines_removed"], 1, "{with}");
    let without = read_json(
        &layout::cell_dir(&iteration_dir(&cwd), "e1", "without_skill").join("diff-scope.json"),
    );
    assert_eq!(
        without["files_touched"], 0,
        "the declared files are the start state, not the control's change: {without}"
    );
}

#[test]
fn declared_files_are_not_handed_to_the_agent_as_overlay_files() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = workspace(
        tmp.path(),
        json!({ "starting_state": { "uncommitted_files": ["handoff-notes.md"] } }),
    );
    write_source(&skill_dir, "handoff-notes.md", WIP_NOTES);

    run_ok(&cwd, &skill_dir);

    let dispatch_path = iteration_dir(&cwd).join("dispatch.json");
    assert!(
        !read_str(&dispatch_path).contains("handoff-notes"),
        "dispatch.json does not list the file"
    );
    for task in read_json(&dispatch_path)["tasks"].as_array().unwrap() {
        let prompt = read_str(&resolve_task_path(&cwd, &task["dispatch_prompt_path"]));
        assert!(
            !prompt.contains("handoff-notes"),
            "the prompt does not point at the file: {prompt}"
        );
    }
    for env in envs(&cwd) {
        assert!(env.join("handoff-notes.md").is_file());
    }
}

#[test]
fn a_gitignored_uncommitted_file_is_still_part_of_the_start_state() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = workspace(
        tmp.path(),
        json!({ "starting_state": { "uncommitted_files": ["build/out.txt"] } }),
    );
    write_source(&skill_dir, "build/out.txt", "someone else's build output\n");

    run_ok(&cwd, &skill_dir);

    for env in envs(&cwd) {
        assert_eq!(
            read_str(&env.join("build/out.txt")),
            "someone else's build output\n"
        );
        assert_eq!(
            git_stdout(&env, &["status", "--porcelain"]),
            "",
            "the codebase's .gitignore still hides it from status"
        );
        let tree = git_stdout(&env, &["ls-tree", "-r", "--name-only", BASELINE_REF]);
        assert!(tree.lines().any(|name| name == "build/out.txt"), "{tree}");
    }
}

#[test]
fn a_branch_name_the_codebase_already_uses_stops_run() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = workspace(
        tmp.path(),
        json!({ "starting_state": { "branch": "main" } }),
    );

    let stderr = run_fails(&cwd, &skill_dir);

    for needle in [
        "could not apply starting_state in eval 'e1', with_skill",
        "already exists",
    ] {
        assert!(stderr.contains(needle), "{needle}: {stderr}");
    }
    assert!(
        !iteration_dir(&cwd).join("env-prep.json").exists(),
        "a failed starting_state writes no record"
    );
}

#[test]
fn an_invalid_branch_name_fails_before_anything_is_built() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = workspace(
        tmp.path(),
        json!({ "starting_state": { "branch": "a..b" } }),
    );

    let stderr = run_fails(&cwd, &skill_dir);

    for needle in [
        "eval 'e1': starting_state.branch \"a..b\" is rejected by git",
        "not a valid branch name",
    ] {
        assert!(stderr.contains(needle), "{needle}: {stderr}");
    }
    assert!(!iteration_dir(&cwd).exists(), "no iteration was created");
}

#[test]
fn a_missing_uncommitted_source_fails_before_anything_is_built() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = workspace(
        tmp.path(),
        json!({ "starting_state": { "uncommitted_files": ["notes/wip.md"] } }),
    );

    let stderr = run_fails(&cwd, &skill_dir);

    assert!(
        stderr.contains("starting_state file not found: "),
        "{stderr}"
    );
    assert!(stderr.contains("notes/wip.md"), "{stderr}");
    assert!(!iteration_dir(&cwd).exists(), "no iteration was created");
}

#[test]
fn starting_state_is_applied_after_setup_and_before_the_baseline_check() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = workspace(
        tmp.path(),
        json!({
            "setup": { "command": fixture(&["--write", "wip.md", "--text", "from setup"]) },
            "starting_state": { "uncommitted_files": ["wip.md"] },
            "baseline_check": {
                "command": fixture(&["--require-file-text", "wip.md", "from state"]),
            },
        }),
    );
    write_source(&skill_dir, "wip.md", "from state");

    run_ok(&cwd, &skill_dir);

    for env in envs(&cwd) {
        assert_eq!(
            read_str(&env.join("wip.md")),
            "from state",
            "the copy ran after setup, so setup could not overwrite it"
        );
    }
    for entry in record(&cwd)["envs"].as_array().unwrap() {
        assert_eq!(entry["setup"]["passed"], true, "{entry}");
        assert_eq!(
            entry["baseline_check"]["passed"], true,
            "the check saw the declared file, not setup's: {entry}"
        );
    }
}

#[test]
fn the_record_names_what_each_environment_started_with() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = workspace(
        tmp.path(),
        json!({
            "starting_state": {
                "branch": "feature/shopping-list",
                "uncommitted_files": ["src/lib.rs"],
            },
        }),
    );
    write_source(&skill_dir, "src/lib.rs", NEW_LIB);

    let outcome = run_ok(&cwd, &skill_dir);

    let record = record(&cwd);
    let recorded = record["envs"].as_array().unwrap();
    assert_eq!(recorded.len(), 2);
    for (entry, condition) in recorded.iter().zip(["with_skill", "without_skill"]) {
        assert_eq!(entry["condition"], condition);
        assert_eq!(
            entry["starting_state"],
            json!({ "branch": "feature/shopping-list", "uncommitted_files": ["src/lib.rs"] })
        );
        assert!(entry.get("setup").is_none(), "{entry}");
        assert!(entry.get("baseline_check").is_none(), "{entry}");
    }
    assert!(
        !outcome.stdout.contains("env prep"),
        "starting_state is instant and prints no progress line: {}",
        outcome.stdout
    );
}

#[test]
fn an_eval_without_starting_state_is_left_alone() {
    let tmp = tempfile::TempDir::new().unwrap();
    let evals = json!({
        "skill_name": "mr-review",
        "codebase": codebase_from(tmp.path()),
        "evals": [
            {
                "id": "e1",
                "prompt": "continue the work",
                "expected_output": "done",
                "starting_state": { "branch": "feature/shopping-list" },
            },
            { "id": "e2", "prompt": "start fresh", "expected_output": "done" },
        ],
    });
    let (skill_dir, cwd) = setup(tmp.path(), &evals.to_string());

    run_ok(&cwd, &skill_dir);

    for condition in ["with_skill", "without_skill"] {
        let started = cli_env_dir(&cwd, "g1", condition);
        assert_eq!(
            git_stdout(&started, &["branch", "--show-current"]).trim(),
            "feature/shopping-list"
        );
        let untouched = cli_env_dir(&cwd, "g2", condition);
        assert_eq!(
            git_stdout(&untouched, &["branch", "--show-current"]).trim(),
            "main"
        );
        assert_eq!(rev(&untouched, BASELINE_REF), rev(&untouched, "HEAD"));
    }
    let record = record(&cwd);
    let recorded = record["envs"].as_array().unwrap();
    assert_eq!(recorded.len(), 2, "only e1's environments: {record}");
    assert!(recorded.iter().all(|entry| entry["eval_id"] == "e1"));
}

#[test]
fn starting_state_composes_with_files_commit() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd) = workspace(
        tmp.path(),
        json!({
            "files": ["TASK.md"],
            "files_commit": {
                "message": "refactor: rework tasks",
                "author": "Priya Raman <priya@example.com>",
                "date": "2026-03-02T16:40:00Z",
            },
            "starting_state": { "uncommitted_files": ["notes/wip.md"] },
        }),
    );
    write_source(&skill_dir, "TASK.md", "Finish the shopping list.\n");
    write_source(&skill_dir, "notes/wip.md", WIP_NOTES);

    run_ok(&cwd, &skill_dir);

    for env in envs(&cwd) {
        assert_eq!(
            git_stdout(&env, &["log", "-1", "--format=%s", "HEAD"]).trim(),
            "refactor: rework tasks"
        );
        assert_eq!(
            git_stdout(&env, &["show", "--name-only", "--format=", "HEAD"]).trim(),
            "TASK.md",
            "the overlay commit holds the committed file alone"
        );
        assert_eq!(
            git_stdout(&env, &["status", "--porcelain", "--untracked-files=all"]),
            "?? notes/wip.md\n"
        );
        assert_eq!(rev(&env, &format!("{BASELINE_REF}^")), rev(&env, "HEAD"));
    }
}
