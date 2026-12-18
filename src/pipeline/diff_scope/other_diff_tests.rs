//! Worktrees and branches an agent leaves behind, measured with real `git`.

use super::tests::{baselined_repo, git, git_out, iteration_with_one_task};
use super::*;
use std::fs;
use std::path::PathBuf;

/// A baselined environment (`source.txt`, branch `work`) beside a run
/// directory, in one temp directory.
struct Fixture {
    temp: tempfile::TempDir,
    eval_root: PathBuf,
    run_dir: PathBuf,
    isolated: IsolatedGit,
}

fn fixture() -> Fixture {
    fixture_with_files(0)
}

/// A fixture whose baseline also tracks `f00.txt`, `f01.txt`, and so on.
fn fixture_with_files(count: usize) -> Fixture {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(eval_root.join("source.txt"), "before\n").unwrap();
    for n in 0..count {
        fs::write(eval_root.join(format!("f{n:02}.txt")), "before\n").unwrap();
    }
    baselined_repo(&eval_root);
    Fixture {
        temp,
        eval_root,
        run_dir,
        isolated: IsolatedGit::new().unwrap(),
    }
}

impl Fixture {
    fn git(&self, dir: &Path, args: &[&str]) {
        git(&self.isolated, dir, args);
    }

    fn git_out(&self, dir: &Path, args: &[&str]) -> String {
        git_out(&self.isolated, dir, args)
    }

