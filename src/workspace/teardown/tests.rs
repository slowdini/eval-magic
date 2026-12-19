//! Unit tests for tearing down an iteration's workspace state.

use super::*;
use crate::core::layout;
use std::path::PathBuf;
use tempfile::TempDir;

/// Write `body` to `path`, creating parent dirs.
fn write(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[derive(Default)]
struct IterOpts {
    promoted: bool,
    benchmark: bool,
    run_record: bool,
    grading: bool,
    multi_run_record: bool,
    multi_run_grading: bool,
    scaffolding_only: bool,
}

fn make_iteration(ws: &Path, skill: &str, iteration: &str, opts: IterOpts) -> PathBuf {
    let dir = ws.join(skill).join(iteration);
    fs::create_dir_all(&dir).unwrap();
    if opts.scaffolding_only {
        write(&dir.join("dispatch.json"), "[]\n");
    }
    if opts.benchmark {
        write(
            &dir.join("benchmark.json"),
            "{\"delta\":{\"pass_rate\":0.5}}\n",
        );
    }
    if opts.run_record {
        write(
            &layout::cell_dir(&dir, "e1", "with_skill").join("run.json"),
            "{\"eval_id\":\"e1\"}\n",
        );
    }
    if opts.grading {
        write(
            &layout::cell_dir(&dir, "e1", "with_skill").join("grading.json"),
            "{\"summary\":{\"pass_rate\":1}}\n",
        );
    }
    if opts.multi_run_record {
        write(
            &layout::cell_dir(&dir, "e1", "with_skill").join("run-1/run.json"),
            "{\"eval_id\":\"e1\"}\n",
        );
    }
    if opts.multi_run_grading {
        write(
            &layout::cell_dir(&dir, "e1", "with_skill").join("run-2/grading.json"),
            "{\"summary\":{\"pass_rate\":1}}\n",
        );
    }
    if opts.promoted {
        write(&dir.join(PROMOTED_MARKER), "{\"commit\":\"abc1234\"}\n");
    }
    dir
}

fn make_snapshot(ws: &Path, skill: &str, label: &str, source: Option<&str>) -> PathBuf {
    let dir = ws.join(skill).join("snapshots").join(label);
    fs::create_dir_all(&dir).unwrap();
    write(&dir.join("SKILL.md"), "snapshot body\n");
    match source {
        Some("ref") => write(
            &dir.join(SNAPSHOT_META),
            "{\"source\":\"ref\",\"ref\":\"HEAD~1\"}\n",
        ),
        Some(s) => write(
            &dir.join(SNAPSHOT_META),
            &format!("{{\"source\":\"{s}\"}}\n"),
        ),
        None => {}
    }
    dir
}

fn kept_names(s: &WorkspaceCleanupSummary) -> Vec<String> {
    s.kept_iterations
        .iter()
        .map(|k| k.iteration.clone())
        .collect()
}

#[test]
fn removes_promoted_iteration_and_prunes_workspace() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            promoted: true,
            benchmark: true,
            grading: true,
            ..Default::default()
        },
    );

    let summary = cleanup_workspace(&ws, "mr-review", None);

    assert!(!iter.exists());
    assert_eq!(summary.removed_iterations, vec!["iteration-1"]);
    assert!(summary.workspace_removed);
    assert!(!ws.join("mr-review").exists());
    assert!(!ws.exists());
}

/// Create `<envs_dir>/env-g1-c1/marker.txt` for the iteration at `iter`.
fn make_environment(iter: &Path) -> PathBuf {
    let env = crate::core::layout::envs_dir(iter).join("env-g1-c1");
    write(&env.join("marker.txt"), "agent workspace\n");
    env
}

#[test]
fn removing_an_iteration_removes_its_environments_and_prunes_the_envs_dir() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            promoted: true,
            benchmark: true,
            ..Default::default()
        },
    );
    let env = make_environment(&iter);

    cleanup_workspace(&ws, "mr-review", None);

    assert!(!env.exists());
    assert!(!ws.join(".envs").exists());
    assert!(!ws.exists());
}

#[test]
fn a_kept_iteration_keeps_its_environments() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );
    let env = make_environment(&iter);

    cleanup_workspace(&ws, "mr-review", None);

    assert!(env.join("marker.txt").exists());
}

