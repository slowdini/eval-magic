//! The start state of a task environment: what the agent finds when it begins.
//!
//! `refs/eval-magic/baseline` names the tree every measurement is the difference from. When
//! nothing runs after the repository is established, that is the baseline commit and the ref
//! equals `HEAD`. A preparation command can leave files behind (a `node_modules/` directory,
//! generated code), and an eval's `starting_state` can put a branch and uncommitted files in
//! place. Those belong to the start state rather than to the agent's change, so the ref is moved
//! to a commit holding them.

use std::path::Path;

use super::git::{BASELINE_EMAIL, BASELINE_NAME, run_checked};
use crate::core::fs::copy_entry_materialized;
use crate::core::{BASELINE_REF, IsolatedGit};

/// Message of the commit [`capture_baseline_ref`] makes when the working tree differs from `HEAD`.
pub(super) const START_STATE_MESSAGE: &str = "eval-magic start state";

/// Create `branch` at `HEAD` and switch to it, then copy each `(destination, source)` pair into
/// the working tree. The copies are left unstaged: a path the codebase has shows as modified,
/// a new path as untracked. Returns the error text for the caller to wrap.
pub(super) fn apply_starting_state(
    root: &Path,
    git: &IsolatedGit,
    branch: Option<&str>,
    copies: &[(String, String)],
) -> Result<(), String> {
    if let Some(branch) = branch {
        run_checked(git, root, &["checkout", "-q", "-b", branch], &[])?;
    }
    for (destination, source) in copies {
        copy_entry_materialized(Path::new(source), &root.join(destination))
            .map_err(|error| format!("could not copy {destination}: {error}"))?;
    }
    Ok(())
}

