//! Measuring a task environment against its Git baseline.
//!
//! Every case here drives real `git`: the measurement is a claim about what
//! Git reports, and a stubbed one would only restate this module's own
//! assumptions.

use super::*;
use crate::core::layout;
use std::fs;

/// Invoke git in `root`, failing the test with git's own diagnostic.
pub(super) fn git(isolated: &IsolatedGit, root: &Path, args: &[&str]) {
    let output = isolated.run(root, args, &[]);
    assert_eq!(
        output.status,
        Some(0),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// `git` in `root`, returning its trimmed stdout and failing the test on a
/// non-zero exit.
pub(super) fn git_out(isolated: &IsolatedGit, root: &Path, args: &[&str]) -> String {
    let output = isolated.run(root, args, &[]);
    assert_eq!(
        output.status,
        Some(0),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A task environment as `run` leaves one: a Git repository whose start
/// state is `refs/eval-magic/baseline`, with framework outputs excluded.
///
/// Mirrors the steps of `initialize_task_repository`
/// (`src/cli/run/orchestrate/git.rs`) that a measurement actually depends
/// on, so each test below states only its own mutation.
pub(super) fn baselined_repo(root: &Path) {
    let isolated = IsolatedGit::new().expect("isolated Git configuration");
    let template = isolated.template_dir().to_string_lossy().into_owned();
    git(
        &isolated,
        root,
        &[
            "init",
            "--quiet",
            "--initial-branch",
            "work",
            "--template",
            &template,
            ".",
        ],
    );
    fs::create_dir_all(root.join(".git/info")).unwrap();
    let mut exclude = crate::sandbox::framework_owned_entries().join("\n");
    exclude.push('\n');
    fs::write(root.join(".git/info/exclude"), exclude).unwrap();
    for (name, value) in [
        ("user.name", "eval-magic"),
        ("user.email", "eval-magic@localhost"),
        ("commit.gpgSign", "false"),
    ] {
        git(&isolated, root, &["config", "--local", name, value]);
    }
    git(&isolated, root, &["add", "--all", "--", "."]);
    // What the runner places is forced in on top of the codebase's ignore
    // rules, exactly as `runner_placed_paths` does.
    if root.join(".claude").exists() {
        git(&isolated, root, &["add", "--force", "--", ".claude"]);
    }
    git(
        &isolated,
        root,
        &[
            "commit",
            "--quiet",
            "--allow-empty",
            "--no-gpg-sign",
            "--no-verify",
            "-m",
            "baseline",
        ],
    );
    git(&isolated, root, &["update-ref", BASELINE_REF, "HEAD"]);
}

#[test]
fn lines_changed_saturates_untrusted_artifact_totals() {
    let metrics = DiffScopeMetrics {
        lines_added: u64::MAX,
        lines_removed: 1,
        ..DiffScopeMetrics::default()
    };
    assert_eq!(metrics.lines_changed(), u64::MAX);
}

#[test]
fn measurement_counts_all_task_changes_except_framework_outputs_and_scratch() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    let outputs_dir = eval_root.join(".eval-magic-outputs/eval-e1/with_skill");
    fs::create_dir_all(&run_dir).unwrap();
    fs::create_dir_all(eval_root.join("src")).unwrap();
    fs::create_dir_all(&outputs_dir).unwrap();
    fs::write(eval_root.join("src/changed.txt"), "old\nsame\n").unwrap();
    fs::write(eval_root.join("src/deleted.txt"), "gone\n").unwrap();
    fs::write(eval_root.join("framework.txt"), "before\n").unwrap();

    baselined_repo(&eval_root);

    fs::write(eval_root.join("src/changed.txt"), "new\nsame\n").unwrap();
    fs::remove_file(eval_root.join("src/deleted.txt")).unwrap();
    fs::write(eval_root.join("framework.txt"), "after\n").unwrap();
    fs::write(eval_root.join("notes.txt"), "one\ntwo\n").unwrap();
    fs::write(outputs_dir.join("harness-events.jsonl"), "ignored\n").unwrap();
    fs::write(
        eval_root.join(".eval-magic-outputs/agent-created.txt"),
        "also ignored\n",
    )
    .unwrap();
    // The task-local scratch directory dispatch prompts designate. The framework
    // told the agent to put throwaway work here, so it is not the agent's change
    // (#298) — and an agent that obeyed must not score worse for it.
    fs::create_dir_all(eval_root.join("tmp")).unwrap();
    fs::write(
        eval_root.join("tmp/IMPLEMENTATION_SUMMARY.md"),
        "scratch\nnotes\n",
    )
    .unwrap();

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();
    assert_eq!(
        record.metrics,
        DiffScopeMetrics {
            files_touched: 4,
            lines_added: 4,
            lines_removed: 3,
            hunks: 4,
        }
    );
}

/// Git refuses to index any path with a `.git` component, so a nested
/// repository's internals are invisible to a measurement — not just the
/// runner-owned root `.git`.
#[test]
fn measurement_ignores_every_git_directory_not_just_the_runner_owned_root() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&run_dir).unwrap();
    fs::create_dir_all(eval_root.join("vendor/.git")).unwrap();
    fs::write(eval_root.join("vendor/.git/config"), "nested-before\n").unwrap();
    fs::write(eval_root.join("source.txt"), "before\n").unwrap();

    baselined_repo(&eval_root);

    fs::write(eval_root.join(".git/config-probe"), "root-after\n").unwrap();
    fs::write(eval_root.join("vendor/.git/config"), "nested-after\n").unwrap();
    fs::write(eval_root.join("source.txt"), "after\n").unwrap();

    assert_eq!(
        measure_task_diff(&eval_root, &run_dir).unwrap().metrics,
        DiffScopeMetrics {
            files_touched: 1,
            lines_added: 1,
            lines_removed: 1,
            hunks: 1,
        }
    );
}

/// An iteration holding one dispatched task against `eval_root`, complete
/// enough for `measure_iteration_diff_scopes` to reach the measurement.
pub(super) fn iteration_with_one_task(
    iteration_dir: &Path,
    eval_root: &Path,
) -> std::path::PathBuf {
    let run_dir = layout::cell_dir(iteration_dir, "e1", "with_skill");
    fs::create_dir_all(&run_dir).unwrap();
    let run_record_path = run_dir.join("run.json");
    fs::write(&run_record_path, "{}").unwrap();
    fs::write(
        iteration_dir.join("dispatch.json"),
        serde_json::json!({
            "tasks": [{
                "eval_id": "e1",
                "condition": "with_skill",
                "eval_root": eval_root.to_string_lossy(),
                "run_record_path": run_record_path.to_string_lossy(),
            }],
        })
        .to_string(),
    )
    .unwrap();
    run_dir
}

#[test]
fn a_baselined_environment_is_measured_from_its_ref() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let iteration_dir = temp.path().join("iteration-1");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&iteration_dir).unwrap();
    fs::write(eval_root.join("source.txt"), "before\n").unwrap();

    baselined_repo(&eval_root);
    let run_dir = iteration_with_one_task(&iteration_dir, &eval_root);
    fs::write(eval_root.join("source.txt"), "after\n").unwrap();

    let summary = measure_iteration_diff_scopes(&iteration_dir).unwrap();
    assert_eq!(summary.measured, 1, "{summary:?}");
    assert_eq!(summary.missing_baseline, 0, "{summary:?}");
    assert_eq!(
        serde_json::from_str::<DiffScopeMetrics>(
            &fs::read_to_string(run_dir.join(RESULT_FILE)).unwrap()
        )
        .unwrap(),
        DiffScopeMetrics {
            files_touched: 1,
            lines_added: 1,
            lines_removed: 1,
            hunks: 1,
        }
    );
}

