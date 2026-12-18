//! Resolve recorded Git objects without consulting live refs or worktree paths.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::core::fs::{checked_path, fnv1a_hex};
use crate::core::{BASELINE_REF, IsolatedGit, ResultTree};
use crate::pipeline::diff_scope::{DiffKind, DiffScopeRecord, ResultCandidate, git_checked};
use crate::pipeline::error::PipelineError;
use crate::validation::{SchemaName, validate_against_schema};

/// Parse and hash the same bytes once per task, before any checks run.
pub(super) struct CapturedScope {
    pub digest: String,
    record: DiffScopeRecord,
}

impl CapturedScope {
    pub fn load(path: &Path) -> Result<Self, PipelineError> {
        let bytes = fs::read(path)?;
        let record = validate_against_schema(
            SchemaName::DiffScope,
            &serde_json::from_slice(&bytes)?,
            &path.to_string_lossy(),
        )?;
        Ok(Self {
            digest: fnv1a_hex(&bytes),
            record,
        })
    }
}

pub(super) struct Selection {
    pub candidates: Vec<ResultCandidate>,
    pub task_root: PathBuf,
    git: IsolatedGit,
    baseline: String,
    mode: ResultTree,
}

impl Selection {
    pub fn resolve(
        scope: Option<&CapturedScope>,
        root: &Path,
        mode: ResultTree,
    ) -> Result<Self, PipelineError> {
        let record = &scope
            .ok_or_else(|| {
                PipelineError::Message("missing diff-scope.json for result selection".into())
            })?
            .record;
        if !record.omitted.is_empty() || record.extra_results_truncated {
            return Err(PipelineError::Message(
                "diff-scope.json omitted possible results".into(),
            ));
        }
        let Some(env) = record
            .diffs
            .first()
            .filter(|d| d.kind == DiffKind::Environment)
        else {
            return Err(PipelineError::Message(
                "diff-scope.json lacks the environment baseline".into(),
            ));
        };
        let task_root = fs::canonicalize(root)?;
        if !checked_path(&task_root, &task_root.join(".git/objects"), true)? {
            return Err(PipelineError::Message(
                "task Git object store is missing".into(),
            ));
        }
        let git = IsolatedGit::new().map_err(PipelineError::Message)?;
        let candidates = select_candidates(record, &git, &task_root, mode)?;
        Ok(Self {
            candidates,
            task_root,
            git,
            baseline: env.base.clone(),
            mode,
        })
    }

    /// Separate refs, index, config and working directory. Git reads the
    /// captured objects through an alternate, including unreferenced trees.
    pub fn checkout(&self, candidate: &ResultCandidate) -> Result<TempDir, PipelineError> {
        let dir = TempDir::new()?;
        let run = |args: &[&str]| git_checked(&self.git, dir.path(), args, &[]);
        let format = if self.baseline.len() == 64 {
            "sha256"
        } else {
            "sha1"
        };
        run(&[
            "init",
            "--quiet",
            "--template",
            &self.git.template_dir().to_string_lossy(),
            "--object-format",
            format,
            ".",
        ])?;
        let objects = self.task_root.join(".git/objects");
        // The alternates file names one absolute object directory per line.
        let path = objects.as_os_str().as_encoded_bytes();
        if path.contains(&b'\n') {
            return Err(PipelineError::Message(
                "task object path contains a newline".into(),
            ));
        }
        fs::write(dir.path().join(".git/objects/info/alternates"), path)?;
        run(&["update-ref", BASELINE_REF, &self.baseline])?;
        run(&["update-ref", "--no-deref", "HEAD", &candidate.head])?;
        match self.mode {
            ResultTree::Committed => {
                run(&["read-tree", "--reset", "-u", &candidate.head])?;
            }
            ResultTree::Working => {
                run(&["read-tree", "--reset", "-u", &candidate.tree])?;
                // Leave files in place but show working edits relative to HEAD.
                run(&["read-tree", &candidate.head])?;
            }
        }
        Ok(dir)
    }
}

/// A prepared snapshot can be a child of the starting HEAD. A commit is
/// new only if the recorded baseline cannot reach it.
fn new_head(
    git: &IsolatedGit,
    root: &Path,
    candidate: &ResultCandidate,
    baseline: &str,
) -> Result<bool, PipelineError> {
    let output = git.run(
        root,
        &["merge-base", "--is-ancestor", &candidate.head, baseline],
        &[("GIT_NO_REPLACE_OBJECTS", "1")],
    );
    match output.status {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => Err(PipelineError::Message(format!(
            "cannot check commit {} from {} against baseline {baseline}: {}",
            candidate.head,
            candidate.name,
            String::from_utf8_lossy(&output.stderr).trim()
        ))),
    }
}

fn select_candidates(
    record: &DiffScopeRecord,
    git: &IsolatedGit,
    root: &Path,
    mode: ResultTree,
) -> Result<Vec<ResultCandidate>, PipelineError> {
    let env = &record.diffs[0];
    let mut candidates: Vec<_> = record
        .diffs
        .iter()
        .map(ResultCandidate::from)
        .chain(record.extra_results.iter().cloned())
        .filter(|c| c.kind != DiffKind::Ref || c.name.starts_with("refs/heads/"))
        .collect();
    candidates.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));

    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    let mut moved_branches = Vec::new();
    for candidate in candidates {
        match mode {
            ResultTree::Working => {
                if candidate.kind == DiffKind::Ref {
                    if selected.is_empty() && seen.insert(candidate.tree.clone()) {
                        moved_branches.push(candidate);
                    }
                } else if (candidate.changed || new_head(git, root, &candidate, &env.base)?)
                    && seen.insert(candidate.tree.clone())
                {
                    selected.push(candidate);
                }
            }
            ResultTree::Committed => {
                if seen.insert(candidate.head.clone())
                    && new_head(git, root, &candidate, &env.base)?
                {
                    selected.push(candidate);
                }
            }
        }
    }
    if mode == ResultTree::Working && selected.is_empty() {
        if moved_branches.is_empty() {
            selected.push(ResultCandidate::from(env));
        } else {
            selected = moved_branches;
        }
    }
    Ok(selected)
}
