//! Cleanup for plan files with verified task ownership under the harness root.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::adapters::TranscriptSummary;
use crate::adapters::descriptor::PlanFileSection;
use crate::adapters::descriptor_adapter::DescriptorAdapter;
use crate::core::capture_attempt::CaptureAttempt;
use crate::core::fs::checked_path;
use crate::sandbox::resolve_path;

use super::draft::{self, Drafts};
use super::plan_phase::replay;
use super::{RoundExecution, RoundOutcome};

pub(super) struct CreatedPlanFiles {
    root: PathBuf,
    anchor: PathBuf,
    eval_root: PathBuf,
    content_field: String,
    baseline: Baseline,
    /// Every path with a possible task effect, with ownership when established.
    paths: BTreeMap<PathBuf, Option<OwnedPlan>>,
    pub(super) drafts: Option<Drafts>,
}

#[derive(Default)]
struct Baseline {
    existing: BTreeSet<PathBuf>,
    uninspected: BTreeSet<PathBuf>,
}

impl Baseline {
    fn inspect(&mut self, anchor: &Path, dir: &Path) {
        if !matches!(checked_path(anchor, dir, true), Ok(true)) {
            self.uninspected.insert(dir.to_path_buf());
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            self.uninspected.insert(dir.to_path_buf());
            return;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                self.uninspected.insert(dir.to_path_buf());
                continue;
            };
            let path = entry.path();
            self.existing.insert(path.clone());
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => self.inspect(anchor, &path),
                Ok(kind) if kind.is_file() => {}
                _ => {
                    self.uninspected.insert(path);
                }
            }
        }
    }

    fn proves_absence(&self, path: &Path) -> bool {
        !self.existing.contains(path)
            && !path.ancestors().any(|part| self.uninspected.contains(part))
    }
}

struct OwnedPlan {
    // An open handle keeps the inode from being reused before cleanup.
    file: File,
    text: Option<String>,
}

impl CreatedPlanFiles {
    pub(super) fn before_first_round(
        plan_file: &PlanFileSection,
        home: &Path,
        eval_root: &Path,
    ) -> Self {
        let root = resolve_path(&plan_file.expanded_root(home).to_string_lossy(), eval_root);
        // The runner supplies the home and eval roots. Check components from
        // there, including the anchor itself, so a host alias such as /var on
        // macOS does not rule out an otherwise ordinary temporary home.
        let home = resolve_path(&home.to_string_lossy(), eval_root);
        let anchor = [home.as_path(), eval_root]
            .into_iter()
            .find(|anchor| root.starts_with(anchor))
            .unwrap_or(Path::new("/"))
            .to_path_buf();
        let mut baseline = Baseline::default();
        match checked_path(&anchor, &root, true) {
            Ok(true) => baseline.inspect(&anchor, &root),
            Ok(false) => {}
            Err(_) => {
                baseline.uninspected.insert(root.clone());
            }
        }
        Self {
            root,
            anchor,
            eval_root: eval_root.to_path_buf(),
            content_field: plan_file.content_field.clone(),
            baseline,
            paths: BTreeMap::new(),
            drafts: None,
        }
    }

    pub(super) fn record_round(
        &mut self,
        adapter: &DescriptorAdapter,
        attempt: &CaptureAttempt,
        outputs: &Path,
        completed: bool,
    ) {
        let path = outputs.join(&attempt.events_filename);
        let Some(round) = draft::read_round(adapter, attempt, &self.eval_root, &path, completed)
        else {
            self.invalidate_verified_bytes();
            return;
        };
        self.record(&round.summary, round.attributable && !round.damaged);
        if round.attributable
            && let Some(drafts) = &mut self.drafts
        {
            drafts.record(
                round.number,
                round.digest,
                &round.summary,
                &self.root,
                &self.eval_root,
                &self.content_field,
            );
        }
        if round.damaged || !round.attributable {
            self.invalidate_verified_bytes();
        }
    }

    // An unobserved part of a launched round can change any earlier candidate.
    fn invalidate_verified_bytes(&mut self) {
        if let Some(drafts) = &mut self.drafts {
            drafts.invalidate();
        }
        for owned in self.paths.values_mut().flatten() {
            owned.text = None;
        }
    }

    pub(super) fn persist_drafts(&mut self, cell: &Path, outputs: &Path) -> io::Result<()> {
        let Some(drafts) = self.drafts.take() else {
            return Ok(());
        };
        let mut attempt = CaptureAttempt::read(cell)?
            .filter(|attempt| attempt.attempt_id == drafts.attempt_id)
            .ok_or_else(|| io::Error::other("the plan draft belongs to a superseded attempt"))?;
        drafts.persist(&mut attempt, &self.eval_root, outputs)
    }