/// A mutation check swaps files in and out of the environment, so a diff
/// captured after one has run would describe the swap, not the agent's work.
#[test]
fn diff_scope_capture_is_refused_once_mutation_checks_exist() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let iteration_dir = temp.path().join("iteration-1");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&iteration_dir).unwrap();
    fs::write(eval_root.join("source.txt"), "before\n").unwrap();
    baselined_repo(&eval_root);
    let run_dir = iteration_with_one_task(&iteration_dir, &eval_root);
    fs::create_dir_all(run_dir.join("mutation-checks")).unwrap();

    let error = measure_iteration_diff_scopes(&iteration_dir).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("cannot capture diff scope for e1/with_skill after mutation checks have run"),
        "{error}"
    );
    assert!(!run_dir.join(RESULT_FILE).exists());
}

/// A torn-down environment, or one from an iteration built before the
/// baseline ref existed, has nothing to measure against. That is a reported
/// gap, not a failure of the whole stage.
#[test]
fn an_environment_without_a_baseline_ref_is_reported_as_unmeasurable() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let iteration_dir = temp.path().join("iteration-1");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&iteration_dir).unwrap();
    let run_dir = iteration_with_one_task(&iteration_dir, &eval_root);

    let summary = measure_iteration_diff_scopes(&iteration_dir).unwrap();
    assert_eq!(summary.missing_baseline, 1, "{summary:?}");
    assert_eq!(summary.measured, 0, "{summary:?}");
    assert!(
        summary.warnings[0].contains("e1/with_skill"),
        "{:?}",
        summary.warnings
    );
    assert!(
        !run_dir.join(RESULT_FILE).exists(),
        "an unmeasurable task must not freeze a result"
    );
}