/// A judge directory of the iteration at `iter`: the per-task scratch a judge runs from.
fn make_judge_dir(iter: &Path) -> PathBuf {
    let dir = layout::judges_dir(iter).join("j0123456789abcdef");
    write(&dir.join("prompt.txt"), "left by an interrupted judge\n");
    dir
}

#[test]
fn removing_an_iteration_removes_its_judge_directories_and_prunes_the_judges_dir() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            promoted: true,
            benchmark: true,
            ..Default::default()
        },
    );
    let judge = make_judge_dir(&iter);
    let scope = judge.parent().unwrap().to_path_buf();
    assert!(scope.is_dir());

    cleanup_workspace(&ws, "mr-review", None);

    assert!(!judge.exists());
    assert!(!scope.exists());
    assert!(!ws.join(layout::JUDGES_DIR_NAME).exists());
    assert!(!ws.exists());
}

#[test]
fn a_kept_iteration_loses_its_judge_directories() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );
    let judge = make_judge_dir(&iter);

    let summary = cleanup_workspace(&ws, "mr-review", None);

    assert_eq!(kept_names(&summary), vec!["iteration-1"]);
    assert!(iter.join("benchmark.json").exists());
    assert!(
        !judge.exists(),
        "scratch of an interrupted judge is not a result"
    );
    assert!(!ws.join(layout::JUDGES_DIR_NAME).exists());
}

#[test]
fn another_skills_judge_directories_survive_cleanup() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let cleaned = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            promoted: true,
            benchmark: true,
            ..Default::default()
        },
    );
    let other = make_iteration(
        &ws,
        "other-skill",
        "iteration-1",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );
    let cleaned_judge = make_judge_dir(&cleaned);
    let other_judge = make_judge_dir(&other);

    cleanup_workspace(&ws, "mr-review", None);

    assert!(!cleaned_judge.exists());
    assert!(other_judge.join("prompt.txt").exists());
    assert!(ws.join(layout::JUDGES_DIR_NAME).is_dir());
}

#[test]
fn teardown_removes_calibration_from_a_kept_iteration() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );
    write(&iter.join("calibration/calibration.json"), "{}\n");

    let summary = cleanup_workspace(&ws, "mr-review", None);

    assert_eq!(kept_names(&summary), vec!["iteration-1"]);
    assert!(iter.join("benchmark.json").exists());
    assert!(!iter.join("calibration").exists());
}

#[test]
fn another_skills_environments_survive_cleanup() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let cleaned = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            promoted: true,
            benchmark: true,
            ..Default::default()
        },
    );
    let other = make_iteration(
        &ws,
        "other-skill",
        "iteration-1",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );
    let cleaned_env = make_environment(&cleaned);
    let other_env = make_environment(&other);

    cleanup_workspace(&ws, "mr-review", None);

    assert!(!cleaned_env.exists());
    assert!(other_env.join("marker.txt").exists());
    assert!(ws.join(".envs").is_dir());
}

#[test]
fn keeps_unpromoted_iteration_with_benchmark_and_reports_it() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );

    let summary = cleanup_workspace(&ws, "mr-review", None);

    assert!(iter.exists());
    assert_eq!(summary.removed_iterations, Vec::<String>::new());
    assert_eq!(kept_names(&summary), vec!["iteration-1"]);
    assert!(ws.exists());
}

#[test]
fn keeps_unpromoted_iteration_with_only_a_run_record() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            run_record: true,
            ..Default::default()
        },
    );

    let summary = cleanup_workspace(&ws, "mr-review", None);

    assert!(iter.exists());
    assert_eq!(kept_names(&summary), vec!["iteration-1"]);
}

#[test]
fn discard_removes_the_named_iteration_that_holds_results_and_reports_it() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );

    let summary = cleanup_workspace(&ws, "mr-review", Some(1));

    assert!(!iter.exists());
    assert_eq!(summary.removed_iterations, vec!["iteration-1"]);
    assert_eq!(summary.discarded_iterations, vec!["iteration-1"]);
    assert!(summary.kept_iterations.is_empty());
}