    /// Write `contents` to `path` under `dir`, then add and commit it there.
    fn commit_file(&self, dir: &Path, path: &str, contents: &str) {
        let target = dir.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, contents).unwrap();
        self.git(dir, &["add", "--", path]);
        self.git(
            dir,
            &[
                "commit",
                "--quiet",
                "--no-gpg-sign",
                "--no-verify",
                "-m",
                &format!("add {path}"),
            ],
        );
    }

    /// A linked worktree on a new branch, inside the environment.
    fn worktree(&self, branch: &str) -> PathBuf {
        let relative = format!(".claude/worktrees/{branch}");
        self.git(
            &self.eval_root,
            &["worktree", "add", "--quiet", "-b", branch, &relative],
        );
        self.eval_root.join(relative)
    }

    /// A new branch with one committed file, checked out nowhere afterwards.
    fn branch_with_file(&self, branch: &str, path: &str) {
        self.git(&self.eval_root, &["checkout", "--quiet", "-b", branch]);
        self.commit_file(&self.eval_root, path, "branch work\n");
        self.git(&self.eval_root, &["checkout", "--quiet", "work"]);
    }

    fn measure(&self) -> DiffScopeRecord {
        measure_task_diff(&self.eval_root, &self.run_dir).unwrap()
    }

    fn run_dir_files(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.run_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

fn of_kind(record: &DiffScopeRecord, kind: DiffKind) -> Vec<&DiffRecord> {
    record.diffs.iter().filter(|d| d.kind == kind).collect()
}

fn paths(diff: &DiffRecord) -> Vec<&str> {
    diff.files.iter().map(|file| file.path.as_str()).collect()
}

#[test]
fn a_worktree_inside_the_environment_is_its_own_diff_not_a_gitlink_file() {
    let f = fixture();
    let worktree = f.worktree("add-cache");
    f.commit_file(&worktree, "src/cache.rs", "fn cache() {}\n");

    let record = f.measure();

    assert_eq!(record.diffs.len(), 2, "{record:#?}");
    let environment = &of_kind(&record, DiffKind::Environment)[0];
    assert!(
        environment.files.is_empty(),
        "no gitlink for the worktree: {:?}",
        environment.files
    );
    let worktrees = of_kind(&record, DiffKind::Worktree);
    assert_eq!(worktrees.len(), 1, "{record:#?}");
    let diff = worktrees[0];
    assert_eq!(diff.name, ".claude/worktrees/add-cache");
    assert_eq!(diff.branch.as_deref(), Some("add-cache"));
    assert_eq!(diff.patch.path, "diff.worktree-add-cache.patch");
    let patch = fs::read_to_string(f.run_dir.join(&diff.patch.path)).unwrap();
    assert!(patch.contains("+++ b/src/cache.rs"), "{patch}");
    assert!(
        serde_json::to_value(&record)
            .unwrap()
            .get("omitted")
            .is_none(),
        "nothing was left out, so there is no `omitted` key"
    );
}

#[test]
fn committed_work_in_a_worktree_is_measured_from_the_baseline() {
    let f = fixture();
    fs::write(f.eval_root.join("source.txt"), "after\n").unwrap();
    let baseline = f.git_out(&f.eval_root, &["rev-parse", BASELINE_REF]);
    let worktree = f.worktree("add-cache");
    f.commit_file(&worktree, "a.txt", "one\ntwo\n");
    f.commit_file(&worktree, "b.txt", "three\n");

    let record = f.measure();

    let diff = of_kind(&record, DiffKind::Worktree)[0];
    assert_eq!(diff.base, baseline);
    assert_eq!(diff.head, f.git_out(&worktree, &["rev-parse", "HEAD"]));
    assert_eq!(
        diff.metrics,
        DiffScopeMetrics {
            files_touched: 2,
            lines_added: 3,
            lines_removed: 0,
            hunks: 2,
        }
    );
    let environment = of_kind(&record, DiffKind::Environment)[0];
    assert_eq!(environment.metrics.files_touched, 1);
    assert_eq!(record.metrics.files_touched, 3);
}

#[test]
fn an_uncommitted_change_in_a_worktree_is_measured() {
    let f = fixture();
    let worktree = f.worktree("add-cache");
    fs::write(worktree.join("source.txt"), "changed\n").unwrap();
    fs::write(worktree.join("new.txt"), "fresh\n").unwrap();

    let record = f.measure();

    let diff = of_kind(&record, DiffKind::Worktree)[0];
    assert_eq!(paths(diff), vec!["new.txt", "source.txt"]);
    assert_eq!(diff.metrics.files_touched, 2);
    assert_eq!(diff.metrics.lines_added, 2);
    assert_eq!(diff.metrics.lines_removed, 1);
}

#[test]
fn an_unchanged_worktree_and_an_unmoved_branch_add_no_diff() {
    let f = fixture();
    f.worktree("fresh");
    f.git(&f.eval_root, &["branch", "idle"]);

    let record = f.measure();

    assert_eq!(record.diffs.len(), 1, "{record:#?}");
    assert_eq!(f.run_dir_files(), vec!["diff.patch"]);
}

#[test]
fn a_branch_that_is_not_checked_out_is_a_ref_diff() {
    let f = fixture();
    let baseline = f.git_out(&f.eval_root, &["rev-parse", BASELINE_REF]);
    f.branch_with_file("spike", "spike.txt");

    let record = f.measure();

    let refs = of_kind(&record, DiffKind::Ref);
    assert_eq!(refs.len(), 1, "{record:#?}");
    let diff = refs[0];
    assert_eq!(diff.name, "refs/heads/spike");
    assert_eq!(diff.branch, None);
    assert_eq!(diff.base, baseline);
    assert_eq!(diff.head, f.git_out(&f.eval_root, &["rev-parse", "spike"]));
    assert_eq!(
        diff.tree,
        f.git_out(&f.eval_root, &["rev-parse", "spike^{tree}"])
    );
    assert_eq!(diff.patch.path, "diff.ref-spike.patch");
    assert_eq!(paths(diff), vec!["spike.txt"]);
}

#[test]
fn a_fast_forward_merged_branch_adds_no_diff_and_nothing_counts_twice() {
    let f = fixture();
    f.branch_with_file("feat", "feature.txt");
    f.git(&f.eval_root, &["merge", "--quiet", "--ff-only", "feat"]);

    let record = f.measure();

    assert_eq!(record.diffs.len(), 1, "{record:#?}");
    assert_eq!(record.diffs[0].metrics.files_touched, 1);
    assert_eq!(f.run_dir_files(), vec!["diff.patch"]);
}

#[test]
fn a_squash_merged_branch_with_the_same_tree_is_dropped() {
    let f = fixture();
    f.branch_with_file("feat", "feature.txt");
    f.git(&f.eval_root, &["merge", "--quiet", "--squash", "feat"]);
    f.git(
        &f.eval_root,
        &[
            "commit",
            "--quiet",
            "--no-gpg-sign",
            "--no-verify",
            "-m",
            "squash feat",
        ],
    );

    let record = f.measure();

    assert_eq!(record.diffs.len(), 1, "{record:#?}");
    assert_eq!(f.run_dir_files(), vec!["diff.patch"]);
}

#[test]
fn a_branch_checked_out_in_a_worktree_is_not_repeated_as_a_ref() {
    let f = fixture();
    let worktree = f.worktree("add-cache");
    f.commit_file(&worktree, "src/cache.rs", "fn cache() {}\n");

    let record = f.measure();

    assert_eq!(of_kind(&record, DiffKind::Worktree).len(), 1);
    assert!(of_kind(&record, DiffKind::Ref).is_empty(), "{record:#?}");
}

#[test]
fn refs_stash_is_a_ref_diff() {
    let f = fixture();
    fs::write(f.eval_root.join("source.txt"), "stashed\n").unwrap();
    f.git(&f.eval_root, &["stash", "--quiet"]);

    let record = f.measure();

    assert_eq!(record.diffs.len(), 2, "{record:#?}");
    assert!(record.diffs[0].files.is_empty());
    let diff = &record.diffs[1];
    assert_eq!(diff.kind, DiffKind::Ref);
    assert_eq!(diff.name, "refs/stash");
    assert_eq!(paths(diff), vec!["source.txt"]);
    assert_eq!(diff.patch.path, "diff.ref-stash.patch");
}

#[test]
fn tags_and_the_baseline_ref_are_never_diffs() {
    let f = fixture();
    f.branch_with_file("doomed", "doomed.txt");
    f.git(&f.eval_root, &["tag", "v1", "doomed"]);
    f.git(&f.eval_root, &["branch", "-D", "doomed"]);

    let record = f.measure();

    assert_eq!(record.diffs.len(), 1, "{record:#?}");
    assert_eq!(f.run_dir_files(), vec!["diff.patch"]);
}

/// A later change may point the baseline at a snapshot commit whose parent is
/// `HEAD`. A branch left on `HEAD` is then an ancestor of the baseline, so it
/// is not "moved" even though it is not equal to it.
#[test]
fn a_baseline_ahead_of_head_leaves_the_start_branch_unmoved() {
    let f = fixture();
    f.git(&f.eval_root, &["branch", "start", "HEAD"]);
    fs::write(f.eval_root.join("prep.txt"), "prepared\n").unwrap();
    f.git(&f.eval_root, &["add", "prep.txt"]);
    let tree = f.git_out(&f.eval_root, &["write-tree"]);
    let snapshot = f.git_out(
        &f.eval_root,
        &["commit-tree", &tree, "-p", "HEAD", "-m", "snapshot"],
    );
    f.git(&f.eval_root, &["update-ref", BASELINE_REF, &snapshot]);
    f.worktree("fresh");

    let record = f.measure();

    assert_eq!(record.diffs.len(), 1, "{record:#?}");
    assert!(record.diffs[0].files.is_empty(), "{:?}", record.diffs[0]);
    assert_eq!(f.run_dir_files(), vec!["diff.patch"]);
}

#[test]
fn a_worktree_whose_directory_is_gone_falls_back_to_its_branch_as_a_ref() {
    let f = fixture();
    let worktree = f.worktree("gone");
    f.commit_file(&worktree, "gone.txt", "left behind\n");
    fs::remove_dir_all(&worktree).unwrap();

    let record = f.measure();

    assert!(of_kind(&record, DiffKind::Worktree).is_empty());
    let refs = of_kind(&record, DiffKind::Ref);
    assert_eq!(refs.len(), 1, "{record:#?}");
    assert_eq!(refs[0].name, "refs/heads/gone");
    let environment = of_kind(&record, DiffKind::Environment)[0];
    assert!(environment.files.is_empty(), "{:?}", environment.files);
}

#[test]
fn a_worktree_outside_the_environment_is_named_by_its_absolute_path() {
    let f = fixture();
    let outside = f.temp.path().join("out-wt");
    f.git(
        &f.eval_root,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "out",
            outside.to_str().unwrap(),
        ],
    );
    f.commit_file(&outside, "out.txt", "elsewhere\n");

    let record = f.measure();

    let diff = of_kind(&record, DiffKind::Worktree)[0];
    assert_eq!(
        diff.name,
        fs::canonicalize(&outside).unwrap().to_string_lossy()
    );
}

