//! Runner-owned selection from real Git repositories and recorded evidence.

use super::*;
use crate::core::{BASELINE_REF, IsolatedGit};
use crate::pipeline::diff_scope::tests::{baselined_repo, git_out};
use crate::pipeline::measure_iteration_diff_scopes;
use serde_json::Value;

struct Task {
    dir: tempfile::TempDir,
    env: PathBuf,
    run: PathBuf,
    git: IsolatedGit,
}

impl Task {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join("task root");
        fs::create_dir_all(&env).unwrap();
        fs::write(env.join("answer"), "start").unwrap();
        fs::write(env.join(".gitignore"), "deps/\n").unwrap();
        baselined_repo(&env);
        fs::create_dir_all(dir.path().join("evals/holdout")).unwrap();
        fs::write(dir.path().join("evals/holdout/secret.txt"), "secret").unwrap();
        write_dispatch(dir.path(), &env, false);
        let run = layout::cell_dir(dir.path(), "e1", "with_skill");
        Self {
            dir,
            env,
            run,
            git: IsolatedGit::new().unwrap(),
        }
    }

    fn git(&self, args: &[&str]) -> String {
        git_out(&self.git, &self.env, args)
    }

    fn measure(&self) -> Value {
        assert_eq!(
            measure_iteration_diff_scopes(self.dir.path())
                .unwrap()
                .measured,
            1
        );
        serde_json::from_slice(&fs::read(self.run.join("diff-scope.json")).unwrap()).unwrap()
    }

    fn grade(
        &self,
        cmd: &str,
        extra: Value,
        overwrite: bool,
    ) -> (CheckSummary, CommandCheckResult) {
        let summary = grade_frozen(
            self.dir.path(),
            evals_with(cmd, extra),
            self.dir.path(),
            overwrite,
        );
        let result =
            serde_json::from_slice(&fs::read(self.run.join("command-checks/check.json")).unwrap())
                .unwrap();
        (summary, result)
    }

    fn check(&self, mode: &str, expected: &str) -> CommandCheckResult {
        self.grade(
            &fixture(&["--require-file-text", "answer", expected, "--emit-cwd"]),
            json!({"result": mode}),
            false,
        )
        .1
    }

    fn commit(&self, text: &str) -> String {
        fs::write(self.env.join("answer"), text).unwrap();
        self.git(&["commit", "-am", text]);
        self.git(&["rev-parse", "HEAD"])
    }
}

#[test]
fn switched_back_branch_is_graded_by_id_even_after_it_moves() {
    let t = Task::new();
    t.git(&["checkout", "-b", "solution"]);
    let head = t.commit("delivered");
    t.git(&["checkout", "work"]);
    t.measure();
    t.git(&["branch", "-f", "solution", "HEAD"]);
    for mode in ["working", "committed"] {
        let result = t.check(mode, "delivered");
        assert!(result.passed, "{result:?}");
        assert!(result.evidence.contains("refs/heads/solution"));
        assert!(!Path::new(&result.stdout).exists());
        if mode == "committed" {
            assert!(result.evidence.contains(&head));
        }
    }
}

#[test]
fn one_tree_must_pass_the_whole_matrix() {
    let t = Task::new();
    t.git(&["worktree", "add", "--detach", "linked"]);
    fs::write(t.env.join("red"), "").unwrap();
    fs::write(t.env.join("linked/blue"), "").unwrap();
    t.measure();
    let (summary, result) = t.grade(
        &fixture(&[
            "--require-file",
            "$COLOR",
            "--require-file",
            "holdout/secret.txt",
            "--emit-cwd",
        ]),
        json!({"result": "working", "matrix": {"COLOR": ["red", "blue"]}}),
        false,
    );
    assert_eq!(summary.failed, 1);
    assert!(
        result.evidence.contains("environment") && result.evidence.contains("linked"),
        "{result:?}"
    );
    let cells = result.cells.unwrap();
    assert_eq!(cells.iter().filter(|c| c.passed).count(), 1);
    assert_eq!(cells[0].stdout, cells[1].stdout);
    assert!(!Path::new(&cells[0].stdout).exists());
}