/// Ask git whether `branch` is a usable branch name. The error is git's own message.
///
/// Needs no repository, but goes through [`IsolatedGit`] so the operator's git configuration
/// does not apply.
pub(super) fn validate_branch_name(branch: &str) -> Result<(), String> {
    let git = IsolatedGit::new()?;
    let output = git.run(
        &std::env::temp_dir(),
        &["check-ref-format", "--branch", branch],
        &[],
    );
    if output.status == Some(0) {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(match stderr.trim() {
        "" => format!("git check-ref-format rejected {branch:?}"),
        detail => detail.to_string(),
    })
}

/// Point [`BASELINE_REF`] at the working tree as the agent will find it. Returns whether the ref
/// moved. Prints nothing.
///
/// This does what `measure_task_diff` does to measure an environment: a scratch index seeded
/// from the baseline ref, brought up to the working tree with an unforced `add --all`, written
/// out as a tree. The codebase's own ignore rules and `.git/info/exclude` therefore hold, so
/// ignored build output never enters the start state, exactly as it never enters a measurement.
/// A path the runner force-added is already tracked by the seed and stays measured.
///
/// `forced_paths` are the exception: the destinations of an eval's `uncommitted_files`. Those
/// that exist are added with `--force`, so a declared file the codebase ignores is still part of
/// the start state, and being tracked by the ref from then on it stays measured. A path that no
/// longer exists (a check can delete files) is skipped.
///
/// The target is `HEAD` itself when that tree equals the working tree (a command that committed
/// its changes), and otherwise a new commit of the tree with `HEAD` as its only parent, under the
/// runner's identity and `HEAD`'s date. A branch at `HEAD` therefore stays reachable from the
/// ref, which is how a measurement tells a moved branch from an untouched one. The
/// environment's index, `HEAD` and branches are not touched, so `git status` still shows what the
/// command left behind.
pub(super) fn capture_baseline_ref(root: &Path, forced_paths: &[String]) -> Result<bool, String> {
    let git = IsolatedGit::new()?;
    let scratch = tempfile::TempDir::new()
        .map_err(|error| format!("could not create a scratch index: {error}"))?;
    let index = scratch.path().join("index").to_string_lossy().into_owned();
    let index_env = [("GIT_INDEX_FILE", index.as_str())];

    run_checked(&git, root, &["read-tree", BASELINE_REF], &index_env)?;
    run_checked(&git, root, &["add", "--all", "--", "."], &index_env)?;
    let forced: Vec<&str> = forced_paths
        .iter()
        .map(String::as_str)
        .filter(|path| root.join(path).exists())
        .collect();
    if !forced.is_empty() {
        let mut args = vec!["add", "--force", "--"];
        args.extend(forced);
        run_checked(&git, root, &args, &index_env)?;
    }
    let tree = rev_text(&git, root, &["write-tree"], &index_env)?;

    let head = rev_text(&git, root, &["rev-parse", "--verify", "HEAD"], &[])?;
    let head_tree = rev_text(&git, root, &["rev-parse", "--verify", "HEAD^{tree}"], &[])?;
    let target = if tree == head_tree {
        head
    } else {
        let date = rev_text(&git, root, &["show", "-s", "--format=%cI", "HEAD"], &[])?;
        rev_text(
            &git,
            root,
            &["commit-tree", &tree, "-p", &head, "-m", START_STATE_MESSAGE],
            &[
                ("GIT_AUTHOR_NAME", BASELINE_NAME),
                ("GIT_AUTHOR_EMAIL", BASELINE_EMAIL),
                ("GIT_AUTHOR_DATE", &date),
                ("GIT_COMMITTER_NAME", BASELINE_NAME),
                ("GIT_COMMITTER_EMAIL", BASELINE_EMAIL),
                ("GIT_COMMITTER_DATE", &date),
            ],
        )?
    };

    let current = rev_text(
        &git,
        root,
        &[
            "rev-parse",
            "--verify",
            &format!("{BASELINE_REF}^{{commit}}"),
        ],
        &[],
    )?;
    if target == current {
        return Ok(false);
    }
    run_checked(&git, root, &["update-ref", BASELINE_REF, &target], &[])?;
    Ok(true)
}

/// Stdout of a git command that prints one value, trimmed.
fn rev_text(
    git: &IsolatedGit,
    root: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<String, String> {
    let output = run_checked(git, root, args, env)?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tempfile::TempDir;

    use super::super::git::{BASELINE_EMAIL, BASELINE_NAME, run_checked};
    use super::{
        START_STATE_MESSAGE, apply_starting_state, capture_baseline_ref, validate_branch_name,
    };
    use crate::core::{BASELINE_REF, IsolatedGit};

    /// A repository the way `initialize_task_repository` leaves one: a tracked file, a
    /// `.gitignore`, one commit, and the baseline ref on it.
    struct Repo {
        dir: TempDir,
        git: IsolatedGit,
    }

    impl Repo {
        fn run(&self, args: &[&str]) -> String {
            let output = run_checked(&self.git, self.dir.path(), args, &[]).unwrap();
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }

        fn root(&self) -> &Path {
            self.dir.path()
        }

        fn write(&self, name: &str, text: &str) {
            fs::write(self.root().join(name), text).unwrap();
        }
    }

    fn baselined_repo() -> Repo {
        let repo = Repo {
            dir: TempDir::new().unwrap(),
            git: IsolatedGit::new().unwrap(),
        };
        let template = repo.git.template_dir().to_string_lossy().into_owned();
        repo.run(&["init", "--quiet", "--template", template.as_str()]);
        repo.run(&["config", "--local", "user.name", BASELINE_NAME]);
        repo.run(&["config", "--local", "user.email", BASELINE_EMAIL]);
        repo.write("tracked.txt", "one\n");
        repo.write(".gitignore", "ignored.txt\n");
        repo.run(&["add", "--all", "--", "."]);
        run_checked(
            &repo.git,
            repo.root(),
            &["commit", "--quiet", "--no-gpg-sign", "-m", "first"],
            &[
                ("GIT_AUTHOR_DATE", "2001-02-03T04:05:06+02:00"),
                ("GIT_COMMITTER_DATE", "2001-02-03T04:05:06+02:00"),
            ],
        )
        .unwrap();
        repo.run(&["update-ref", BASELINE_REF, "HEAD"]);
        repo
    }

    /// What `measure_task_diff` does: a scratch index seeded from the baseline ref,
    /// brought up to the working tree. Returns the tree it writes.
    fn measured_tree(repo: &Repo) -> String {
        let scratch = TempDir::new().unwrap();
        let index = scratch.path().join("index").to_string_lossy().into_owned();
        let env = [("GIT_INDEX_FILE", index.as_str())];
        for args in [
            &["read-tree", BASELINE_REF][..],
            &["add", "--all", "--", "."][..],
        ] {
            run_checked(&repo.git, repo.root(), args, &env).unwrap();
        }
        let tree = run_checked(&repo.git, repo.root(), &["write-tree"], &env).unwrap();
        String::from_utf8_lossy(&tree.stdout).trim().to_string()
    }

    #[test]
    fn a_clean_tree_leaves_the_baseline_ref_alone() {
        let repo = baselined_repo();
        let before = repo.run(&["rev-parse", BASELINE_REF]);

        assert!(!capture_baseline_ref(repo.root(), &[]).unwrap());

        assert_eq!(repo.run(&["rev-parse", BASELINE_REF]), before);
        assert_eq!(repo.run(&["rev-parse", "HEAD"]), before);
    }

    #[test]
    fn an_untracked_file_moves_the_ref_to_a_snapshot_with_head_as_its_parent() {
        let repo = baselined_repo();
        let head = repo.run(&["rev-parse", "HEAD"]);
        let index_before = repo.run(&["ls-files", "--stage"]);
        repo.write("cache.bin", "cache\n");

        assert!(capture_baseline_ref(repo.root(), &[]).unwrap());

        assert_eq!(
            repo.run(&["rev-parse", &format!("{BASELINE_REF}^")]),
            head,
            "HEAD is the snapshot's only parent"
        );
        assert!(
            repo.run(&["ls-tree", "-r", "--name-only", BASELINE_REF])
                .lines()
                .any(|name| name == "cache.bin")
        );
        assert_eq!(repo.run(&["rev-parse", "HEAD"]), head, "HEAD did not move");
        assert_eq!(
            repo.run(&["ls-files", "--stage"]),
            index_before,
            "the environment's index did not change"
        );
        assert_eq!(
            repo.run(&["status", "--porcelain"]),
            "?? cache.bin",
            "the file is still untracked in the environment"
        );
    }

    #[test]
    fn a_modified_tracked_file_is_captured() {
        let repo = baselined_repo();
        repo.write("tracked.txt", "changed by the command\n");

        assert!(capture_baseline_ref(repo.root(), &[]).unwrap());

        assert_eq!(
            repo.run(&["show", &format!("{BASELINE_REF}:tracked.txt")]),
            "changed by the command"
        );
        assert_eq!(repo.run(&["show", "HEAD:tracked.txt"]), "one");
    }

    #[test]
    fn a_gitignored_file_is_not_captured() {
        let repo = baselined_repo();
        let before = repo.run(&["rev-parse", BASELINE_REF]);
        repo.write("ignored.txt", "build output\n");

        assert!(!capture_baseline_ref(repo.root(), &[]).unwrap());

        assert_eq!(repo.run(&["rev-parse", BASELINE_REF]), before);
    }

    /// A command that committed its changes leaves a working tree that already is a commit, so
    /// the ref follows `HEAD` and no snapshot commit is made.
    fn commit_a_change(repo: &Repo) {
        repo.write("tracked.txt", "committed by the command\n");
        repo.run(&["add", "--all", "--", "."]);
        repo.run(&[
            "-c",
            "user.name=x",
            "-c",
            "user.email=x@example.com",
            "commit",
            "--quiet",
            "--no-gpg-sign",
            "-m",
            "by the command",
        ]);
    }

    #[test]
    fn a_command_that_committed_moves_the_ref_to_head_without_a_new_commit() {
        let repo = baselined_repo();
        commit_a_change(&repo);

        assert!(capture_baseline_ref(repo.root(), &[]).unwrap());

        assert_eq!(
            repo.run(&["rev-parse", BASELINE_REF]),
            repo.run(&["rev-parse", "HEAD"])
        );
        assert_eq!(
            repo.run(&["rev-list", "--all", "--count"]),
            "2",
            "no snapshot commit was made"
        );
    }

    #[test]
    fn the_snapshot_commit_has_the_fixed_identity_and_heads_date() {
        let repo = baselined_repo();
        repo.write("cache.bin", "cache\n");
        let head_date = repo.run(&["show", "-s", "--format=%cI", "HEAD"]);

        capture_baseline_ref(repo.root(), &[]).unwrap();

        assert_eq!(
            repo.run(&["log", "-1", "--format=%an|%ae|%cn|%ce|%cI|%s", BASELINE_REF]),
            format!(
                "eval-magic|eval-magic@localhost|eval-magic|eval-magic@localhost|{head_date}|{START_STATE_MESSAGE}"
            )
        );
        assert_eq!(START_STATE_MESSAGE, "eval-magic start state");
        assert_eq!(
            repo.run(&[
                "log",
                "-1",
                "--format=%ad",
                "--date=iso-strict",
                BASELINE_REF
            ]),
            head_date,
            "the author date matches the committer date"
        );
    }

    #[test]
    fn after_capture_the_measured_difference_is_empty_and_an_edit_is_the_only_change() {
        let repo = baselined_repo();
        repo.write("cache.bin", "cache\n");
        capture_baseline_ref(repo.root(), &[]).unwrap();

        assert_eq!(
            measured_tree(&repo),
            repo.run(&["rev-parse", &format!("{BASELINE_REF}^{{tree}}")]),
            "the agent starts with nothing to report"
        );

        repo.write("cache.bin", "edited by the agent\n");
        let edited = measured_tree(&repo);
        assert_eq!(
            repo.run(&[
                "diff",
                "--name-only",
                &format!("{BASELINE_REF}^{{tree}}"),
                &edited
            ]),
            "cache.bin"
        );
    }

    /// Measurement treats a local branch as moved when its tip is not reachable from the
    /// baseline ref, so the snapshot has to sit on top of `HEAD`.
    #[test]
    fn a_branch_at_head_is_still_reachable_from_the_snapshot() {
        let repo = baselined_repo();
        repo.write("cache.bin", "cache\n");
        capture_baseline_ref(repo.root(), &[]).unwrap();
        assert_eq!(
            repo.run(&["for-each-ref", "--no-merged", BASELINE_REF, "refs/heads"]),
            "",
            "after a snapshot commit"
        );

        let committed = baselined_repo();
        commit_a_change(&committed);
        capture_baseline_ref(committed.root(), &[]).unwrap();
        assert_eq!(
            committed.run(&["for-each-ref", "--no-merged", BASELINE_REF, "refs/heads"]),
            "",
            "after a command that committed"
        );
    }

    /// A source file the way `starting_state_file_pairs` resolves one: an absolute path.
    fn source_file(sources: &TempDir, name: &str, text: &str) -> String {
        let path = sources.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn pair(destination: &str, source: String) -> (String, String) {
        (destination.to_string(), source)
    }

    #[test]
    fn validate_branch_name_accepts_a_slash_name_and_rejects_bad_ones() {
        assert_eq!(validate_branch_name("feature/shopping-list"), Ok(()));

        for bad in ["a..b", "a b", "x.lock", "feature/", "HEAD"] {
            let error = validate_branch_name(bad).unwrap_err();
            assert!(
                error.contains("not a valid branch name"),
                "{bad:?} gave: {error}"
            );
        }
    }

    #[test]
    fn apply_starting_state_creates_the_branch_at_head_and_switches_to_it() {
        let repo = baselined_repo();
        let git = IsolatedGit::new().unwrap();
        let head = repo.run(&["rev-parse", "HEAD"]);
        let original = repo.run(&["branch", "--show-current"]);

        apply_starting_state(repo.root(), &git, Some("feature/shopping-list"), &[]).unwrap();

        assert_eq!(
            repo.run(&["branch", "--show-current"]),
            "feature/shopping-list"
        );
        assert_eq!(repo.run(&["rev-parse", "feature/shopping-list"]), head);
        assert_eq!(
            repo.run(&["rev-parse", &original]),
            head,
            "the codebase's own branch stays at the same commit"
        );
    }

    #[test]
    fn apply_starting_state_with_an_existing_branch_name_is_an_error() {
        let repo = baselined_repo();
        let git = IsolatedGit::new().unwrap();
        let taken = repo.run(&["branch", "--show-current"]);

        let error = apply_starting_state(repo.root(), &git, Some(&taken), &[]).unwrap_err();

        assert!(error.contains("already exists"), "{error}");
    }

    #[test]
    fn apply_starting_state_leaves_a_copied_tracked_file_modified_and_unstaged() {
        let repo = baselined_repo();
        let git = IsolatedGit::new().unwrap();
        let sources = TempDir::new().unwrap();
        let source = source_file(&sources, "tracked.txt", "someone else's edit\n");

        apply_starting_state(repo.root(), &git, None, &[pair("tracked.txt", source)]).unwrap();

        // `Repo::run` trims its output, so the leading space of ` M` is gone: the unstaged
        // column. A staged modification would read `M ` and show under `diff --cached`.
        assert_eq!(repo.run(&["status", "--porcelain"]), "M tracked.txt");
        assert_eq!(repo.run(&["diff", "--cached", "--name-only"]), "");
        assert_eq!(
            fs::read_to_string(repo.root().join("tracked.txt")).unwrap(),
            "someone else's edit\n"
        );
    }

    #[test]
    fn apply_starting_state_creates_parent_directories_for_a_new_file() {
        let repo = baselined_repo();
        let git = IsolatedGit::new().unwrap();
        let sources = TempDir::new().unwrap();
        let source = source_file(&sources, "wip.md", "notes\n");

        apply_starting_state(repo.root(), &git, None, &[pair("notes/wip.md", source)]).unwrap();

        assert_eq!(
            repo.run(&["status", "--porcelain", "--untracked-files=all"]),
            "?? notes/wip.md"
        );
    }

    #[test]
    fn apply_starting_state_copies_a_directory_whole() {
        let repo = baselined_repo();
        let git = IsolatedGit::new().unwrap();
        let sources = TempDir::new().unwrap();
        source_file(&sources, "wip/a.md", "a\n");
        source_file(&sources, "wip/deep/b.md", "b\n");
        let directory = sources.path().join("wip").to_string_lossy().into_owned();

        apply_starting_state(repo.root(), &git, None, &[pair("drafts", directory)]).unwrap();

        assert_eq!(
            repo.run(&["status", "--porcelain", "--untracked-files=all"]),
            "?? drafts/a.md\n?? drafts/deep/b.md"
        );
    }

    #[test]
    fn apply_starting_state_names_the_destination_it_could_not_copy() {
        let repo = baselined_repo();
        let git = IsolatedGit::new().unwrap();
        let sources = TempDir::new().unwrap();
        let missing = sources
            .path()
            .join("gone.md")
            .to_string_lossy()
            .into_owned();

        let error = apply_starting_state(repo.root(), &git, None, &[pair("notes/wip.md", missing)])
            .unwrap_err();

        assert!(
            error.starts_with("could not copy notes/wip.md: "),
            "{error}"
        );
    }

    #[test]
    fn capture_baseline_ref_forces_a_declared_ignored_path() {
        let repo = baselined_repo();
        repo.write("ignored.txt", "someone else's build output\n");

        assert!(!capture_baseline_ref(repo.root(), &[]).unwrap());
        assert!(
            !repo
                .run(&["ls-tree", "-r", "--name-only", BASELINE_REF])
                .lines()
                .any(|name| name == "ignored.txt"),
            "an ignored file is not part of the start state unless it is declared"
        );

        let forced = baselined_repo();
        forced.write("ignored.txt", "someone else's build output\n");
        assert!(capture_baseline_ref(forced.root(), &["ignored.txt".to_string()]).unwrap());
        assert!(
            forced
                .run(&["ls-tree", "-r", "--name-only", BASELINE_REF])
                .lines()
                .any(|name| name == "ignored.txt")
        );
        assert_eq!(
            forced.run(&["status", "--porcelain"]),
            "",
            "the environment's own status is unchanged: the file is still ignored there"
        );
    }

    #[test]
    fn capture_baseline_ref_skips_a_forced_path_that_does_not_exist() {
        let repo = baselined_repo();
        let before = repo.run(&["rev-parse", BASELINE_REF]);

        let moved = capture_baseline_ref(repo.root(), &["never-created.txt".to_string()]).unwrap();

        assert!(!moved, "the same value as with no forced paths");
        assert_eq!(repo.run(&["rev-parse", BASELINE_REF]), before);
    }
}