#[test]
fn duplicate_trees_keep_bounded_extra_candidates_without_more_patches() {
    let f = fixture();
    f.branch_with_file("first", "answer");
    for n in 0..17 {
        f.git(&f.eval_root, &["branch", &format!("other-{n:02}"), "first"]);
    }
    let record = f.measure();
    assert_eq!(record.diffs.len(), 2);
    assert_eq!(record.metrics.files_touched, 1);
    assert_eq!(record.extra_results.len(), 16);
    assert!(record.extra_results_truncated);
    assert!(record.omitted.is_empty());
    assert_eq!(f.run_dir_files().len(), 2);
}

#[test]
fn more_than_sixteen_other_diffs_are_capped_and_the_rest_named_in_omitted() {
    let f = fixture();
    for n in 1..=18 {
        f.branch_with_file(&format!("b{n:02}"), &format!("file-{n:02}.txt"));
    }
    let iteration_dir = f.temp.path().join("iteration-1");
    fs::create_dir_all(&iteration_dir).unwrap();
    let run_dir = iteration_with_one_task(&iteration_dir, &f.eval_root);

    let summary = measure_iteration_diff_scopes(&iteration_dir).unwrap();

    assert_eq!(summary.measured, 1, "{summary:?}");
    let written: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(run_dir.join(RESULT_FILE)).unwrap()).unwrap();
    let diffs = written["diffs"].as_array().unwrap();
    assert_eq!(diffs.len(), 17);
    let names: Vec<_> = diffs[1..]
        .iter()
        .map(|diff| diff["name"].as_str().unwrap().to_string())
        .collect();
    let expected: Vec<_> = (1..=16).map(|n| format!("refs/heads/b{n:02}")).collect();
    assert_eq!(names, expected);
    assert_eq!(
        written["omitted"],
        serde_json::json!(["refs/heads/b17", "refs/heads/b18"])
    );
    assert!(
        summary.warnings.iter().any(|warning| warning.contains(
            "e1/with_skill left more than 16 other worktrees and branches — 2 not diffed"
        )),
        "{:?}",
        summary.warnings
    );
}