    pub(super) fn record(&mut self, summary: &TranscriptSummary, attributable: bool) {
        let revisions = replay(
            summary,
            &self.root,
            &self.eval_root,
            &self.content_field,
            |path| self.paths.get(path)?.as_ref()?.text.clone(),
        );
        for (path, revision) in revisions {
            let prior = self.paths.remove(&path);
            if !attributable || !revision.plain_path {
                self.paths.insert(path, None);
                continue;
            }
            let owned = match prior {
                Some(Some(mut owned)) => {
                    let current = open_plan(&self.anchor, &path).ok().flatten();
                    if let Some(mut current) = current
                        && same_file(&owned.file, &current).unwrap_or(false)
                    {
                        owned.text = revision
                            .text
                            .filter(|text| matches_bytes(&mut current, text).unwrap_or(false));
                        Some(owned)
                    } else {
                        None
                    }
                }
                None if revision.starts_with_full_write && self.baseline.proves_absence(&path) => {
                    open_plan(&self.anchor, &path)
                        .ok()
                        .flatten()
                        .and_then(|mut file| {
                            let text = revision.text?;
                            matches_bytes(&mut file, &text).ok()?.then_some(OwnedPlan {
                                file,
                                text: Some(text),
                            })
                        })
                }
                _ => None,
            };
            self.paths.insert(path, owned);
        }
    }