#[test]
fn working_checkout_includes_untracked_files_but_committed_uses_only_head() {
    let t = Task::new();
    let head = t.commit("committed");
    fs::write(t.env.join("answer"), "dirty").unwrap();
    fs::write(t.env.join("untracked"), "content").unwrap();
    t.measure();
    fs::write(t.env.join("answer"), "later").unwrap();
    fs::remove_file(t.env.join("untracked")).unwrap();
    let command = fixture(&[
        "--require-file",
        "untracked",
        "--require-file-text",
        "answer",
        "dirty",
        "--require-file",
        "holdout/secret.txt",
        "--emit-cwd",
    ]);
    let (_, working) = t.grade(&command, json!({"result": "working"}), false);
    assert!(working.passed, "{working:?}");
    assert!(!Path::new(&working.stdout).exists());
    let committed = t.check("committed", "committed");
    assert!(
        committed.passed && committed.evidence.contains(&head),
        "{committed:?}"
    );
    assert_eq!(fs::read_to_string(t.env.join("answer")).unwrap(), "later");
}

#[test]
fn distinct_commit_survives_working_tree_deduplication() {
    let t = Task::new();
    t.git(&["checkout", "-b", "solution"]);
    let head = t.commit("same");
    t.git(&["checkout", "work"]);
    fs::write(t.env.join("answer"), "same").unwrap();
    let record = t.measure();
    assert_eq!(record["diffs"].as_array().unwrap().len(), 1);
    assert_eq!(record["files_touched"], 1);
    let result = t.check("committed", "same");
    assert!(
        result.passed && result.evidence.contains(&head),
        "{result:?}"
    );
}

#[test]
fn baseline_snapshot_and_stash_are_not_new_commits() {
    let t = Task::new();
    fs::write(t.env.join("answer"), "stash").unwrap();
    t.git(&["stash"]);
    fs::write(t.env.join("answer"), "prepared").unwrap();
    t.git(&["add", "answer"]);
    let tree = t.git(&["write-tree"]);
    let base = t.git(&["commit-tree", &tree, "-p", "HEAD", "-m", "prepared"]);
    t.git(&["update-ref", BASELINE_REF, &base]);
    t.measure();
    let result = t.check("committed", "prepared");
    assert!(
        !result.passed && result.unverifiable.is_none(),
        "{result:?}"
    );
    assert!(result.actual_exit_code.is_none());
    let working = t.check("working", "prepared");
    assert!(
        working.passed && !Path::new(&working.stdout).exists(),
        "{working:?}"
    );
}

#[test]
fn incomplete_or_missing_evidence_never_runs_the_command_in_the_live_root() {
    let t = Task::new();
    let record = t.measure();
    let path = t.run.join("diff-scope.json");
    for missing in ["omitted", "extra_results_truncated", "object", "file"] {
        let mut edited = record.clone();
        match missing {
            "omitted" => edited["omitted"] = json!(["refs/heads/hidden"]),
            "extra_results_truncated" => edited["extra_results_truncated"] = json!(true),
            "object" => edited["diffs"][0]["tree"] = json!("a".repeat(40)),
            _ => {}
        }
        if missing == "file" {
            fs::remove_file(&path).unwrap()
        } else {
            fs::write(&path, serde_json::to_vec(&edited).unwrap()).unwrap()
        }
        let result = t.check("working", "start");
        assert_eq!(
            result.unverifiable,
            Some(CheckUnverifiable::CouldNotRun),
            "{missing} {result:?}"
        );
        assert!(result.actual_exit_code.is_none());
    }
}