/// A changed environment yields a patch beside its metrics — the evidence a
/// judge needs, which the counters alone cannot carry.
#[test]
fn a_measurement_writes_the_patch_beside_its_metrics() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(eval_root.join("source.txt"), "before\n").unwrap();

    baselined_repo(&eval_root);
    fs::write(eval_root.join("source.txt"), "after\n").unwrap();

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();
    let patch = fs::read_to_string(run_dir.join(PATCH_FILE)).unwrap();
    assert!(patch.contains("--- a/source.txt"), "{patch}");
    assert!(patch.contains("-before"), "{patch}");
    assert!(patch.contains("+after"), "{patch}");
    assert!(!record.diffs[0].patch.truncated, "{record:?}");
    assert_eq!(record.diffs[0].patch.bytes, patch.len() as u64);
    assert_eq!(record.diffs[0].patch.path, PATCH_FILE);
}

/// An agent that changed nothing is a real, reportable outcome: zero
/// metrics and a patch that exists and is empty, never a missing artifact.
#[test]
fn a_run_with_no_changes_reports_zero_metrics_and_an_empty_patch() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(eval_root.join("source.txt"), "untouched\n").unwrap();

    baselined_repo(&eval_root);

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();
    assert_eq!(record.metrics, DiffScopeMetrics::default());
    assert_eq!(record.diffs[0].patch.bytes, 0);
    assert!(!record.diffs[0].patch.truncated);
    assert_eq!(fs::read_to_string(run_dir.join(PATCH_FILE)).unwrap(), "");
}

