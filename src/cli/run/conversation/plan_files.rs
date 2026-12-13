//! The plan files a task's own tool calls created.
//!
//! In plan mode Claude Code writes the plan it presents under the operator's
//! own plans directory. `dispatch` copies the plan into `outputs/plan.md`, so
//! the original is clutter: this tracks which files under the harness's plan
//! root the task created, and removes exactly those when the task ends.
//!
//! "Created" is deliberately narrow. The directory is shared with concurrent
//! tasks and the operator's own sessions, so a directory diff would delete
//! their plans. A file counts only when it was absent before the task's first
//! round and one of the task's own, accepted, write-tool calls targeted it.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::adapters::TranscriptSummary;
use crate::adapters::descriptor::PlanFileSection;
use crate::sandbox::resolve_path;

use super::plan_phase::{plan_target, rejected};

/// Plan files a task's own tool calls created under the harness's plan root.
pub(super) struct CreatedPlanFiles {
    /// The expanded, resolved plan root.
    root: PathBuf,
    eval_root: PathBuf,
    /// Regular files under the root before the task's first round.
    existing: BTreeSet<PathBuf>,
    /// Every path under the root a non-rejected write-tool call targeted.
    written: BTreeSet<PathBuf>,
}

impl CreatedPlanFiles {
    /// List every regular file under the root, recursively, without following
    /// symlinks. A missing root lists nothing.
    pub(super) fn before_first_round(
        plan_file: &PlanFileSection,
        home: &Path,
        eval_root: &Path,
    ) -> Self {
        let root = resolve_path(&plan_file.expanded_root(home).to_string_lossy(), eval_root);
        let mut existing = BTreeSet::new();
        list_files(&root, &mut existing);
        Self {
            root,
            eval_root: eval_root.to_path_buf(),
            existing,
            written: BTreeSet::new(),
        }
    }

    /// Note every non-rejected write-tool call in `summary` whose path is under
    /// the root. A task may write several plan files, so every path counts, not
    /// only the last one.
    pub(super) fn record(&mut self, summary: &TranscriptSummary) {
        let root = self.root.to_string_lossy().into_owned();
        for invocation in &summary.tool_invocations {
            if rejected(invocation) {
                continue;
            }
            if let Some(path) = plan_target(invocation, &root, &self.eval_root) {
                self.written.insert(resolve_path(path, &self.eval_root));
            }
        }
    }

    /// Delete each written path not in `existing`; return one warning line per
    /// failure. Only a regular file is deleted: never a directory or a symlink.
    pub(super) fn remove(self) -> Vec<String> {
        let mut warnings = Vec::new();
        for path in self.written.difference(&self.existing) {
            let outcome = match fs::symlink_metadata(path) {
                Ok(metadata) if metadata.file_type().is_file() => fs::remove_file(path),
                Ok(_) => continue,
                Err(error) => Err(error),
            };
            match outcome {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => warnings.push(format!(
                    "could not remove the plan file {} it created: {error}",
                    path.display()
                )),
            }
        }
        warnings
    }
}

