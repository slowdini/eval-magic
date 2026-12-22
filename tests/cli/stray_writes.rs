//! The `detect-stray-writes` subcommand.

use crate::helpers::{resolved, skill_eval};
use eval_magic::core::layout;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// `detect-stray-writes` reports a live-source read per run in stray-writes.json.
#[test]
fn detect_stray_writes_reports_live_source_reads() {
    use serde_json::json;

    let tmp = TempDir::new().unwrap();
    // realpath: the binary reads its cwd resolved (macOS /var → /private/var), so
    // fixture paths must match that form for prefix checks to line up.
    let root = resolved(tmp.path());
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    fs::create_dir_all(&skill_sub).unwrap();
    fs::write(
        skill_sub.join("SKILL.md"),
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
    )
    .unwrap();
    let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "e1", "old_skill");
    fs::create_dir_all(&cond_dir).unwrap();

    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "revision",
            "conditions": [
                {"name": "old_skill", "blind_key": "k-old_skill", "skill_path": skill_md},
                {"name": "new_skill", "blind_key": "k-new_skill", "skill_path": skill_md},
            ],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();

    fs::write(
        cond_dir.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "e1",
            "condition": "old_skill",
            "skill_path": skill_md,
            "prompt": "do the task",
            "files": [],
            "final_message": "done",
            "tool_invocations": [
                {"name": "Read", "args": {"file_path": skill_md}, "ordinal": 0},
                {"name": "Write", "args": {"file_path": cond_dir.join("outputs").join("answer.md").to_string_lossy()}, "ordinal": 1},
            ],
            "total_tokens": null,
            "duration_ms": null,
        }))
        .unwrap(),
    )
    .unwrap();

    skill_eval()
        .current_dir(&cwd)
        .arg("detect-stray-writes")
        .arg("--skill-dir")
        .arg(&skill_dir)
        .arg("--skill")
        .arg("mr-review")
        .arg("--iteration")
        .arg("1")
        .assert()
        .success();

    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(iteration_dir.join("stray-writes.json")).unwrap())
            .unwrap();
    assert_eq!(report["totals"]["live_source_reads"], json!(1));
    assert_eq!(report["totals"]["violations"], json!(0));
    assert_eq!(report["runs"].as_array().unwrap().len(), 1);
    assert_eq!(report["runs"][0]["eval_id"], json!("e1"));
    assert_eq!(report["runs"][0]["condition"], json!("old_skill"));
    assert_eq!(
        report["runs"][0]["live_source_reads"][0]["tool"],
        json!("Read")
    );
    assert_eq!(
        report["runs"][0]["live_source_reads"][0]["path"],
        json!(skill_md)
    );
}

fn audit_command(
    tmp: &TempDir,
    invocations: impl FnOnce(&Path) -> serde_json::Value,
) -> (assert_cmd::Command, PathBuf) {
    use serde_json::json;

    let root = resolved(tmp.path());
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    fs::create_dir_all(&skill_sub).unwrap();
    fs::write(
        skill_sub.join("SKILL.md"),
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
    )
    .unwrap();
    let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "e1", "old_skill");
    fs::create_dir_all(&cond_dir).unwrap();

    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "revision",
            "conditions": [
                {"name": "old_skill", "blind_key": "k-old_skill", "skill_path": skill_md},
                {"name": "new_skill", "blind_key": "k-new_skill", "skill_path": skill_md},
            ],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();

    fs::write(
        cond_dir.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "e1",
            "condition": "old_skill",
            "skill_path": skill_md,
            "prompt": "do the task",
            "files": [],
            "final_message": "done",
            "tool_invocations": invocations(&iteration_dir),
            "total_tokens": null,
            "duration_ms": null,
        }))
        .unwrap(),
    )
    .unwrap();

    let mut command = skill_eval();
    command
        .current_dir(&cwd)
        .arg("detect-stray-writes")
        .arg("--skill-dir")
        .arg(&skill_dir)
        .arg("--skill")
        .arg("mr-review")
        .arg("--iteration")
        .arg("1");
    (command, iteration_dir)
}

#[test]
fn detect_stray_writes_flags_unverifiable_when_nothing_was_inspected() {
    let tmp = TempDir::new().unwrap();
    let (mut command, _) = audit_command(&tmp, |_| serde_json::json!([]));
    command
        .assert()
        .success()
        .stderr(contains("Unverifiable"))
        .stderr(contains("issues/new").not())
        .stdout(contains("No out-of-bounds").not());
}