#[test]
fn discard_leaves_other_iterations_with_results_kept() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let discarded = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );
    let other = make_iteration(
        &ws,
        "mr-review",
        "iteration-2",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );

    let summary = cleanup_workspace(&ws, "mr-review", Some(1));

    assert!(!discarded.exists());
    assert!(other.exists());
    assert_eq!(kept_names(&summary), vec!["iteration-2"]);
    assert_eq!(summary.discarded_iterations, vec!["iteration-1"]);
}

#[test]
fn discard_of_a_scaffolding_iteration_is_not_reported_as_discarded() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            scaffolding_only: true,
            ..Default::default()
        },
    );

    let summary = cleanup_workspace(&ws, "mr-review", Some(1));

    assert!(!iter.exists());
    assert_eq!(summary.removed_iterations, vec!["iteration-1"]);
    assert!(summary.discarded_iterations.is_empty());
}

#[test]
fn discard_of_an_iteration_that_does_not_exist_changes_nothing() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );

    let summary = cleanup_workspace(&ws, "mr-review", Some(9));

    assert!(iter.exists());
    assert_eq!(kept_names(&summary), vec!["iteration-1"]);
    assert!(summary.discarded_iterations.is_empty());
}

#[test]
fn discarding_an_iteration_also_removes_its_task_envs() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-2",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );
    let env = make_environment(&iter);
    let scope = env.parent().unwrap().to_path_buf();
    assert!(scope.is_dir());

    cleanup_workspace(&ws, "mr-review", Some(2));

    assert!(!scope.exists());
    assert!(!ws.join(layout::ENVS_DIR_NAME).exists());
}

#[test]
fn keeps_unpromoted_iteration_with_only_a_multi_run_record() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            multi_run_record: true,
            ..Default::default()
        },
    );

    let summary = cleanup_workspace(&ws, "mr-review", None);

    assert!(iter.exists());
    assert_eq!(kept_names(&summary), vec!["iteration-1"]);
}

#[test]
fn keeps_unpromoted_iteration_with_only_a_multi_run_grading() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            multi_run_grading: true,
            ..Default::default()
        },
    );

    let summary = cleanup_workspace(&ws, "mr-review", None);

    assert!(iter.exists());
    assert_eq!(kept_names(&summary), vec!["iteration-1"]);
}

#[test]
fn removes_unpromoted_scaffolding_only_iteration() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let iter = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            scaffolding_only: true,
            ..Default::default()
        },
    );

    let summary = cleanup_workspace(&ws, "mr-review", None);

    assert!(!iter.exists());
    assert_eq!(summary.removed_iterations, vec!["iteration-1"]);
}

#[test]
fn mixed_promoted_removed_kept_with_results_skill_dir_not_pruned() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let promoted = make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            promoted: true,
            benchmark: true,
            ..Default::default()
        },
    );
    let kept = make_iteration(
        &ws,
        "mr-review",
        "iteration-2",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );

    let summary = cleanup_workspace(&ws, "mr-review", None);

    assert!(!promoted.exists());
    assert!(kept.exists());
    assert_eq!(summary.removed_iterations, vec!["iteration-1"]);
    assert_eq!(kept_names(&summary), vec!["iteration-2"]);
    assert!(!summary.workspace_removed);
    assert!(ws.join("mr-review").exists());
}

#[test]
fn removes_ref_snapshots_keeps_working_tree_and_legacy() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    let ref_snap = make_snapshot(&ws, "mr-review", "old-ref", Some("ref"));
    let wt_snap = make_snapshot(&ws, "mr-review", "wt", Some("working-tree"));
    let legacy_snap = make_snapshot(&ws, "mr-review", "legacy", None);

    let summary = cleanup_workspace(&ws, "mr-review", None);

    assert!(!ref_snap.exists());
    assert!(wt_snap.exists());
    assert!(legacy_snap.exists());
    assert_eq!(summary.removed_snapshots, vec!["old-ref"]);
    assert_eq!(summary.kept_snapshots, vec!["legacy", "wt"]);
}

#[test]
fn never_touches_another_skill_and_leaves_workspace_root_intact() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();
    make_iteration(
        &ws,
        "mr-review",
        "iteration-1",
        IterOpts {
            promoted: true,
            ..Default::default()
        },
    );
    let other_iter = make_iteration(
        &ws,
        "other-skill",
        "iteration-1",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );

    cleanup_workspace(&ws, "mr-review", None);

    assert!(!ws.join("mr-review").exists());
    assert!(other_iter.exists());
    assert!(ws.exists());
}