/// Add every regular file under `dir` to `files`. Symlinks are not followed and
/// an unreadable directory lists nothing.
fn list_files(dir: &Path, files: &mut BTreeSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            list_files(&entry.path(), files);
        } else if kind.is_file() {
            files.insert(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use serde_json::json;
    use tempfile::TempDir;

    use super::CreatedPlanFiles;
    use crate::adapters::TranscriptSummary;
    use crate::adapters::descriptor::PlanFileSection;
    use crate::core::ToolInvocation;

    fn plan_file() -> PlanFileSection {
        PlanFileSection {
            root: "~/.claude/plans".into(),
            content_field: "content".into(),
        }
    }

    fn write(path: &Path, tool: &str, rejected: bool) -> ToolInvocation {
        ToolInvocation {
            name: tool.into(),
            args: Some(json!({ "file_path": path, "content": "plan" })),
            ordinal: 0,
            result: rejected.then(|| json!("<tool_use_error>nope</tool_use_error>")),
        }
    }

    fn summary(tool_invocations: Vec<ToolInvocation>) -> TranscriptSummary {
        TranscriptSummary {
            tool_invocations,
            events: Vec::new(),
            session_id: Some("s".into()),
            total_tokens: None,
            usage: None,
            duration_ms: None,
            final_text: Some("done".into()),
        }
    }

    /// A home whose plans directory already holds the operator's `mine.md`.
    fn home_with_plans() -> (TempDir, PathBuf) {
        let home = TempDir::new().unwrap();
        let plans = home.path().join(".claude/plans");
        fs::create_dir_all(&plans).unwrap();
        fs::write(plans.join("mine.md"), "operator's").unwrap();
        (home, plans)
    }

    fn tracker(home: &Path) -> CreatedPlanFiles {
        CreatedPlanFiles::before_first_round(&plan_file(), home, Path::new("/eval"))
    }

    #[test]
    fn a_plan_file_the_task_wrote_is_removed() {
        let (home, plans) = home_with_plans();
        let mut files = tracker(home.path());
        let created = plans.join("new-plan.md");
        fs::write(&created, "plan").unwrap();
        files.record(&summary(vec![write(&created, "Write", false)]));
        assert!(files.remove().is_empty());
        assert!(!created.exists());
        assert!(plans.join("mine.md").exists());
    }

    #[test]
    fn a_plan_file_that_existed_before_the_task_is_kept_even_when_the_task_edited_it() {
        let (home, plans) = home_with_plans();
        let mut files = tracker(home.path());
        files.record(&summary(vec![write(&plans.join("mine.md"), "Edit", false)]));
        assert!(files.remove().is_empty());
        assert!(plans.join("mine.md").exists());
    }

    #[test]
    fn a_file_under_the_root_that_no_tool_call_wrote_is_kept() {
        let (home, plans) = home_with_plans();
        let mut files = tracker(home.path());
        let other = plans.join("another-task.md");
        fs::write(&other, "plan").unwrap();
        let mine = plans.join("mine-new.md");
        fs::write(&mine, "plan").unwrap();
        files.record(&summary(vec![write(&mine, "Write", false)]));
        assert!(files.remove().is_empty());
        assert!(other.exists());
        assert!(!mine.exists());
    }

    #[test]
    fn a_rejected_write_does_not_mark_a_file_as_created() {
        let (home, plans) = home_with_plans();
        let mut files = tracker(home.path());
        let appeared = plans.join("appeared.md");
        fs::write(&appeared, "plan").unwrap();
        files.record(&summary(vec![write(&appeared, "Write", true)]));
        assert!(files.remove().is_empty());
        assert!(appeared.exists());
    }

    #[test]
    fn a_symlink_or_directory_at_a_written_path_is_not_removed() {
        let (home, plans) = home_with_plans();
        let mut files = tracker(home.path());
        let directory = plans.join("a-dir.md");
        fs::create_dir(&directory).unwrap();
        let mut written = vec![write(&directory, "Write", false)];
        let link = plans.join("a-link.md");
        let linking = !crate::core::fs::skip_without_symlinks(
            home.path(),
            "a_symlink_or_directory_at_a_written_path_is_not_removed",
        );
        if linking {
            std::os::unix::fs::symlink(plans.join("mine.md"), &link).unwrap();
            written.push(write(&link, "Write", false));
        }
        files.record(&summary(written));
        assert!(files.remove().is_empty());
        assert!(directory.is_dir());
        if linking {
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            assert!(plans.join("mine.md").exists());
        }
    }

    #[test]
    fn a_file_that_cannot_be_removed_is_reported() {
        let (home, plans) = home_with_plans();
        let mut files = tracker(home.path());
        let created = plans.join("stuck.md");
        fs::write(&created, "plan").unwrap();
        files.record(&summary(vec![write(&created, "Write", false)]));
        fs::set_permissions(&plans, fs::Permissions::from_mode(0o555)).unwrap();
        let can_still_remove = fs::File::create(plans.join("probe")).is_ok();
        if can_still_remove {
            fs::set_permissions(&plans, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(crate::core::runtime::report_skip(
                "a_file_that_cannot_be_removed_is_reported",
                "the process can write into a read-only directory"
            ));
            return;
        }
        let warnings = files.remove();
        fs::set_permissions(&plans, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with(&format!(
                "could not remove the plan file {} it created: ",
                created.display()
            )),
            "{}",
            warnings[0]
        );
        assert!(created.exists());
    }
}