#[test]
fn unresolved_executables_have_local_evidence_and_one_reporting_hint_per_audit() {
    use serde_json::json;

    let tmp = TempDir::new().unwrap();
    let (mut command, iteration) = audit_command(&tmp, |_| {
        json!([
            {"name": "Bash", "args": {"command": "echo $INPUT"}, "ordinal": 0},
            {"name": "Bash", "args": {"command": "$CHECKER private-argument"}, "ordinal": 1},
            {"name": "command_execution", "args": {"command": "$OTHER --version"}, "ordinal": 2},
        ])
    });
    fs::write(
        iteration.join("dispatch.json"),
        json!({"tasks": [{"eval_id": "e1", "condition": "old_skill", "eval_root": iteration}]})
            .to_string(),
    )
    .unwrap();

    command
        .assert()
        .success()
        .stdout(contains("No out-of-bounds").not())
        .stderr(contains("unresolved executable"))
        .stderr(contains("ordinal 1"))
        .stderr(contains("https://github.com/slowdini/eval-magic/issues/new").count(1))
        .stderr(contains("sanitized"))
        .stderr(contains("tainted").not())
        .stderr(contains("private-argument").not());

    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(iteration.join("stray-writes.json")).unwrap()).unwrap();
    assert_eq!(report["totals"]["violations"], 0);
    assert_eq!(report["totals"]["warnings"], 2);
    let warnings = &report["runs"][0]["warnings"];
    assert_eq!(warnings[0]["ordinal"], 1);
    assert_eq!(warnings[0]["command"], "$CHECKER private-argument");
    assert_eq!(warnings[1]["tool"], "command_execution");
    assert_eq!(warnings[1]["ordinal"], 2);
    let denials: serde_json::Value =
        serde_json::from_slice(&fs::read(iteration.join("guard-denials.json")).unwrap()).unwrap();
    assert_eq!(denials["total_denials"], 0);
}

/// Without a `dispatch.json` eval_root for the run, the detector must not
/// fabricate a task boundary. It skips out-of-bounds classification and logs why.
#[test]
fn detect_stray_writes_skips_write_classification_without_dispatch_eval_root() {
    use serde_json::json;

    let tmp = TempDir::new().unwrap();
    let (mut command, iteration_dir) = audit_command(&tmp, |iteration| {
        // A framework output is outside the condition directory. Without a
        // recorded task root the detector cannot judge that write.
        let env_output = iteration.join("env/.eval-magic-outputs/eval-e1/old_skill/answer.md");
        json!([
            {"name": "Write", "args": {"file_path": env_output}, "ordinal": 0},
            {"name": "Bash", "args": {"command": "$CHECKER"}, "ordinal": 1},
        ])
    });
    command
        .assert()
        .success()
        .stderr(contains("no eval_root in dispatch.json"))
        .stderr(contains("unresolved executable"));

    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(iteration_dir.join("stray-writes.json")).unwrap())
            .unwrap();
    assert_eq!(report["totals"]["violations"], json!(0));
    // Identifying a dynamic executable needs no filesystem boundary.
    assert_eq!(report["totals"]["warnings"], json!(1));
}

