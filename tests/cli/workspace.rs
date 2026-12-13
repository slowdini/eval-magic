//! Workspace lifecycle subcommands: `snapshot`, `promote-baseline`, `teardown`.

use crate::helpers::{canonical_root, skill_eval};
use eval_magic::core::layout;
use predicates::str::contains;
use std::fs;

/// Write `<skill-dir>/mr-review/SKILL.md` and return `(skill_dir, skill_sub)`.
fn write_skill_md(root: &std::path::Path, body: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    fs::create_dir_all(&skill_sub).unwrap();
    fs::write(skill_sub.join("SKILL.md"), body).unwrap();
    (skill_dir, skill_sub)
}

/// Run git with deterministic identity / no signing, asserting success.
fn git(args: &[&str], cwd: &std::path::Path) {
    let status = crate::helpers::git_command()
        .args([
            "-c",
            "user.email=eval@test",
            "-c",
            "user.name=eval",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(cwd)
        .status()
        .expect("git should run");
    assert!(status.success(), "git {args:?} failed");
}

/// Write the `conditions.json` a run records. `promote-baseline` locates each
/// cell through the recorded condition names.
fn write_conditions(iteration_dir: &std::path::Path, conditions: &[&str]) {
    let entries: Vec<serde_json::Value> = conditions
        .iter()
        .map(|name| serde_json::json!({ "name": name, "blind_key": format!("k-{name}"), "skill_path": null }))
        .collect();
    let record = serde_json::json!({
        "mode": "new-skill",
        "conditions": entries,
        "timestamp": "2026-05-27T00:00:00.000Z",
        "harness": "claude-code",
    });
    fs::create_dir_all(iteration_dir).unwrap();
    fs::write(iteration_dir.join("conditions.json"), record.to_string()).unwrap();
}

/// `promote-baseline`: copies benchmark + gradings into the committed baseline,
/// drops the marker, and reports success with an empty stderr.
#[test]
fn promote_baseline_copies_artifacts_and_reports() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_sub) = write_skill_md(&root, "---\nname: mr-review\n---\nbody\n");

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-2");
    let cond_dir = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    fs::create_dir_all(&cond_dir).unwrap();
    fs::write(
        iteration_dir.join("benchmark.json"),
        r#"{"delta":{"pass_rate":0.5}}"#,
    )
    .unwrap();
    fs::write(
        cond_dir.join("grading.json"),
        r#"{"summary":{"pass_rate":1}}"#,
    )
    .unwrap();
    fs::write(
        cond_dir.join("judge-evidence.md"),
        "# Judge evidence bundle\n\nexact bounded evidence\n",
    )
    .unwrap();

    write_conditions(&iteration_dir, &["with_skill"]);

    skill_eval()
        .current_dir(&cwd)
        .args(["promote-baseline", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "2"])
        .assert()
        .success()
        .stderr("")
        .stdout(contains("Promoted baseline for mr-review"))
        .stdout(contains("1 grading file "))
        .stdout(contains("1 evidence bundle"));

    let baseline = skill_sub.join("evals").join("baseline");
    assert!(baseline.join("benchmark.json").exists());
    assert!(baseline.join("grading/e1__with_skill.json").exists());
    assert_eq!(
        fs::read_to_string(baseline.join("evidence/e1__with_skill.md")).unwrap(),
        "# Judge evidence bundle\n\nexact bounded evidence\n"
    );
    assert!(baseline.join("BASELINE.md").exists());
    assert!(iteration_dir.join(".promoted.json").exists());
}

