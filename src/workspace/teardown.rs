//! End-of-run workspace cleanup.
//!
//! Reclaim a skill's ephemeral
//! `.eval-magic/<skill>/` subtree without ever destroying results the user
//! hasn't moved into version control.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::core::fs::checked_path;

use crate::core::layout;
use crate::pipeline::run_slots;

/// Marker `promote-baseline` drops into an iteration dir once that iteration's
/// durable results (benchmark + gradings) are committed under the skill's
/// `evals/baseline/`. Teardown treats its presence as "safe to delete".
pub const PROMOTED_MARKER: &str = ".promoted.json";

/// Provenance the `snapshot` command writes into each `snapshots/<label>/` dir,
/// recording whether it was materialized from a git ref (reproducible) or copied
/// from the working tree (not reproducible). Teardown only reclaims ref snapshots.
pub const SNAPSHOT_META: &str = ".snapshot-meta.json";

/// An iteration kept during cleanup because it still holds uncommitted results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptIteration {
    pub iteration: String,
    pub reason: String,
}

/// What [`cleanup_workspace`] removed and kept.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WorkspaceCleanupSummary {
    /// Iteration dir names removed (promoted, or pure scaffolding, or discarded).
    pub removed_iterations: Vec<String>,
    /// Iterations removed because `--discard` named them while they held results that were
    /// never promoted. Also listed in `removed_iterations`.
    pub discarded_iterations: Vec<String>,
    /// Iterations kept because they hold uncommitted results, with the reason.
    pub kept_iterations: Vec<KeptIteration>,
    /// Snapshot labels removed (reproducible from a git ref).
    pub removed_snapshots: Vec<String>,
    /// Snapshot labels kept (working-tree or legacy, can't be regenerated).
    pub kept_snapshots: Vec<String>,
    /// True when the skill's whole workspace subtree was removed.
    pub workspace_removed: bool,
}

/// The reason string attached to a kept, unpromoted iteration.
const UNCOMMITTED_REASON: &str = "uncommitted results — not promoted to evals/baseline/";

/// End-of-run cleanup of a skill's `.eval-magic/<skill>/` subtree.
///
/// Per iteration: promoted (marker present) → removed; unpromoted but holding
/// captured results → kept and reported; unpromoted scaffolding → removed. A
/// removed iteration takes its task environments with it; a kept one keeps them.
/// `discard` names one iteration number whose unpromoted results are removed
/// instead of kept, and recorded in `discarded_iterations`; every other
/// iteration follows the rules above. A number that names no iteration changes
/// nothing.
/// A kept iteration still loses its calibration and judge scratch: neither is a result. Per
/// snapshot: ref-sourced → removed; working-tree or legacy → kept. Empty parents (`snapshots/`,
/// the skill dir, the workspace's `.envs/` and `.judges/`, the workspace root) are pruned, but a
/// non-empty one — e.g. another skill's artifacts — is never touched.
pub fn cleanup_workspace(
    workspace_root: &Path,
    skill_name: &str,
    discard: Option<u32>,
) -> WorkspaceCleanupSummary {
    let mut summary = WorkspaceCleanupSummary::default();

    let skill_dir = workspace_root.join(skill_name);
    if !skill_dir.exists() {
        return summary;
    }

    for name in sorted_entry_names(&skill_dir) {
        if !name.starts_with("iteration-") {
            continue;
        }
        let iter_dir = skill_dir.join(&name);
        if !iter_dir.is_dir() {
            continue;
        }
        let holds_unpromoted_results =
            !iter_dir.join(PROMOTED_MARKER).exists() && iteration_has_results(&iter_dir);
        if !holds_unpromoted_results {
            remove_iteration(&iter_dir);
            summary.removed_iterations.push(name);
        } else if is_discard_target(&name, discard) {
            remove_iteration(&iter_dir);
            summary.removed_iterations.push(name.clone());
            summary.discarded_iterations.push(name);
        } else {
            // Calibration is scratch for a rubric, not a result of this iteration.
            let _ = fs::remove_dir_all(layout::calibration_dir(&iter_dir));
            // So are the directories of a judge that was interrupted before it could clean up.
            let _ = fs::remove_dir_all(layout::judges_dir(&iter_dir));
            summary.kept_iterations.push(KeptIteration {
                iteration: name,
                reason: UNCOMMITTED_REASON.to_string(),
            });
        }
    }
    // The envs directory is shared by every skill in the workspace; it goes only
    // once the last iteration's environments are gone.
    prune_if_empty(&workspace_root.join(layout::ENVS_DIR_NAME));
    // Likewise the judges directory, which holds the scratch of every skill's judges.
    prune_if_empty(&workspace_root.join(layout::JUDGES_DIR_NAME));

    let snapshots_dir = skill_dir.join("snapshots");
    if snapshots_dir.exists() {
        for name in sorted_entry_names(&snapshots_dir) {
            let snap_dir = snapshots_dir.join(&name);
            if !snap_dir.is_dir() {
                continue;
            }
            if snapshot_source(&snap_dir).as_deref() == Some("ref") {
                let _ = fs::remove_dir_all(&snap_dir);
                summary.removed_snapshots.push(name);
            } else {
                summary.kept_snapshots.push(name);
            }
        }
        prune_if_empty(&snapshots_dir);
    }

    prune_if_empty(&skill_dir);
    summary.workspace_removed = !skill_dir.exists();
    prune_if_empty(workspace_root);

    summary
}