/// The counters say how much changed; this says what. A judge reading the
/// record can see the shape of the work before opening the patch.
#[test]
fn the_record_lists_every_changed_file_with_its_status() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(eval_root.join("kept.txt"), "steady\n").unwrap();
    fs::write(eval_root.join("changed.txt"), "old\n").unwrap();
    fs::write(eval_root.join("removed.txt"), "gone\n").unwrap();

    baselined_repo(&eval_root);

    fs::write(eval_root.join("changed.txt"), "new\n").unwrap();
    fs::remove_file(eval_root.join("removed.txt")).unwrap();
    fs::write(eval_root.join("created.txt"), "fresh\nlines\n").unwrap();

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();
    assert_eq!(
        record.diffs[0].files,
        vec![
            ChangedFile {
                path: "changed.txt".to_string(),
                status: ChangeStatus::Modified,
                lines_added: 1,
                lines_removed: 1,
                final_content: Some(FinalContent::Text {
                    bytes: 4,
                    text: "new\n".to_string(),
                }),
            },
            ChangedFile {
                path: "created.txt".to_string(),
                status: ChangeStatus::Added,
                lines_added: 2,
                lines_removed: 0,
                final_content: None,
            },
            ChangedFile {
                path: "removed.txt".to_string(),
                status: ChangeStatus::Deleted,
                lines_added: 0,
                lines_removed: 1,
                final_content: None,
            },
        ]
    );
}

#[test]
fn a_patch_within_the_cap_is_written_whole() {
    let (kept, truncated) = truncate_patch(b"one\ntwo\n", 64);
    assert_eq!(kept, b"one\ntwo\n");
    assert!(!truncated);
}

#[test]
fn a_patch_past_the_cap_keeps_whole_lines_and_says_it_was_cut() {
    let (kept, truncated) = truncate_patch(b"aaaa\nbbbb\ncccc\n", 12);
    assert!(truncated);
    let text = String::from_utf8(kept).unwrap();
    assert!(text.starts_with("aaaa\nbbbb\n"), "{text}");
    assert!(!text.contains("cccc"), "{text}");
    assert!(text.contains("truncated"), "{text}");
    assert!(text.ends_with('\n'), "{text}");
}

/// One line longer than the whole cap has no boundary to cut on. Capping
/// still wins — an uncapped artifact is the thing being prevented.
#[test]
fn a_patch_with_no_line_boundary_inside_the_cap_is_still_cut() {
    let (kept, truncated) = truncate_patch(b"aaaaaaaaaaaaaaaaaaaa\n", 8);
    assert!(truncated);
    let text = String::from_utf8(kept).unwrap();
    assert!(text.starts_with("aaaaaaaa"), "{text}");
    assert!(text.contains("truncated"), "{text}");
}

/// Capping the evidence must not cap the measurement: the counters describe
/// the whole diff even when the patch beside them stops early.
#[test]
fn a_diff_past_the_cap_is_captured_truncated_while_the_metrics_stay_whole() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();

    baselined_repo(&eval_root);

    let lines = 200_000;
    let bulk: String = (0..lines)
        .map(|n| format!("generated line {n}\n"))
        .collect();
    assert!(
        bulk.len() > PATCH_BYTE_LIMIT,
        "the fixture must exceed the cap"
    );
    fs::write(eval_root.join("generated.txt"), &bulk).unwrap();

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();
    assert!(
        record.diffs[0].patch.truncated,
        "{:?}",
        record.diffs[0].patch
    );
    assert_eq!(record.metrics.lines_added, lines);
    assert_eq!(record.metrics.files_touched, 1);

    let patch = fs::read(run_dir.join(PATCH_FILE)).unwrap();
    assert_eq!(record.diffs[0].patch.bytes, patch.len() as u64);
    assert!(
        patch.len() < bulk.len(),
        "a capped patch must be smaller than the diff it stands for"
    );
    let text = String::from_utf8_lossy(&patch);
    assert!(
        text.trim_end().ends_with("is not captured"),
        "{}",
        &text[text.len() - 200..]
    );
}