/// Promotion keeps every independent judge vote in the grading artifact while
/// retaining the one bounded evidence bundle all of those votes inspected.
#[test]
fn promote_baseline_preserves_sampled_grading_and_shared_evidence() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_sub) = write_skill_md(&root, "---\nname: mr-review\n---\nbody\n");

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-2");
    let cond_dir = layout::cell_dir(&iteration_dir, "e1", "new_skill");
    fs::create_dir_all(&cond_dir).unwrap();
    fs::write(
        iteration_dir.join("benchmark.json"),
        r#"{"delta":{"pass_rate":0.5,"vote_proportion":0.5,"pass_power_k":0.0625}}"#,
    )
    .unwrap();
    let grading = r#"{
      "summary":{"total":1,"pass_rate":0.5,"vote_proportion":0.5,"pass_power_k":0.0625},
      "assertion_results":[{
        "id":"clear","grader":"llm_judge",
        "votes":{"passed":2,"failed":2,"total":4,"proportion":0.5,"pass_power_k":0.0625},
        "judge_samples":[
          {"sample_index":1,"passed":true,"evidence":"yes","confidence":0.8},
          {"sample_index":2,"passed":true,"evidence":"yes","confidence":0.8},
          {"sample_index":3,"passed":false,"evidence":"no","confidence":0.7},
          {"sample_index":4,"passed":false,"evidence":"no","confidence":0.7}
        ]
      }],
      "meta_results":[]
    }"#;
    fs::write(cond_dir.join("grading.json"), grading).unwrap();
    fs::write(
        cond_dir.join("judge-evidence.md"),
        "# Judge evidence bundle\n\nshared by four samples\n",
    )
    .unwrap();

    write_conditions(&iteration_dir, &["new_skill"]);

    skill_eval()
        .current_dir(&cwd)
        .args(["promote-baseline", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "2"])
        .assert()
        .success()
        .stdout(contains("1 grading file "))
        .stdout(contains("1 evidence bundle"));

    let baseline = skill_sub.join("evals").join("baseline");
    // Promotion rewrites the file through the redactor, so the layout may differ; the content,
    // including every sampled vote, must not.
    let promoted: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(baseline.join("grading/e1__new_skill.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        promoted,
        serde_json::from_str::<serde_json::Value>(grading).unwrap()
    );
    assert_eq!(
        fs::read_to_string(baseline.join("evidence/e1__new_skill.md")).unwrap(),
        "# Judge evidence bundle\n\nshared by four samples\n"
    );
}

/// `promote-baseline`: a multi-run (`runs > 1`) cell stores each run's grading
/// and exact bounded evidence under matching `__r<k>` filenames.
#[test]
fn promote_baseline_captures_multi_run_gradings() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_sub) = write_skill_md(&root, "---\nname: mr-review\n---\nbody\n");

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-2");
    fs::create_dir_all(&iteration_dir).unwrap();
    fs::write(
        iteration_dir.join("benchmark.json"),
        r#"{"delta":{"pass_rate":0.5}}"#,
    )
    .unwrap();
    // eval-e1 ran with `runs: 2` → gradings nested under run-<k>/.
    for k in 1..=2 {
        let run_dir = layout::cell_dir(&iteration_dir, "e1", "with_skill").join(format!("run-{k}"));
        fs::create_dir_all(&run_dir).unwrap();
        fs::write(
            run_dir.join("grading.json"),
            r#"{"summary":{"pass_rate":1}}"#,
        )
        .unwrap();
        fs::write(
            run_dir.join("judge-evidence.md"),
            format!("# Judge evidence bundle\n\nrun {k}\n"),
        )
        .unwrap();
    }

    write_conditions(&iteration_dir, &["with_skill"]);

    skill_eval()
        .current_dir(&cwd)
        .args(["promote-baseline", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "2"])
        .assert()
        .success()
        .stderr("")
        .stdout(contains("2 grading files"))
        .stdout(contains("2 evidence bundles"));

    let baseline = skill_sub.join("evals").join("baseline");
    assert!(baseline.join("grading/e1__with_skill__r1.json").exists());
    assert!(baseline.join("grading/e1__with_skill__r2.json").exists());
    assert_eq!(
        fs::read_to_string(baseline.join("evidence/e1__with_skill__r1.md")).unwrap(),
        "# Judge evidence bundle\n\nrun 1\n"
    );
    assert_eq!(
        fs::read_to_string(baseline.join("evidence/e1__with_skill__r2.md")).unwrap(),
        "# Judge evidence bundle\n\nrun 2\n"
    );
}