pub(crate) struct TeardownScope {
    pub selected: Option<u32>,
    pub sweep_siblings: bool,
    pub discard_selected: bool,
    pub selected_inspection_incomplete: bool,
}

pub(crate) fn teardown_iterations(
    root: &Path,
    skill_name: &str,
) -> io::Result<Vec<(u32, PathBuf)>> {
    let namespace = root.join(skill_name);
    if !checked_path(root, &namespace, true)? {
        return Ok(Vec::new());
    }
    let mut iterations = Vec::new();
    for entry in fs::read_dir(&namespace)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(n) = name
            .to_str()
            .and_then(|s| s.strip_prefix("iteration-"))
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if name == format!("iteration-{n}").as_str() {
            iterations.push((n, entry.path()));
        }
    }
    iterations.sort_by_key(|(n, _)| *n);
    Ok(iterations)
}

pub(crate) fn cleanup_workspace_for_teardown(
    root: &Path,
    skill_name: &str,
    scope: TeardownScope,
) -> (WorkspaceCleanupSummary, Vec<KeptIteration>) {
    let mut summary = WorkspaceCleanupSummary::default();
    let mut deferred = Vec::new();
    let iterations = match teardown_iterations(root, skill_name) {
        Ok(iterations) => iterations,
        Err(e) => {
            deferred.push(KeptIteration {
                iteration: scope
                    .selected
                    .map_or_else(|| skill_name.to_owned(), |n| format!("iteration-{n}")),
                reason: e.to_string(),
            });
            return (summary, deferred);
        }
    };
    let mut deferred_sibling = false;
    for (n, dir) in iterations {
        let selected = Some(n) == scope.selected;
        let name = format!("iteration-{n}");
        let mut kept_results = false;
        let mut idle_sibling = false;
        let result = (|| -> io::Result<bool> {
            if !checked_path(root, &dir, true)? {
                return Err(io::Error::other("iteration disappeared"));
            }
            let promoted = checked_path(root, &dir.join(PROMOTED_MARKER), false);
            if selected && scope.discard_selected {
                kept_results = !matches!(promoted, Ok(true))
                    && scoped_iteration_has_results(&dir).unwrap_or(false);
                scoped_remove_iteration(root, &dir)?;
                if kept_results {
                    summary.discarded_iterations.push(name.clone());
                    kept_results = false;
                }
                return Ok(true);
            }
            let promoted = promoted?;
            let holds_results = scoped_iteration_has_results(&dir)?;
            kept_results = !promoted && holds_results;
            if selected {
                if scope.selected_inspection_incomplete {
                    return Ok(false);
                }
                if kept_results {
                    let scratch = [layout::calibration_dir(&dir), layout::judges_dir(&dir)];
                    let scratch = checked_dirs(root, scratch)?;
                    for path in scratch {
                        fs::remove_dir_all(path)?;
                    }
                    return Ok(false);
                }
                scoped_remove_iteration(root, &dir)?;
                return Ok(true);
            }
            if kept_results
                || !checked_dirs(
                    root,
                    [
                        layout::envs_dir(&dir),
                        layout::judges_dir(&dir),
                        layout::calibration_dir(&dir),
                    ],
                )?
                .is_empty()
            {
                return Ok(false);
            }
            if !promoted {
                for path in ["conditions.json", "dispatch.json", "env-prep.json"] {
                    if checked_path(root, &dir.join(path), false)? {
                        return Ok(false);
                    }
                }
                if !checked_dirs(
                    root,
                    [
                        dir.join("env-prep"),
                        dir.join(".skills"),
                        layout::suite_copy_dir(&dir),
                    ],
                )?
                .is_empty()
                {
                    return Ok(false);
                }
            }
            idle_sibling = !scope.sweep_siblings;
            if !idle_sibling {
                fs::remove_dir_all(&dir)?;
            }
            Ok(!idle_sibling)
        })();
        match result {
            Ok(true) => summary.removed_iterations.push(name),
            Ok(false) if idle_sibling => {}
            other => {
                deferred_sibling |= !selected;
                if kept_results {
                    summary.kept_iterations.push(KeptIteration {
                        iteration: name.clone(),
                        reason: UNCOMMITTED_REASON.to_owned(),
                    });
                }
                if !kept_results || other.is_err() {
                    deferred.push(KeptIteration {
                        iteration: name,
                        reason: other.err().map(|e| e.to_string()).unwrap_or_default(),
                    });
                }
            }
        }
    }

    let skill_dir = root.join(skill_name);
    let snapshots = skill_dir.join("snapshots");
    if scope.sweep_siblings
        && !deferred_sibling
        && !scope.selected_inspection_incomplete
        && matches!(checked_path(root, &snapshots, true), Ok(true))
    {
        for name in sorted_entry_names(&snapshots) {
            let snap = snapshots.join(&name);
            if matches!(
                checked_path(root, &snap.join(SNAPSHOT_META), false),
                Ok(true)
            ) && snapshot_source(&snap).as_deref() == Some("ref")
                && fs::remove_dir_all(&snap).is_ok()
            {
                summary.removed_snapshots.push(name);
            } else {
                summary.kept_snapshots.push(name);
            }
        }
        let _ = fs::remove_dir(snapshots);
    }
    for dir in [
        root.join(layout::ENVS_DIR_NAME),
        root.join(layout::JUDGES_DIR_NAME),
        skill_dir.clone(),
        root.to_path_buf(),
    ] {
        let _ = fs::remove_dir(dir);
    }
    summary.workspace_removed = matches!(checked_path(root, &skill_dir, true), Ok(false));
    (summary, deferred)
}

