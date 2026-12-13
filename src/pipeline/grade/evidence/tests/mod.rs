//! Unit tests for the evidence bundle, split by what they cover.

use std::fs;

use serde_json::{Value, json};

use crate::core::ToolInvocation;
use crate::core::layout;

use super::*;

pub(super) fn realistic_record() -> RunRecord {
    serde_json::from_value(json!({
        "eval_id": "add-cache",
        "condition": "with_skill",
        "skill_path": "/work/skills/tdd/SKILL.md",
        "prompt": "Add a bounded cache and cover eviction with tests.",
        "files": ["TASK.md"],
        "final_message": "Implemented the cache and its eviction tests.",
        "tool_invocations": [
            {
                "name": "Read", "args": {"file_path": "src/cache.rs"},
                "ordinal": 0, "result": "existing cache implementation"
            },
            {
                "name": "Bash", "args": {"command": "cargo test cache"},
                "ordinal": 1, "result": "test result: ok"
            }
        ],
        "total_tokens": 4200,
        "duration_ms": 12345,
        "conversation": {
            "status": "completed",
            "delivered_followups": 1,
            "events": [
                {"type": "user_message", "ordinal": 0, "round": 1,
                 "text": "Add a bounded cache and cover eviction with tests."},
                {"type": "tool_invocation", "ordinal": 1, "round": 1,
                 "name": "Read", "args": {"file_path": "src/cache.rs"}},
                {"type": "assistant_message", "ordinal": 2, "round": 1,
                 "text": "Should eviction be LRU?"},
                {"type": "user_message", "ordinal": 3, "round": 2,
                 "text": "Use the recommended LRU policy."},
                {"type": "assistant_message", "ordinal": 4, "round": 2,
                 "text": "Implemented the cache and its eviction tests."}
            ]
        },
        "codebase": {
            "kind": "git", "source": "https://example.test/service.git",
            "ref": "main", "revision": "abc123def456", "branch": "main",
            "exclude_skill_sources": false
        },
        "skill_source": {
            "kind": "path", "source": "../skills/tdd", "branch": "dev",
            "revision": "789fed", "dirty": true, "siblings": ["verify"]
        }
    }))
    .unwrap()
}

/// [`realistic_record`] with a presented-and-approved plan whose `artifact_path` is `artifact_path`.
pub(super) fn record_with_plan(artifact_path: Option<&str>) -> RunRecord {
    let mut record = serde_json::to_value(realistic_record()).unwrap();
    record["conversation"]["plan"] = json!({
        "presented_in_round": 1,
        "approved_in_round": 2,
        "signal": "plan_file"
    });
    if let Some(path) = artifact_path {
        record["conversation"]["plan"]["artifact_path"] = json!(path);
    }
    serde_json::from_value(record).unwrap()
}

pub(super) fn file_json(path: &str, status: &str, added: u64, removed: u64) -> Value {
    json!({
        "path": path, "status": status,
        "lines_added": added, "lines_removed": removed
    })
}

/// One entry of `diffs`, with the counters of its files and placeholder ids.
pub(super) fn diff_json(
    kind: &str,
    name: &str,
    branch: Option<&str>,
    files: Vec<Value>,
    hunks: u64,
    patch_path: &str,
    patch_bytes: usize,
) -> Value {
    let sum = |key: &str| -> u64 { files.iter().map(|file| file[key].as_u64().unwrap()).sum() };
    let zero = "0".repeat(40);
    let mut diff = json!({
        "kind": kind, "name": name,
        "base": zero, "head": zero, "tree": zero,
        "files_touched": files.len(),
        "lines_added": sum("lines_added"),
        "lines_removed": sum("lines_removed"),
        "hunks": hunks,
        "files": files,
        "patch": {"path": patch_path, "bytes": patch_bytes, "truncated": false}
    });
    if let Some(branch) = branch {
        diff["branch"] = json!(branch);
    }
    diff
}

/// A `diff-scope.json` whose totals are the sums over `diffs`.
pub(super) fn diff_scope_json(diffs: Vec<Value>) -> Value {
    let total = |key: &str| -> u64 { diffs.iter().map(|diff| diff[key].as_u64().unwrap()).sum() };
    json!({
        "files_touched": total("files_touched"),
        "lines_added": total("lines_added"),
        "lines_removed": total("lines_removed"),
        "hunks": total("hunks"),
        "diffs": diffs
    })
}

pub(super) fn write_diff_scope(run_dir: &Path, diff_scope: &Value) {
    fs::write(
        run_dir.join("diff-scope.json"),
        serde_json::to_string(diff_scope).unwrap(),
    )
    .unwrap();
}

pub(super) fn bundle_with(record: &RunRecord, run_dir: &Path) -> EvidenceBundle {
    build_evidence_bundle(
        record,
        &run_dir.join("run.json"),
        &run_dir.join("outputs"),
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap()
}

mod diffs;
mod judge_record;
mod plan;
mod sections;
mod truncation;