/// `promote-baseline`: a run cell dispatched but never graded is surfaced as a
/// stderr warning instead of being silently dropped.
#[test]
fn promote_baseline_warns_when_run_cells_missing_gradings() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, _skill_sub) = write_skill_md(&root, "---\nname: mr-review\n---\nbody\n");

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-2");
    fs::create_dir_all(&iteration_dir).unwrap();
    fs::write(
        iteration_dir.join("benchmark.json"),
        r#"{"delta":{"pass_rate":0.5}}"#,
    )
    .unwrap();
    let cell = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    let run1 = cell.join("run-1");
    fs::create_dir_all(&run1).unwrap();
    fs::write(run1.join("grading.json"), r#"{"summary":{"pass_rate":1}}"#).unwrap();
    // run-2 dispatched but never graded.
    fs::create_dir_all(cell.join("run-2")).unwrap();

    write_conditions(&iteration_dir, &["with_skill"]);

    skill_eval()
        .current_dir(&cwd)
        .args(["promote-baseline", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "2"])
        .assert()
        .success()
        .stderr(contains("missing grading.json"))
        .stderr(contains("1 run cell missing judge-evidence.md"));
}

/// A missing legacy bundle cannot leave an older run's evidence beside the new
/// grading, where it would appear to support a verdict it never informed.
#[test]
fn promote_baseline_removes_stale_evidence_when_legacy_bundle_is_missing() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_sub) = write_skill_md(&root, "---\nname: mr-review\n---\nbody\n");
    let stale = skill_sub
        .join("evals/baseline/evidence")
        .join("e1__with_skill.md");
    fs::create_dir_all(stale.parent().unwrap()).unwrap();
    fs::write(&stale, "stale evidence from an older baseline\n").unwrap();

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-2");
    let cond_dir = layout::cell_dir(&iteration_dir, "e1", "with_skill");
    fs::create_dir_all(&cond_dir).unwrap();
    fs::write(
        iteration_dir.join("benchmark.json"),
        r#"{"delta":{"pass_rate":0.5}}"#,
    )
    .unwrap();
    fs::write(
        cond_dir.join("grading.json"),
        r#"{"summary":{"pass_rate":1}}"#,
    )
    .unwrap();

    write_conditions(&iteration_dir, &["with_skill"]);

    skill_eval()
        .current_dir(&cwd)
        .args(["promote-baseline", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "2"])
        .assert()
        .success()
        .stderr(contains("1 run cell missing judge-evidence.md"));

    assert!(
        !stale.exists(),
        "a prior bundle cannot describe a new grading"
    );
}

/// `promote-baseline`: a fresh promotion (no prior NOTES.md) writes a stub and
/// says so on stdout, keeping stderr clean.
#[test]
fn promote_baseline_writes_notes_stub_and_reports_it() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_sub) = write_skill_md(&root, "---\nname: mr-review\n---\nbody\n");

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    fs::create_dir_all(&iteration_dir).unwrap();
    fs::write(
        iteration_dir.join("benchmark.json"),
        r#"{"delta":{"pass_rate":0}}"#,
    )
    .unwrap();

    write_conditions(&iteration_dir, &["with_skill", "without_skill"]);

    skill_eval()
        .current_dir(&cwd)
        .args(["promote-baseline", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1"])
        .assert()
        .success()
        .stderr("")
        .stdout(contains("NOTES.md stub"));

    let notes =
        fs::read_to_string(skill_sub.join("evals").join("baseline").join("NOTES.md")).unwrap();
    assert!(notes.contains("iteration-1"));
}

/// `promote-baseline`: a pre-existing NOTES.md is kept byte-identical, and a
/// warning on stderr says it was retained from the prior baseline.
#[test]
fn promote_baseline_warns_when_prior_notes_retained() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_sub) = write_skill_md(&root, "---\nname: mr-review\n---\nbody\n");

    let baseline = skill_sub.join("evals").join("baseline");
    fs::create_dir_all(&baseline).unwrap();
    fs::write(baseline.join("NOTES.md"), "notes from iteration-1\n").unwrap();

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-2");
    fs::create_dir_all(&iteration_dir).unwrap();
    fs::write(
        iteration_dir.join("benchmark.json"),
        r#"{"delta":{"pass_rate":0}}"#,
    )
    .unwrap();

    write_conditions(&iteration_dir, &["with_skill", "without_skill"]);

    skill_eval()
        .current_dir(&cwd)
        .args(["promote-baseline", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "2"])
        .assert()
        .success()
        .stderr(contains("NOTES.md retained from prior baseline"));

    assert_eq!(
        fs::read_to_string(baseline.join("NOTES.md")).unwrap(),
        "notes from iteration-1\n"
    );
}