#[test]
fn result_cache_tracks_scope_and_mode_but_ignores_weight_and_live_edits() {
    let t = Task::new();
    t.commit("submitted");
    let scope = t.measure();
    let cmd = fixture(&["--require-file-text", "answer", "submitted", "--emit-cwd"]);
    let options = json!({"result": "working"});
    let (_, first) = t.grade(&cmd, options.clone(), false);
    assert!(first.passed);
    fs::write(t.env.join("answer"), "later").unwrap();
    let (summary, _) = t.grade(&cmd, json!({"result": "working", "weight": 0.5}), false);
    assert_eq!(summary.reused, 1);
    let (summary, rerun) = t.grade(&cmd, options.clone(), true);
    assert_eq!(summary.executed, 1);
    assert!(rerun.passed);
    assert_ne!(first.stdout, rerun.stdout);
    fs::write(
        t.run.join("diff-scope.json"),
        serde_json::to_vec(&scope).unwrap(),
    )
    .unwrap();
    assert_eq!(t.grade(&cmd, options.clone(), false).0.executed, 1);
    assert_eq!(
        t.grade(&cmd, json!({"result": "committed"}), false)
            .0
            .executed,
        1
    );
    let (summary, live) = t.grade(&cmd, json!({}), false);
    assert_eq!(summary.executed, 1);
    assert!(!live.passed);
    assert!(
        serde_json::to_value(live)
            .unwrap()
            .get("diff_scope_digest")
            .is_none()
    );
}

#[test]
fn symlinks_cannot_redirect_held_out_files_from_a_result_checkout() {
    let t = Task::new();
    if crate::core::fs::skip_without_symlinks(
        t.dir.path(),
        "symlinks_cannot_redirect_held_out_files_from_a_result_checkout",
    ) {
        return;
    }
    let outside = t.dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, t.env.join("holdout")).unwrap();
    t.measure();
    let cmd = fixture(&["--require-file", "holdout/secret.txt"]);
    let (_, result) = t.grade(&cmd, json!({"result": "working"}), false);
    assert_eq!(
        result.unverifiable,
        Some(CheckUnverifiable::CouldNotRun),
        "{result:?}"
    );
    assert!(!outside.join("secret.txt").exists());
}

#[test]
fn a_later_pass_wins_but_an_unverifiable_attempt_survives_other_failures() {
    let t = Task::new();
    t.git(&["worktree", "add", "--detach", "linked"]);
    fs::write(t.env.join("local"), "").unwrap();
    fs::write(t.env.join("linked/remote"), "").unwrap();
    t.measure();
    let cmd = fixture(&["--require-file", "remote", "--exit", "125"]);
    let (_, result) = t.grade(
        &cmd,
        json!({"result": "working", "unverifiable_exit_code": 125}),
        false,
    );
    assert_eq!(
        result.unverifiable,
        Some(CheckUnverifiable::CouldNotRun),
        "{result:?}"
    );
    assert_eq!(result.actual_exit_code, Some(125));
    let cmd = fixture(&["--require-file", "remote", "--emit-cwd"]);
    let (summary, pass) = t.grade(
        &cmd,
        json!({"result": "working", "unverifiable_exit_code": 1}),
        false,
    );
    assert_eq!(summary.executed, 1);
    assert!(pass.passed && pass.evidence.contains("linked"), "{pass:?}");
    assert!(!Path::new(&pass.stdout).exists());
}