/// A real repository ignores its build output, and the baseline commit was
/// built under those same rules — so a run that compiles does not report
/// thousands of touched files. What the runner force-added is tracked
/// despite the rules, and stays measured.
#[test]
fn ignored_files_do_not_count_but_a_force_added_path_still_does() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(eval_root.join(".claude/skills")).unwrap();
    fs::create_dir_all(eval_root.join("src")).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(eval_root.join(".gitignore"), "/build/\n/.claude/\n").unwrap();
    fs::write(eval_root.join(".claude/skills/SKILL.md"), "staged\n").unwrap();
    fs::write(eval_root.join("src/main.rs"), "fn main() {}\n").unwrap();

    baselined_repo(&eval_root);

    fs::create_dir_all(eval_root.join("build")).unwrap();
    fs::write(eval_root.join("build/out.o"), "compiled\n").unwrap();
    fs::write(eval_root.join(".claude/skills/SKILL.md"), "edited\n").unwrap();

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();
    assert_eq!(
        record.diffs[0]
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        vec![".claude/skills/SKILL.md"],
        "{:?}",
        record.diffs[0].files
    );
    assert_eq!(record.metrics.files_touched, 1);
}

/// Git detects renames by default, and would report one entry with no line
/// changes. A rename is two touched files — one created and one deleted —
/// which is what the metric has always meant.
#[test]
fn a_rename_counts_as_the_two_files_it_touches() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    let body = "alpha\nbeta\ngamma\ndelta\n";
    fs::write(eval_root.join("original.txt"), body).unwrap();

    baselined_repo(&eval_root);

    fs::remove_file(eval_root.join("original.txt")).unwrap();
    fs::write(eval_root.join("moved.txt"), body).unwrap();

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();
    assert_eq!(
        record.diffs[0].files,
        vec![
            ChangedFile {
                path: "moved.txt".to_string(),
                status: ChangeStatus::Added,
                lines_added: 4,
                lines_removed: 0,
                final_content: None,
            },
            ChangedFile {
                path: "original.txt".to_string(),
                status: ChangeStatus::Deleted,
                lines_added: 0,
                lines_removed: 4,
                final_content: None,
            },
        ]
    );
    assert_eq!(record.metrics.files_touched, 2);
}

/// The ids a record carries are what was measured, so a reader can re-run
/// Git against them: `base` is the commit the baseline ref named, `head` is
/// where the branch stood, and `tree` is the working tree as a tree object.
#[test]
fn the_environment_diff_records_where_it_was_measured_from() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(eval_root.join("source.txt"), "before\n").unwrap();

    baselined_repo(&eval_root);
    fs::write(eval_root.join("source.txt"), "after\n").unwrap();

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();
    assert_eq!(record.diffs.len(), 1, "{record:?}");
    let diff = &record.diffs[0];
    let isolated = IsolatedGit::new().unwrap();
    assert_eq!(diff.kind, DiffKind::Environment);
    assert_eq!(diff.name, ".");
    assert_eq!(diff.branch.as_deref(), Some("work"));
    assert_eq!(
        diff.base,
        git_out(&isolated, &eval_root, &["rev-parse", BASELINE_REF])
    );
    assert_eq!(
        diff.head,
        git_out(&isolated, &eval_root, &["rev-parse", "HEAD"])
    );
    assert_eq!(diff.base, diff.head);
    assert_eq!(
        git_out(
            &isolated,
            &eval_root,
            &["diff", "--name-only", &diff.base, &diff.tree]
        ),
        "source.txt"
    );
}

/// The recorded ids are enough to reproduce the captured patch with plain
/// `git diff <base> <tree>` run inside the environment.
#[test]
fn git_diff_of_the_recorded_base_and_tree_reproduces_the_patch() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(eval_root.join("source.txt"), "before\n").unwrap();

    baselined_repo(&eval_root);
    fs::write(eval_root.join("source.txt"), "after\n").unwrap();
    fs::write(eval_root.join("created.txt"), "fresh\n").unwrap();

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();
    let diff = &record.diffs[0];
    let isolated = IsolatedGit::new().unwrap();
    let reproduced = isolated.run(&eval_root, &["diff", &diff.base, &diff.tree], &[]);
    assert_eq!(reproduced.status, Some(0));
    assert_eq!(
        String::from_utf8_lossy(&reproduced.stdout),
        fs::read_to_string(run_dir.join(PATCH_FILE)).unwrap()
    );
}