/// `promote-baseline`: a missing iteration fails non-zero, naming the iteration.
#[test]
fn promote_baseline_fails_clearly_when_iteration_missing() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, _skill_sub) = write_skill_md(&root, "---\nname: mr-review\n---\nbody\n");
    let cwd = root.join("work");
    fs::create_dir_all(&cwd).unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["promote-baseline", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "9"])
        .assert()
        .failure()
        .stderr(contains("iteration-9"));
}

/// `snapshot` (working tree): copies SKILL.md, records working-tree provenance.
#[test]
fn snapshot_working_tree_copies_and_records_provenance() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, _skill_sub) = write_skill_md(&root, "v2 working tree\n");
    let cwd = root.join("work");
    fs::create_dir_all(&cwd).unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["snapshot", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--label", "wt"])
        .assert()
        .success()
        .stdout(contains("Snapshotted mr-review →"));

    let snap = cwd.join(".eval-magic/mr-review/snapshots/wt");
    assert_eq!(
        fs::read_to_string(snap.join("SKILL.md")).unwrap(),
        "v2 working tree\n"
    );
    let meta: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(snap.join(".snapshot-meta.json")).unwrap())
            .unwrap();
    assert_eq!(meta["source"], "working-tree");
}

#[test]
fn snapshot_defaults_to_baseline_label() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, _skill_sub) = write_skill_md(&root, "v2 working tree\n");
    let cwd = root.join("work");
    fs::create_dir_all(&cwd).unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["snapshot", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review"])
        .assert()
        .success()
        .stdout(contains("Snapshotted mr-review"));

    assert_eq!(
        fs::read_to_string(cwd.join(".eval-magic/mr-review/snapshots/baseline/SKILL.md")).unwrap(),
        "v2 working tree\n"
    );
}

/// `snapshot --ref`: reads the committed content from a git ref, leaving the
/// working tree untouched, and records ref provenance.
#[test]
fn snapshot_ref_reads_committed_content() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, skill_sub) = write_skill_md(&root, "v1 baseline\n");
    git(&["init", "-q"], &root);
    git(&["add", "-A"], &root);
    git(&["commit", "-q", "-m", "v1"], &root);
    fs::write(skill_sub.join("SKILL.md"), "v2 working tree\n").unwrap();

    let cwd = root.join("work");
    fs::create_dir_all(&cwd).unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["snapshot", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--label", "old", "--ref", "HEAD"])
        .assert()
        .success()
        .stdout(contains("Snapshotted mr-review at HEAD →"));

    let snap = cwd.join(".eval-magic/mr-review/snapshots/old");
    assert_eq!(
        fs::read_to_string(snap.join("SKILL.md")).unwrap(),
        "v1 baseline\n"
    );
    // Working tree still holds v2 (no clobber).
    assert_eq!(
        fs::read_to_string(skill_sub.join("SKILL.md")).unwrap(),
        "v2 working tree\n"
    );
    let meta: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(snap.join(".snapshot-meta.json")).unwrap())
            .unwrap();
    assert_eq!(meta["source"], "ref");
    assert_eq!(meta["ref"], "HEAD");
}