fn checked_dirs<const N: usize>(root: &Path, paths: [PathBuf; N]) -> io::Result<Vec<PathBuf>> {
    let mut existing = Vec::new();
    for path in paths {
        if checked_path(root, &path, true)? {
            existing.push(path);
        }
    }
    Ok(existing)
}

fn scoped_remove_iteration(root: &Path, dir: &Path) -> io::Result<()> {
    let paths = checked_dirs(
        root,
        [
            layout::envs_dir(dir),
            layout::judges_dir(dir),
            layout::calibration_dir(dir),
            dir.to_path_buf(),
        ],
    )?;
    for path in paths {
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

fn scoped_iteration_has_results(dir: &Path) -> io::Result<bool> {
    let records = |slot: &Path| -> io::Result<bool> {
        Ok(checked_path(dir, &slot.join("run.json"), false)?
            || checked_path(dir, &slot.join("grading.json"), false)?)
    };
    if checked_path(dir, &dir.join("benchmark.json"), false)? {
        return Ok(true);
    }
    for eval in fs::read_dir(dir)? {
        let eval = eval?;
        if !eval.file_name().to_string_lossy().starts_with("eval-") {
            continue;
        }
        if !entry_is_directory(&eval)? {
            continue;
        }
        for cell in fs::read_dir(eval.path())? {
            let cell = cell?;
            if !entry_is_directory(&cell)? {
                continue;
            }
            if records(&cell.path())? {
                return Ok(true);
            }
            for slot in fs::read_dir(cell.path())? {
                let slot = slot?;
                if slot
                    .file_name()
                    .to_string_lossy()
                    .strip_prefix("run-")
                    .is_some_and(|key| key.parse::<u32>().is_ok())
                    && entry_is_directory(&slot)?
                    && records(&slot.path())?
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn entry_is_directory(entry: &fs::DirEntry) -> io::Result<bool> {
    let kind = entry.file_type()?;
    if kind.is_symlink() {
        return Err(io::Error::other(format!(
            "unsafe path {}",
            entry.path().display()
        )));
    }
    Ok(kind.is_dir())
}

/// Whether the iteration directory `name` is the one `--discard` named.
fn is_discard_target(name: &str, discard: Option<u32>) -> bool {
    discard.is_some_and(|n| name == format!("iteration-{n}"))
}

/// Remove an iteration directory together with its task environments and judge directories,
/// which live outside it (see `core::layout::envs_dir` and `core::layout::judges_dir`).
fn remove_iteration(iter_dir: &Path) {
    let _ = fs::remove_dir_all(layout::envs_dir(iter_dir));
    let _ = fs::remove_dir_all(layout::judges_dir(iter_dir));
    let _ = fs::remove_dir_all(iter_dir);
}

/// Directory entry names, sorted, so summary vectors are deterministic
/// (`fs::read_dir` order is unspecified). Missing/unreadable dirs yield `[]`.
fn sorted_entry_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = match fs::read_dir(dir) {
        Ok(rd) => rd
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(_) => Vec::new(),
    };
    names.sort();
    names
}

/// Remove `dir` only if it exists and is empty.
fn prune_if_empty(dir: &Path) {
    if let Ok(mut entries) = fs::read_dir(dir)
        && entries.next().is_none()
    {
        let _ = fs::remove_dir(dir);
    }
}

/// An iteration carries "captured results" worth preserving if it reached the
/// point of producing an aggregate (`benchmark.json`) or any per-run record or
/// grading. A cell holds those records directly, or in `run-<k>/` slots when the
/// task ran more than once. Anything short of that is reproducible scaffolding.
fn iteration_has_results(iter_dir: &Path) -> bool {
    if iter_dir.join("benchmark.json").exists() {
        return true;
    }
    let Ok(entries) = fs::read_dir(iter_dir) else {
        return false;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("eval-") {
            continue;
        }
        let eval_dir = entry.path();
        if !eval_dir.is_dir() {
            continue;
        }
        let Ok(conds) = fs::read_dir(&eval_dir) else {
            continue;
        };
        for cond in conds.filter_map(Result::ok) {
            let cond_dir = cond.path();
            if !cond_dir.is_dir() {
                continue;
            }
            for slot in run_slots(&cond_dir) {
                if slot.dir.join("run.json").exists() || slot.dir.join("grading.json").exists() {
                    return true;
                }
            }
        }
    }
    false
}

/// Read the `source` field from a snapshot's `.snapshot-meta.json`, or `None`
/// when the file is absent or unparseable (legacy snapshots).
fn snapshot_source(snap_dir: &Path) -> Option<String> {
    let text = fs::read_to_string(snap_dir.join(SNAPSHOT_META)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("source")
        .and_then(|s| s.as_str())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests;