/// A commit the agent made moves `HEAD` but not the baseline, so the diff is
/// still measured from where the run started and the commit's files show.
#[test]
fn a_commit_on_the_environment_branch_moves_head_and_leaves_base() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(eval_root.join("source.txt"), "before\n").unwrap();

    baselined_repo(&eval_root);
    let isolated = IsolatedGit::new().unwrap();
    let baseline = git_out(&isolated, &eval_root, &["rev-parse", BASELINE_REF]);
    fs::write(eval_root.join("b.txt"), "committed\n").unwrap();
    git(&isolated, &eval_root, &["add", "b.txt"]);
    git(
        &isolated,
        &eval_root,
        &[
            "commit",
            "--quiet",
            "--no-gpg-sign",
            "--no-verify",
            "-m",
            "agent work",
        ],
    );

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();
    let diff = &record.diffs[0];
    assert_eq!(diff.base, baseline);
    assert_ne!(diff.head, diff.base);
    assert_eq!(
        diff.head,
        git_out(&isolated, &eval_root, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        diff.files,
        vec![ChangedFile {
            path: "b.txt".to_string(),
            status: ChangeStatus::Added,
            lines_added: 1,
            lines_removed: 0,
            final_content: None,
        }]
    );
}

#[test]
fn a_detached_head_records_no_branch() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(eval_root.join("source.txt"), "before\n").unwrap();

    baselined_repo(&eval_root);
    let isolated = IsolatedGit::new().unwrap();
    git(&isolated, &eval_root, &["checkout", "--quiet", "--detach"]);

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();
    assert_eq!(record.diffs[0].branch, None);
}

/// `git checkout --orphan` leaves `HEAD` pointing at a branch with no commit.
/// There is no commit to name as `head`, so the measurement falls back to the
/// baseline rather than failing.
#[test]
fn an_unborn_head_falls_back_to_the_baseline_commit() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(eval_root.join("source.txt"), "before\n").unwrap();

    baselined_repo(&eval_root);
    let isolated = IsolatedGit::new().unwrap();
    git(
        &isolated,
        &eval_root,
        &["checkout", "--quiet", "--orphan", "other"],
    );

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();
    let diff = &record.diffs[0];
    assert_eq!(diff.head, diff.base);
    assert_eq!(diff.branch.as_deref(), Some("other"));
}

#[test]
fn totals_are_the_saturating_sum_over_diffs() {
    let mut first = DiffRecord::fixture(DiffKind::Environment, ".", vec![]);
    first.metrics = DiffScopeMetrics {
        files_touched: 1,
        lines_added: 2,
        lines_removed: 3,
        hunks: 4,
    };
    let mut second = DiffRecord::fixture(DiffKind::Worktree, "wt", vec![]);
    second.metrics = DiffScopeMetrics {
        files_touched: u64::MAX,
        lines_added: 0,
        lines_removed: 0,
        hunks: 0,
    };

    let record = DiffScopeRecord::from_diffs(vec![first, second]);
    assert_eq!(
        record.metrics,
        DiffScopeMetrics {
            files_touched: u64::MAX,
            lines_added: 2,
            lines_removed: 3,
            hunks: 4,
        }
    );
}