#[test]
fn empty_summary_when_skill_has_no_workspace() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join(".eval-magic");
    fs::create_dir_all(&ws).unwrap();

    let summary = cleanup_workspace(&ws, "never-ran", None);

    assert_eq!(summary, WorkspaceCleanupSummary::default());
}

#[test]
fn scoped_cleanup_keeps_prepared_siblings_and_reclaims_idle_scaffolding() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path();
    let selected = make_iteration(
        ws,
        "skill",
        "iteration-6",
        IterOpts {
            benchmark: true,
            ..Default::default()
        },
    );
    let prepared = make_iteration(
        ws,
        "skill",
        "iteration-1",
        IterOpts {
            promoted: true,
            ..Default::default()
        },
    );
    let staged = make_iteration(ws, "skill", "iteration-2", IterOpts::default());
    let incomplete = make_iteration(ws, "skill", "iteration-3", IterOpts::default());
    let bare = make_iteration(ws, "skill", "iteration-4", IterOpts::default());
    let promoted = make_iteration(
        ws,
        "skill",
        "iteration-5",
        IterOpts {
            promoted: true,
            ..Default::default()
        },
    );
    write(
        &make_environment(&prepared).join(".claude/skills/.write-guard.json"),
        "{\"active\":true}",
    );
    let staged_env = make_environment(&staged);
    let scratch = layout::judges_dir(&staged);
    write(&scratch.join("judge.txt"), "scratch");
    let consulting = make_iteration(ws, "skill", "iteration-7", IterOpts::default());
    for iteration in [&selected, &consulting] {
        write(
            &layout::responders_dir(iteration).join("r123/prompt.txt"),
            "interrupted",
        );
    }
    let capture =
        layout::cell_dir(&selected, "e1", "with_skill").join("responder/turn-1/verdict.json");
    write(&capture, "{}");
    write(&incomplete.join("env-prep.json"), "partial");
    let snapshot = make_snapshot(ws, "skill", "ref", Some("ref"));

    cleanup_workspace_for_teardown(
        ws,
        "skill",
        TeardownScope {
            selected: Some(6),
            sweep_siblings: false,
            discard_selected: false,
            selected_inspection_incomplete: false,
        },
    );
    assert!(!layout::responders_dir(&selected).exists());
    for path in [
        &capture,
        &consulting,
        &layout::responders_dir(&consulting),
        &prepared,
        &staged_env,
        &scratch,
        &incomplete,
        &bare,
        &promoted,
        &snapshot,
    ] {
        assert!(
            path.exists(),
            "{} should survive explicit teardown",
            path.display()
        );
    }

    cleanup_workspace_for_teardown(
        ws,
        "skill",
        TeardownScope {
            selected: Some(6),
            sweep_siblings: true,
            discard_selected: false,
            selected_inspection_incomplete: false,
        },
    );
    for path in [
        &capture,
        &consulting,
        &layout::responders_dir(&consulting),
        &prepared,
        &staged_env,
        &scratch,
        &incomplete,
        &snapshot,
    ] {
        assert!(
            path.exists(),
            "{} should survive default teardown",
            path.display()
        );
    }
    assert!(!bare.exists());
    assert!(!promoted.exists());
}

#[test]
fn teardown_does_not_read_linked_result_paths() {
    let tmp = TempDir::new().unwrap();
    if crate::core::fs::skip_without_symlinks(
        tmp.path(),
        "teardown_does_not_read_linked_result_paths",
    ) {
        return;
    }
    let ws = tmp.path().join("workspace");
    let iter = make_iteration(&ws, "skill", "iteration-1", IterOpts::default());
    let unrelated = tmp.path().join("unrelated");
    fs::create_dir_all(&unrelated).unwrap();
    crate::core::fs::create_symlink(&unrelated, &iter.join("eval-1")).unwrap();
    cleanup_workspace_for_teardown(
        &ws,
        "skill",
        TeardownScope {
            selected: Some(1),
            sweep_siblings: true,
            discard_selected: false,
            selected_inspection_incomplete: false,
        },
    );
    assert!(iter.exists(), "unknown result state should be preserved");
}
