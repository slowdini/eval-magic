//! One diff or several: how each renders, and which is cut first.

use super::*;

fn bundle_for(run_dir: &Path) -> Result<EvidenceBundle, PipelineError> {
    build_evidence_bundle(
        &realistic_record(),
        &run_dir.join("run.json"),
        &run_dir.join("outputs"),
        &run_dir.join("judge-evidence.md"),
    )
}

/// Each diff brings its own heading, changed-file list, and patch, in the
/// order the record lists them, and the manifest points at every patch.
#[test]
fn bundle_renders_each_diff_with_its_own_files_and_patch() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    let env_patch = "diff --git a/NOTES.md b/NOTES.md\n+env-line\n";
    let worktree_patch = "diff --git a/src/cache.rs b/src/cache.rs\n+wt-line\n";
    fs::write(run_dir.join("diff.patch"), env_patch).unwrap();
    fs::write(
        run_dir.join("diff.worktree-add-cache.patch"),
        worktree_patch,
    )
    .unwrap();
    write_diff_scope(
        &run_dir,
        &diff_scope_json(vec![
            diff_json(
                "environment",
                ".",
                Some("main"),
                vec![file_json("NOTES.md", "modified", 1, 0)],
                1,
                "diff.patch",
                env_patch.len(),
            ),
            diff_json(
                "worktree",
                ".claude/worktrees/add-cache",
                Some("worktree-add-cache"),
                vec![file_json("src/cache.rs", "added", 1, 0)],
                1,
                "diff.worktree-add-cache.patch",
                worktree_patch.len(),
            ),
        ]),
    );

    let bundle = bundle_for(&run_dir).unwrap();

    let mut at = 0;
    for expected in [
        "(2 diffs)",
        "Environment working tree (branch `main`)",
        "- NOTES.md (modified",
        "Worktree `.claude/worktrees/add-cache` (branch `worktree-add-cache`)",
        "- src/cache.rs",
        "#### Environment working tree",
        "+env-line",
        "#### Worktree `.claude/worktrees/add-cache`",
        "+wt-line",
    ] {
        let found = bundle.content[at..]
            .find(expected)
            .unwrap_or_else(|| panic!("missing {expected:?} after byte {at}"));
        at += found + expected.len();
    }
    assert!(
        bundle
            .content
            .contains("Complete captured patch, worktree .claude/worktrees/add-cache:"),
        "{}",
        bundle.content
    );
    assert!(bundle.content.contains("diff.worktree-add-cache.patch"));
    assert!(bundle.content.contains("Fields truncated: false"));
}

#[test]
fn a_single_diff_renders_without_diff_headings() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    let patch = "diff --git a/NOTES.md b/NOTES.md\n+env-line\n";
    fs::write(run_dir.join("diff.patch"), patch).unwrap();
    write_diff_scope(
        &run_dir,
        &diff_scope_json(vec![diff_json(
            "environment",
            ".",
            Some("main"),
            vec![file_json("NOTES.md", "modified", 1, 0)],
            1,
            "diff.patch",
            patch.len(),
        )]),
    );

    let bundle = bundle_for(&run_dir).unwrap();

    assert!(!bundle.content.contains("#### "), "{}", bundle.content);
    assert!(!bundle.content.contains("(1 diffs)"));
    assert!(bundle.content.contains("- Captured patch:"));
}

#[test]
fn a_diff_scope_in_the_old_shape_fails_the_bundle() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    write_diff_scope(
        &run_dir,
        &json!({
            "files_touched": 1, "lines_added": 1, "lines_removed": 0, "hunks": 1,
            "files": [file_json("NOTES.md", "modified", 1, 0)],
            "patch": {"path": "diff.patch", "bytes": 0, "truncated": false}
        }),
    );

    let error = bundle_for(&run_dir)
        .err()
        .expect("an old-shape record is refused");

    let message = error.to_string();
    assert!(message.contains("diff-scope.json"), "{message}");
    assert!(message.contains("schema"), "{message}");
}

/// The patches share the space the bundle has left, so a very large one is
/// cut to its fair share rather than crowding a small one out.
#[test]
fn a_large_patch_is_cut_before_a_small_one() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    let large: String = (0..15_000)
        .map(|n| format!("+large patch line {n:06}\n"))
        .collect();
    assert!(large.len() >= 300_000);
    let small = format!(
        "{}+SMALL-PATCH-LAST-LINE\n",
        "+small patch line\n".repeat(100)
    );
    fs::write(run_dir.join("diff.patch"), &large).unwrap();
    fs::write(run_dir.join("diff.worktree-small.patch"), &small).unwrap();
    write_diff_scope(
        &run_dir,
        &diff_scope_json(vec![
            diff_json(
                "environment",
                ".",
                None,
                vec![file_json("big.txt", "added", 15_000, 0)],
                1,
                "diff.patch",
                large.len(),
            ),
            diff_json(
                "worktree",
                "small",
                None,
                vec![file_json("small.txt", "added", 101, 0)],
                1,
                "diff.worktree-small.patch",
                small.len(),
            ),
        ]),
    );

    let bundle = bundle_for(&run_dir).unwrap();

    assert!(bundle.content.len() <= EVIDENCE_BUNDLE_BYTE_LIMIT);
    assert!(bundle.content.contains("+SMALL-PATCH-LAST-LINE"));
    assert!(bundle.content.contains("[eval-magic]"));
    assert!(bundle.content.contains("Bundle cap reached: true"));
}