#[test]
fn the_record_serializes_counters_flat_and_each_diff_nested() {
    let record = DiffScopeRecord::from_diffs(vec![DiffRecord::fixture(
        DiffKind::Environment,
        ".",
        vec![ChangedFile {
            path: "NOTES.md".to_string(),
            status: ChangeStatus::Modified,
            lines_added: 3,
            lines_removed: 1,
            final_content: None,
        }],
    )]);
    let zero = "0".repeat(40);

    let value = serde_json::to_value(&record).unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "files_touched": 1,
            "lines_added": 3,
            "lines_removed": 1,
            "hunks": 0,
            "diffs": [{
                "kind": "environment",
                "name": ".",
                "base": zero,
                "head": zero,
                "tree": zero,
                "files_touched": 1,
                "lines_added": 3,
                "lines_removed": 1,
                "hunks": 0,
                "files": [{
                    "path": "NOTES.md",
                    "status": "modified",
                    "lines_added": 3,
                    "lines_removed": 1
                }],
                "patch": {"path": "diff.patch", "bytes": 0, "truncated": false}
            }]
        })
    );
    assert_eq!(
        serde_json::from_value::<DiffScopeRecord>(value).unwrap(),
        record
    );
}

/// A `diff-scope.json` with `files` and `patch` at the top level rather than
/// under `diffs` is not a record the graders can read, so reusing it is
/// refused by name instead.
#[test]
fn a_diff_scope_in_the_old_shape_is_rejected_when_reused() {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let iteration_dir = temp.path().join("iteration-1");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&iteration_dir).unwrap();
    let run_dir = iteration_with_one_task(&iteration_dir, &eval_root);
    fs::write(
        run_dir.join(RESULT_FILE),
        serde_json::json!({
            "files_touched": 0,
            "lines_added": 0,
            "lines_removed": 0,
            "hunks": 0,
            "files": [],
            "patch": {"path": "diff.patch", "bytes": 0, "truncated": false}
        })
        .to_string(),
    )
    .unwrap();

    let error = measure_iteration_diff_scopes(&iteration_dir).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("does not match the diff-scope schema"),
        "{error}"
    );
}

/// What `measure_task_diff` reports after `edit` changed an environment that
/// held `files` at the baseline.
fn measure_after(files: &[(&str, &[u8])], edit: impl FnOnce(&Path)) -> DiffScopeRecord {
    let temp = tempfile::TempDir::new().unwrap();
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    for (path, bytes) in files {
        fs::write(eval_root.join(path), bytes).unwrap();
    }
    baselined_repo(&eval_root);
    edit(&eval_root);
    measure_task_diff(&eval_root, &run_dir).unwrap()
}

fn text(bytes: u64, text: &str) -> Option<FinalContent> {
    Some(FinalContent::Text {
        bytes,
        text: text.to_string(),
    })
}

fn omitted(bytes: u64, omitted: ContentOmission) -> Option<FinalContent> {
    Some(FinalContent::Omitted { bytes, omitted })
}

fn contents(record: &DiffScopeRecord) -> Vec<Option<FinalContent>> {
    record.diffs[0]
        .files
        .iter()
        .map(|file| file.final_content.clone())
        .collect()
}

#[test]
fn a_modified_text_file_records_its_final_content() {
    let record = measure_after(&[("source.txt", b"before\n")], |root| {
        fs::write(root.join("source.txt"), "after\n").unwrap();
    });

    assert_eq!(contents(&record), vec![text(6, "after\n")]);
}

#[test]
fn added_deleted_and_binary_files_record_no_text() {
    let files: [(&str, &[u8]); 2] = [("deleted.txt", b"gone\n"), ("binary.dat", b"text\n")];
    let record = measure_after(&files, |root| {
        fs::write(root.join("added.txt"), "new\n").unwrap();
        fs::remove_file(root.join("deleted.txt")).unwrap();
        fs::write(root.join("binary.dat"), b"a\0b").unwrap();
    });

    // Git's path order: added.txt, binary.dat, deleted.txt.
    assert_eq!(
        contents(&record),
        vec![None, omitted(3, ContentOmission::NotText), None]
    );
}