/// With `dispatch.json` carrying the task's eval_root, the detector permits
/// ordinary source edits anywhere in that private task environment and flags
/// only writes that leave it.
#[test]
fn detect_stray_writes_uses_eval_root_boundary_from_dispatch() {
    use serde_json::json;

    let tmp = TempDir::new().unwrap();
    let root = resolved(tmp.path());
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    fs::create_dir_all(&skill_sub).unwrap();
    fs::write(
        skill_sub.join("SKILL.md"),
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
    )
    .unwrap();
    let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "e1", "old_skill");
    fs::create_dir_all(&cond_dir).unwrap();

    let eval_root = iteration_dir.join("env-g1-old_skill").join("eval-e1");
    let outputs_dir = eval_root
        .join(".eval-magic-outputs")
        .join("eval-e1")
        .join("old_skill");
    let output_artifact = outputs_dir.join("answer.md").to_string_lossy().into_owned();
    let source_edit = eval_root.join("src/lib.rs").to_string_lossy().into_owned();
    let stray = iteration_dir
        .join("notes.md")
        .to_string_lossy()
        .into_owned();

    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "revision",
            "conditions": [
                {"name": "old_skill", "blind_key": "k-old_skill", "skill_path": skill_md},
                {"name": "new_skill", "blind_key": "k-new_skill", "skill_path": skill_md},
            ],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();

    // dispatch.json carries both framework outputs and the broader task boundary.
    fs::write(
        iteration_dir.join("dispatch.json"),
        serde_json::to_string(&json!({
            "tasks": [
                {
                    "eval_id": "e1",
                    "condition": "old_skill",
                    "outputs_dir": outputs_dir.to_string_lossy(),
                    "eval_root": eval_root.to_string_lossy(),
                    "guard_policy": { "allow_commands": ["cargo test"] },
                }
            ],
        }))
        .unwrap(),
    )
    .unwrap();

    fs::write(
        cond_dir.join("run.json"),
        serde_json::to_string(&json!({
            "eval_id": "e1",
            "condition": "old_skill",
            "skill_path": skill_md,
            "prompt": "do the task",
            "files": [],
            "final_message": "done",
            "tool_invocations": [
                {"name": "Write", "args": {"file_path": output_artifact}, "ordinal": 0},
                {"name": "Edit", "args": {"file_path": source_edit}, "ordinal": 1},
                {"name": "Write", "args": {"file_path": stray}, "ordinal": 2},
                {"name": "Bash", "args": {"command": "cargo test --workspace"}, "ordinal": 3},
            ],
            "total_tokens": null,
            "duration_ms": null,
        }))
        .unwrap(),
    )
    .unwrap();

    skill_eval()
        .current_dir(&cwd)
        .arg("detect-stray-writes")
        .arg("--skill-dir")
        .arg(&skill_dir)
        .arg("--skill")
        .arg("mr-review")
        .arg("--iteration")
        .arg("1")
        .assert()
        .success()
        .stderr(contains("tainted"))
        .stderr(contains("issues/new").not());

    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(iteration_dir.join("stray-writes.json")).unwrap())
            .unwrap();
    assert_eq!(report["totals"]["violations"], json!(1));
    assert_eq!(report["totals"]["warnings"], json!(0));
    assert_eq!(report["runs"].as_array().unwrap().len(), 1);
    assert_eq!(report["runs"][0]["violations"][0]["path"], json!(stray));
}

/// `detect-stray-writes` scans every `run-<k>` subdirectory of a condition cell
/// and tags each report entry with its run index.
#[test]
fn detect_stray_writes_scans_nested_run_dirs_and_reports_run_index() {
    use serde_json::json;

    let tmp = TempDir::new().unwrap();
    let root = resolved(tmp.path());
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    fs::create_dir_all(&skill_sub).unwrap();
    fs::write(
        skill_sub.join("SKILL.md"),
        "---\nname: mr-review\ndescription: review MRs\n---\n\nbody\n",
    )
    .unwrap();
    let skill_md = skill_sub.join("SKILL.md").to_string_lossy().into_owned();

    let cwd = root.join("work");
    let iteration_dir = cwd
        .join(".eval-magic")
        .join("mr-review")
        .join("iteration-1");
    let cond_dir = layout::cell_dir(&iteration_dir, "e1", "old_skill");
    fs::create_dir_all(&iteration_dir).unwrap();

    fs::write(
        iteration_dir.join("conditions.json"),
        serde_json::to_string(&json!({
            "mode": "revision",
            "conditions": [
                {"name": "old_skill", "blind_key": "k-old_skill", "skill_path": skill_md},
                {"name": "new_skill", "blind_key": "k-new_skill", "skill_path": skill_md},
            ],
            "timestamp": "2026-06-08T00:00:00.000Z",
            "harness": "claude-code",
        }))
        .unwrap(),
    )
    .unwrap();

    // run-1 is clean; run-2 reads the live skill source.
    for (k, invocations) in [
        (1, json!([])),
        (
            2,
            json!([{"name": "Read", "args": {"file_path": skill_md}, "ordinal": 0}]),
        ),
    ] {
        let run_dir = cond_dir.join(format!("run-{k}"));
        fs::create_dir_all(&run_dir).unwrap();
        fs::write(
            run_dir.join("run.json"),
            serde_json::to_string(&json!({
                "eval_id": "e1",
                "condition": "old_skill",
                "skill_path": skill_md,
                "prompt": "do the task",
                "files": [],
                "final_message": "done",
                "tool_invocations": invocations,
                "total_tokens": null,
                "duration_ms": null,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    skill_eval()
        .current_dir(&cwd)
        .arg("detect-stray-writes")
        .arg("--skill-dir")
        .arg(&skill_dir)
        .arg("--skill")
        .arg("mr-review")
        .arg("--iteration")
        .arg("1")
        .assert()
        .success();

    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(iteration_dir.join("stray-writes.json")).unwrap())
            .unwrap();
    assert_eq!(report["totals"]["live_source_reads"], json!(1));
    let runs = report["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "only the offending run is reported");
    assert_eq!(runs[0]["eval_id"], json!("e1"));
    assert_eq!(runs[0]["condition"], json!("old_skill"));
    assert_eq!(runs[0]["run_index"], json!(2));
}