/// An inherited `GIT_DIR` / `GIT_WORK_TREE` / `GIT_INDEX_FILE` (git exports
/// them to hooks run from a linked worktree) must not redirect the binary's own
/// git calls at some other repository.
#[test]
fn snapshot_ref_ignores_inherited_git_routing_variables() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, _skill_sub) = write_skill_md(&root, "v1 baseline\n");
    git(&["init", "-q"], &root);
    git(&["add", "-A"], &root);
    git(&["commit", "-q", "-m", "v1"], &root);

    let decoy = root.join("decoy");
    fs::create_dir_all(&decoy).unwrap();
    git(&["init", "-q"], &decoy);
    fs::write(decoy.join("keep.txt"), "keep\n").unwrap();
    git(&["add", "-A"], &decoy);
    git(&["commit", "-q", "-m", "decoy"], &decoy);
    let observe = || {
        let git_out = |args: &[&str]| {
            let mut command = crate::helpers::git_command();
            command.args(args).current_dir(&decoy);
            eval_magic::core::clear_git_environment(&mut command);
            String::from_utf8_lossy(&command.output().unwrap().stdout).into_owned()
        };
        (
            git_out(&["status", "--porcelain=v1", "--ignored"]),
            git_out(&["rev-parse", "HEAD"]),
            git_out(&["config", "core.bare"]),
            fs::read(decoy.join(".git/index")).unwrap(),
        )
    };
    let before = observe();

    let cwd = root.join("work");
    fs::create_dir_all(&cwd).unwrap();
    skill_eval()
        .current_dir(&cwd)
        .env("GIT_DIR", decoy.join(".git"))
        .env("GIT_WORK_TREE", &decoy)
        .env("GIT_INDEX_FILE", decoy.join(".git/index"))
        .args(["snapshot", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--label", "old", "--ref", "HEAD"])
        .assert()
        .success()
        .stdout(contains("Snapshotted mr-review at HEAD →"));

    assert_eq!(observe(), before, "the decoy repository was touched");
}

/// `teardown`: removes a promoted iteration, keeps an unpromoted one with
/// results, and warns about it (pointing at `promote-baseline`).
#[test]
fn teardown_reclaims_promoted_and_keeps_uncommitted() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, _skill_sub) = write_skill_md(&root, "---\nname: mr-review\n---\nbody\n");

    let cwd = root.join("work");
    let skill_ws = cwd.join(".eval-magic").join("mr-review");
    let promoted = skill_ws.join("iteration-1");
    let kept = skill_ws.join("iteration-2");
    fs::create_dir_all(&promoted).unwrap();
    fs::create_dir_all(&kept).unwrap();
    fs::write(promoted.join("benchmark.json"), "{}").unwrap();
    fs::write(promoted.join(".promoted.json"), r#"{"commit":"abc"}"#).unwrap();
    fs::write(kept.join("benchmark.json"), "{}").unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["teardown", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review"])
        .assert()
        .success()
        .stdout(contains("Reclaimed 1 workspace iteration(s)"))
        .stderr(contains("Kept 1 workspace iteration(s)"))
        .stderr(contains("promote-baseline"))
        .stderr(contains("--discard"));

    assert!(!promoted.exists());
    assert!(kept.exists());
}

/// `teardown`: the discard hint names the workspace the run actually used.
///
/// The eval home moved out of the skill repo, but the hint kept naming the old
/// `.eval-magic/<skill>/` default — a path that no longer exists, printed beside
/// a `promote-baseline` command carrying the correct absolute `--workspace-dir`
/// (#298). Only a workspace away from the legacy default can catch it. The hint now
/// offers `teardown --discard`, whose target flags carry the workspace.
#[test]
fn teardown_discard_hint_names_the_workspace_the_run_used() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, _skill_sub) = write_skill_md(&root, "---\nname: mr-review\n---\nbody\n");

    let cwd = root.join("work");
    let workspace = root.join("eval-home");
    let kept = workspace.join("mr-review").join("iteration-1");
    fs::create_dir_all(&cwd).unwrap();
    fs::create_dir_all(&kept).unwrap();
    fs::write(kept.join("benchmark.json"), "{}").unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["teardown", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--workspace-dir"])
        .arg(&workspace)
        .assert()
        .success()
        .stderr(contains("or throw one away:"))
        .stderr(contains(format!(
            "--workspace-dir {} --iteration <N> --discard",
            workspace.display()
        )));

    assert!(kept.exists());
}

/// `teardown --discard` names the iteration it deletes, so it cannot default to "the latest".
#[test]
fn teardown_discard_requires_an_iteration() {
    let (_tmp, root) = canonical_root();
    let (skill_dir, _skill_sub) = write_skill_md(&root, "---\nname: mr-review\n---\nbody\n");
    let cwd = root.join("work");
    fs::create_dir_all(&cwd).unwrap();

    skill_eval()
        .current_dir(&cwd)
        .args(["teardown", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--discard"])
        .assert()
        .failure()
        .code(2)
        .stderr(contains("--iteration"));
}