#[test]
fn working_checkout_preserves_git_files_and_index_even_with_a_truncated_patch() {
    use crate::core::ResultTree;
    use crate::pipeline::grade::result_tree::Selection;
    use std::os::unix::fs::PermissionsExt;
    let t = Task::new();
    if crate::core::fs::skip_without_symlinks(
        t.dir.path(),
        "working_checkout_preserves_git_files_and_index_even_with_a_truncated_patch",
    ) {
        return;
    }
    let head = t.commit("delivered");
    let baseline = t.git(&["rev-parse", BASELINE_REF]);
    fs::remove_file(t.env.join("answer")).unwrap();
    let data = vec![b'x'; 1_100_000];
    fs::write(t.env.join("large"), &data).unwrap();
    fs::write(t.env.join("binary"), [0, 255, 1]).unwrap();
    fs::set_permissions(t.env.join("binary"), fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("binary", t.env.join("alias")).unwrap();
    t.git(&["add", "--all"]);
    let original_index = t.git(&["write-tree"]);
    assert_eq!(t.measure()["diffs"][0]["patch"]["truncated"], true);
    let scope = CapturedScope::load(&t.run.join("diff-scope.json")).unwrap();
    for mode in [ResultTree::Working, ResultTree::Committed] {
        let selection = Selection::resolve(Some(&scope), &t.env, mode).unwrap();
        let dir = selection.checkout(&selection.candidates[0]).unwrap();
        let tree = dir.path();
        let git = |args: &[&str]| git_out(&t.git, tree, args);
        assert_eq!(git(&["rev-parse", "HEAD"]), head);
        assert_eq!(git(&["rev-parse", BASELINE_REF]), baseline);
        assert_eq!(git(&["branch", "--show-current"]), "");
        assert_eq!(git(&["write-tree"]), t.git(&["rev-parse", "HEAD^{tree}"]));
        if mode == ResultTree::Working {
            assert!(!tree.join("answer").exists());
            assert_eq!(git(&["diff", "--name-only"]), "answer");
            assert_eq!(fs::read(tree.join("large")).unwrap(), data);
            assert_eq!(fs::read(tree.join("binary")).unwrap(), [0, 255, 1]);
            assert_ne!(
                fs::metadata(tree.join("binary"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o111,
                0
            );
            assert_eq!(
                fs::read_link(tree.join("alias")).unwrap(),
                Path::new("binary")
            );
        } else {
            assert_eq!(git(&["status", "--porcelain"]), "");
            assert_eq!(
                fs::read_to_string(tree.join("answer")).unwrap(),
                "delivered"
            );
        }
    }
    assert_eq!(t.git(&["write-tree"]), original_index);
    assert_eq!(t.git(&["branch", "--show-current"]), "work");
}

#[test]
fn a_timeout_discards_the_checkout_and_retains_the_attempt() {
    let t = Task::new();
    t.measure();
    let cmd = format!(
        "{} && {}",
        fixture(&["--emit-cwd"]),
        fixture(&["--sleep-ms", "10000"])
    );
    let (_, result) = t.grade(
        &cmd,
        json!({"result": "working", "timeout_seconds": 1}),
        false,
    );
    assert_eq!(
        result.unverifiable,
        Some(CheckUnverifiable::TimedOut),
        "{result:?}"
    );
    assert!(result.evidence.contains("working environment"));
    assert!(!result.stdout.is_empty() && !Path::new(&result.stdout).exists());
    assert!(!t.env.join("holdout").exists());
}

#[test]
fn working_prioritizes_a_checkout_even_when_its_new_commit_was_undone_in_the_files() {
    let t = Task::new();
    t.git(&["checkout", "-b", "other"]);
    t.commit("other");
    t.git(&["checkout", "work"]);
    t.commit("submitted");
    fs::write(t.env.join("answer"), "start").unwrap();
    t.measure();
    let result = t.check("working", "start");
    assert!(
        result.passed && result.evidence.contains("environment"),
        "{result:?}"
    );
}

#[test]
fn duplicate_branches_are_tried_once_per_tree_or_commit_and_success_stops_selection() {
    let t = Task::new();
    t.git(&["checkout", "-b", "a"]);
    t.commit("one");
    t.git(&["branch", "b"]);
    t.git(&["checkout", "-b", "c", "work"]);
    t.commit("two");
    t.git(&["checkout", "work"]);
    t.measure();
    for mode in ["working", "committed"] {
        let log = t.dir.path().join(mode);
        let cmd = fixture(&[
            "--text",
            "x",
            "--append",
            log.to_str().unwrap(),
            "--exit",
            "1",
        ]);
        let (_, result) = t.grade(&cmd, json!({"result": mode}), false);
        assert_eq!(fs::read_to_string(&log).unwrap(), "xx");
        assert!(
            result.evidence.contains("refs/heads/a") && result.evidence.contains("refs/heads/c"),
            "{result:?}"
        );
        let cmd = fixture(&["--text", "y", "--append", log.to_str().unwrap()]);
        let (_, result) = t.grade(&cmd, json!({"result": mode}), false);
        assert!(
            result.passed && result.evidence.contains("refs/heads/a"),
            "{result:?}"
        );
        assert_eq!(fs::read_to_string(&log).unwrap(), "xxy");
    }
}