#[test]
fn a_modified_symlink_records_no_final_content() {
    let temp = tempfile::TempDir::new().unwrap();
    if crate::core::fs::skip_without_symlinks(
        temp.path(),
        "a_modified_symlink_records_no_final_content",
    ) {
        return;
    }
    let eval_root = temp.path().join("env");
    let run_dir = temp.path().join("run");
    fs::create_dir_all(&eval_root).unwrap();
    fs::create_dir_all(&run_dir).unwrap();
    crate::core::fs::create_symlink(Path::new("first.txt"), &eval_root.join("link")).unwrap();
    baselined_repo(&eval_root);
    fs::remove_file(eval_root.join("link")).unwrap();
    crate::core::fs::create_symlink(Path::new("second.txt"), &eval_root.join("link")).unwrap();

    let record = measure_task_diff(&eval_root, &run_dir).unwrap();

    assert_eq!(record.diffs[0].files.len(), 1);
    assert_eq!(contents(&record), vec![None]);
}

#[test]
fn a_modified_file_over_sixteen_kib_is_recorded_as_too_large() {
    let record = measure_after(&[("big.txt", &[b'a'; 20_000])], |root| {
        fs::write(root.join("big.txt"), [b'b'; 20_000]).unwrap();
    });

    assert_eq!(
        contents(&record),
        vec![omitted(20_000, ContentOmission::TooLarge)]
    );
}

#[test]
fn the_file_count_cap_leaves_later_files_unread() {
    let names: Vec<String> = (0..70).map(|n| format!("f{n:02}.txt")).collect();
    let files: Vec<(&str, &[u8])> = names
        .iter()
        .map(|name| (name.as_str(), &b"before\n"[..]))
        .collect();
    let record = measure_after(&files, |root| {
        for name in &names {
            fs::write(root.join(name), "after\n").unwrap();
        }
    });

    let kept = contents(&record);
    assert_eq!(kept.len(), 70);
    assert!(
        kept[..64]
            .iter()
            .all(|content| *content == text(6, "after\n"))
    );
    assert!(
        kept[64..]
            .iter()
            .all(|content| *content == omitted(6, ContentOmission::RunCap))
    );
}

#[test]
fn the_byte_cap_leaves_later_files_unread() {
    let names: Vec<String> = (0..8).map(|n| format!("f{n}.txt")).collect();
    let files: Vec<(&str, &[u8])> = names
        .iter()
        .map(|name| (name.as_str(), &[b'a'; 15_000][..]))
        .collect();
    let record = measure_after(&files, |root| {
        for name in &names {
            fs::write(root.join(name), [b'b'; 15_000]).unwrap();
        }
    });

    let kept = contents(&record);
    assert!(
        kept[..6]
            .iter()
            .all(|content| matches!(content, Some(FinalContent::Text { bytes: 15_000, .. })))
    );
    assert!(
        kept[6..]
            .iter()
            .all(|content| *content == omitted(15_000, ContentOmission::RunCap))
    );
}

#[test]
fn final_content_serializes_as_text_or_omitted() {
    let kept = text(6, "after\n").unwrap();
    let left_out = omitted(20_000, ContentOmission::TooLarge).unwrap();
    assert_eq!(
        serde_json::to_value(&kept).unwrap(),
        serde_json::json!({"bytes": 6, "text": "after\n"})
    );
    assert_eq!(
        serde_json::to_value(&left_out).unwrap(),
        serde_json::json!({"bytes": 20_000, "omitted": "too_large"})
    );
    for content in [kept.clone(), left_out] {
        let value = serde_json::to_value(&content).unwrap();
        assert_eq!(
            serde_json::from_value::<FinalContent>(value).unwrap(),
            content
        );
    }

    let mut file = ChangedFile {
        path: "a.rs".to_string(),
        status: ChangeStatus::Modified,
        lines_added: 1,
        lines_removed: 1,
        final_content: None,
    };
    let key = |file: &ChangedFile| {
        serde_json::to_value(file)
            .unwrap()
            .get("final_content")
            .cloned()
    };
    assert_eq!(key(&file), None);
    file.final_content = Some(kept);
    assert_eq!(key(&file).unwrap()["text"], "after\n");
}