fn final_text(diff: &DiffRecord) -> Option<&str> {
    match diff.files.first()?.final_content.as_ref()? {
        FinalContent::Text { text, .. } => Some(text),
        FinalContent::Omitted { .. } => None,
    }
}

/// A file modified in a linked worktree and one modified on a branch checked
/// out nowhere are read from the repository the diff names, not from the
/// environment's working tree.
#[test]
fn blobs_are_read_with_the_diff_s_own_directory() {
    let f = fixture();
    let worktree = f.worktree("wt");
    f.commit_file(&worktree, "source.txt", "worktree\n");
    f.git(&f.eval_root, &["checkout", "--quiet", "-b", "side"]);
    f.commit_file(&f.eval_root, "source.txt", "branch\n");
    f.git(&f.eval_root, &["checkout", "--quiet", "work"]);

    let record = f.measure();

    assert_eq!(
        final_text(of_kind(&record, DiffKind::Worktree)[0]),
        Some("worktree\n")
    );
    assert_eq!(
        final_text(of_kind(&record, DiffKind::Ref)[0]),
        Some("branch\n")
    );
}

#[test]
fn the_content_budget_is_shared_by_every_diff() {
    let f = fixture_with_files(64);
    for n in 0..64 {
        fs::write(f.eval_root.join(format!("f{n:02}.txt")), "after\n").unwrap();
    }
    let worktree = f.worktree("wt");
    f.commit_file(&worktree, "source.txt", "worktree\n");

    let record = f.measure();

    assert!(
        record.diffs[0]
            .files
            .iter()
            .all(|file| matches!(file.final_content, Some(FinalContent::Text { .. })))
    );
    assert_eq!(
        of_kind(&record, DiffKind::Worktree)[0].files[0].final_content,
        Some(FinalContent::Omitted {
            bytes: 9,
            omitted: ContentOmission::RunCap
        })
    );
}