    /// Remove owned paths that still have the verified identity and bytes.
    pub(super) fn remove(self) -> Vec<String> {
        let mut warnings = Vec::new();
        for (path, owned) in self.paths {
            let outcome = match owned {
                Some(OwnedPlan {
                    file,
                    text: Some(text),
                }) => remove_verified(&self.anchor, &path, &file, &text),
                _ => {
                    let present = !self.baseline.existing.contains(&path)
                        && matches!(checked_path(&self.anchor, &path, false), Ok(true));
                    Ok(!present)
                }
            };
            match outcome {
                Ok(true) => {}
                Ok(false) => warnings.push(format!(
                    "left plan file {} because ownership or contents could not be verified",
                    path.display()
                )),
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

pub(super) fn capture_plan_round(
    files: &mut Option<CreatedPlanFiles>,
    adapter: &DescriptorAdapter,
    attempt: &mut CaptureAttempt,
    outputs: &Path,
    execution: Option<&RoundExecution>,
) -> anyhow::Result<()> {
    let completed = execution.is_some_and(|execution| execution.outcome == RoundOutcome::Completed);
    if completed {
        attempt.finish_round()?;
    }
    if let Some(files) = files {
        files.record_round(adapter, attempt, outputs, completed);
    }
    Ok(())
}

fn remove_verified(anchor: &Path, path: &Path, owned: &File, text: &str) -> io::Result<bool> {
    let Some(mut current) = open_plan(anchor, path)? else {
        return Ok(!matches!(checked_path(anchor, path, false), Ok(true)));
    };
    if !same_file(owned, &current)? || !matches_bytes(&mut current, text)? {
        return Ok(false);
    }
    if !matches!(checked_path(anchor, path, false), Ok(true)) {
        return Ok(true);
    }
    let entry = fs::symlink_metadata(path)?;
    if !entry.is_file() || entry.nlink() != 1 || !same_identity(&current.metadata()?, &entry) {
        return Ok(false);
    }
    fs::remove_file(path)?;
    Ok(true)
}

fn open_plan(anchor: &Path, path: &Path) -> io::Result<Option<File>> {
    match checked_path(anchor, path, false) {
        Ok(true) => {}
        Ok(false) => return Ok(None),
        // checked_path reports a link or wrong file type as an unsafe path.
        Err(error) if error.kind() == io::ErrorKind::Other => return Ok(None),
        Err(error) => return Err(error),
    }
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    let entry = fs::symlink_metadata(path)?;
    Ok((metadata.is_file()
        && entry.is_file()
        && entry.nlink() == 1
        && same_identity(&metadata, &entry))
    .then_some(file))
}

fn same_identity(first: &Metadata, second: &Metadata) -> bool {
    first.dev() == second.dev() && first.ino() == second.ino()
}

fn same_file(first: &File, second: &File) -> io::Result<bool> {
    Ok(same_identity(&first.metadata()?, &second.metadata()?))
}

fn matches_bytes(file: &mut File, expected: &str) -> io::Result<bool> {
    let length = expected.len() as u64;
    if file.metadata()?.len() != length {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    file.take(length + 1).read_to_end(&mut bytes)?;
    Ok(bytes == expected.as_bytes())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use serde_json::json;
    use tempfile::TempDir;

    use super::CreatedPlanFiles;
    use crate::adapters::descriptor::PlanFileSection;
    use crate::adapters::{ToolResultOutcome, TranscriptSummary};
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

    fn summary(mut tool_invocations: Vec<ToolInvocation>) -> TranscriptSummary {
        let tool_outcomes = tool_invocations
            .iter_mut()
            .enumerate()
            .map(|(index, call)| {
                call.ordinal = index as u32;
                (
                    call.ordinal,
                    if call.result.is_some() {
                        ToolResultOutcome::Failed
                    } else {
                        ToolResultOutcome::Succeeded
                    },
                )
            })
            .collect();
        TranscriptSummary {
            tool_outcomes,
            tool_result_boundaries: Default::default(),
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
        files.record(&summary(vec![write(&created, "Write", false)]), true);
        assert!(files.remove().is_empty());
        assert!(!created.exists());
        assert!(plans.join("mine.md").exists());
    }

    #[test]
    fn a_plan_file_that_existed_before_the_task_is_kept_even_when_the_task_edited_it() {
        let (home, plans) = home_with_plans();
        let mut files = tracker(home.path());
        files.record(
            &summary(vec![write(&plans.join("mine.md"), "Edit", false)]),
            true,
        );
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
        files.record(&summary(vec![write(&mine, "Write", false)]), true);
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
        files.record(&summary(vec![write(&appeared, "Write", true)]), true);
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
        files.record(&summary(written), true);
        assert!(files.remove().is_empty());
        assert!(directory.is_dir());
        if linking {
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            assert!(plans.join("mine.md").exists());
        }
    }

    #[test]
    fn retains_replaced_and_unverified_plan_paths() {
        let (home, plans) = home_with_plans();
        let uninspected = plans.join("uninspected");
        fs::create_dir(&uninspected).unwrap();
        fs::set_permissions(&uninspected, fs::Permissions::from_mode(0o000)).unwrap();
        let could_inspect = fs::read_dir(&uninspected).is_ok();
        let mut files = tracker(home.path());
        fs::set_permissions(&uninspected, fs::Permissions::from_mode(0o755)).unwrap();
        if could_inspect {
            assert!(crate::core::runtime::report_skip(
                "retains_replaced_and_unverified_plan_paths",
                "the process can inspect a directory without read permission"
            ));
            return;
        }

        let hidden = uninspected.join("hidden.md");
        let edited = plans.join("only-edited.md");
        let replaced = plans.join("replaced.md");
        let changed = plans.join("changed.md");
        let verified = plans.join("verified.md");
        let mut calls = Vec::new();
        for (path, tool) in [
            (&hidden, "Write"),
            (&edited, "Edit"),
            (&replaced, "Write"),
            (&changed, "Write"),
            (&verified, "Write"),
        ] {
            fs::write(path, "plan").unwrap();
            calls.push(write(path, tool, false));
        }
        files.record(&summary(calls), true);

        fs::rename(&replaced, plans.join("old.md")).unwrap();
        fs::write(&replaced, "plan").unwrap();
        fs::write(&changed, "other plan").unwrap();
        let warnings = files.remove();
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert!(
            warnings
                .iter()
                .all(|warning| warning.contains("could not be verified"))
        );
        assert!(replaced.exists());
        assert!(changed.exists());
        assert!(hidden.exists());
        assert!(edited.exists());
        assert!(!verified.exists());
    }

    #[test]
    fn a_symlinked_directory_cannot_establish_ownership() {
        let (home, plans) = home_with_plans();
        if crate::core::fs::skip_without_symlinks(
            home.path(),
            "a_symlinked_directory_cannot_establish_ownership",
        ) {
            return;
        }
        let other = home.path().join("other");
        fs::create_dir(&other).unwrap();
        let mut files = tracker(home.path());
        let link = plans.join("redirect");
        std::os::unix::fs::symlink(&other, &link).unwrap();
        fs::write(other.join("plan.md"), "plan").unwrap();
        files.record(
            &summary(vec![write(&link.join("plan.md"), "Write", false)]),
            true,
        );
        assert!(files.remove().is_empty());
        assert!(other.join("plan.md").exists());
    }

    #[test]
    fn a_file_that_cannot_be_removed_is_reported() {
        let (home, plans) = home_with_plans();
        let mut files = tracker(home.path());
        let created = plans.join("stuck.md");
        fs::write(&created, "plan").unwrap();
        files.record(&summary(vec![write(&created, "Write", false)]), true);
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
