//! The files a judge task owns, in one list.
//!
//! The evidence manifest and the judge's working directory both use [`judge_files`].
//! They include the bundle, the judge-facing run record, diff metrics, each captured patch
//! and the plan when the cell has one.

use std::fs;
use std::path::{Component, Path};

use crate::pipeline::diff_scope::DiffScopeRecord;
use crate::pipeline::error::PipelineError;
use crate::validation::{SchemaName, validate_against_schema};

pub use super::evidence::JUDGE_RUN_RECORD_FILE;
pub use crate::pipeline::diff_scope::{PATCH_FILE, RESULT_FILE as DIFF_SCOPE_FILE};

/// The bounded evidence bundle's file name, in the cell directory.
pub const JUDGE_EVIDENCE_FILE: &str = "judge-evidence.md";
/// The copy of the judge prompt `grade` wrote, in the judge's own directory.
pub const JUDGE_PROMPT_FILE: &str = "prompt.txt";
/// The verdict a judge writes, in the judge's own directory; the runner copies it to the task's
/// response path.
pub const JUDGE_VERDICT_FILE: &str = "verdict.json";
/// The approved plan of a plan-mode run: a copy `grade` writes into the cell directory, which the
/// runner then copies into the judge's own directory.
pub const JUDGE_PLAN_FILE: &str = "plan.md";

/// One file a judge task owns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgeFile {
    /// The file's name inside a cell directory, and inside the judge's directory.
    pub name: String,
    /// What the manifest calls it: the text before the colon of its manifest line.
    pub label: String,
    /// A task cannot be judged without it: the bundle and the run record.
    pub required: bool,
}

impl JudgeFile {
    fn new(name: &str, label: &str, required: bool) -> Self {
        Self {
            name: name.to_string(),
            label: label.to_string(),
            required,
        }
    }
}

/// The files a judge task owns, in manifest order.
///
/// The bundle, the run record and the diff metrics come first, then one entry per patch the
/// diff-scope record names (the legacy [`PATCH_FILE`] when there is no record), then the plan
/// when `plan_present`. The environment's patch label carries no suffix. Every other patch
/// names its worktree or ref.
pub fn judge_files(scope: Option<&DiffScopeRecord>, plan_present: bool) -> Vec<JudgeFile> {
    const PATCH_LABEL: &str = "Complete captured patch";
    let mut files = vec![
        JudgeFile::new(JUDGE_EVIDENCE_FILE, "This bounded bundle", true),
        JudgeFile::new(JUDGE_RUN_RECORD_FILE, "Run record", true),
        JudgeFile::new(DIFF_SCOPE_FILE, "Diff metrics and file list", false),
    ];
    match scope {
        Some(record) => files.extend(record.diffs.iter().map(|diff| {
            let label = match diff.source_label() {
                None => PATCH_LABEL.to_string(),
                Some(source) => format!("{PATCH_LABEL}, {source}"),
            };
            JudgeFile::new(&diff.patch.path, &label, false)
        })),
        None => files.push(JudgeFile::new(PATCH_FILE, PATCH_LABEL, false)),
    }
    if plan_present {
        files.push(JudgeFile::new(JUDGE_PLAN_FILE, "Complete plan", false));
    }
    files
}

/// The diff-scope record in `run_dir`, validated against its schema; `None` when the directory
/// has none.
pub fn load_diff_scope(run_dir: &Path) -> Result<Option<DiffScopeRecord>, PipelineError> {
    let diff_scope_path = run_dir.join(DIFF_SCOPE_FILE);
    if !diff_scope_path.exists() {
        return Ok(None);
    }
    let value: serde_json::Value = serde_json::from_str(&fs::read_to_string(&diff_scope_path)?)?;
    Ok(Some(validate_against_schema(
        SchemaName::DiffScope,
        &value,
        &diff_scope_path.to_string_lossy(),
    )?))
}

/// List the cell's judge files using its diff-scope record and plan file.
///
/// Fails when the record names a patch that is not a single path component, so a tampered
/// record cannot make a later copy of these files leave the cell.
pub fn cell_judge_files(cell_dir: &Path) -> Result<Vec<JudgeFile>, PipelineError> {
    let scope = load_diff_scope(cell_dir)?;
    let files = judge_files(scope.as_ref(), cell_dir.join(JUDGE_PLAN_FILE).is_file());
    for file in &files {
        let mut components = Path::new(&file.name).components();
        let is_one_name = matches!(
            (components.next(), components.next()),
            (Some(Component::Normal(_)), None)
        );
        if !is_one_name {
            return Err(PipelineError::Message(format!(
                "{DIFF_SCOPE_FILE} in {} names a patch outside the cell: {}",
                cell_dir.display(),
                file.name
            )));
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::pipeline::diff_scope::{DiffKind, DiffRecord};

    /// An environment diff and a worktree diff, each naming its own patch file.
    fn two_diff_scope() -> DiffScopeRecord {
        let environment = DiffRecord::fixture(DiffKind::Environment, ".", Vec::new());
        let mut worktree = DiffRecord::fixture(
            DiffKind::Worktree,
            ".claude/worktrees/add-cache",
            Vec::new(),
        );
        worktree.patch.path = "diff.worktree-add-cache.patch".to_string();
        DiffScopeRecord::from_diffs(vec![environment, worktree])
    }

    fn names(files: &[JudgeFile]) -> Vec<&str> {
        files.iter().map(|file| file.name.as_str()).collect()
    }

    fn write_scope(cell_dir: &Path, scope: &DiffScopeRecord) {
        fs::create_dir_all(cell_dir).unwrap();
        fs::write(
            cell_dir.join(DIFF_SCOPE_FILE),
            serde_json::to_string(scope).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn the_list_starts_with_bundle_run_record_and_diff_scope() {
        let files = judge_files(None, false);

        assert_eq!(
            names(&files[..3]),
            [JUDGE_EVIDENCE_FILE, JUDGE_RUN_RECORD_FILE, DIFF_SCOPE_FILE]
        );
        assert_eq!(files[0].label, "This bounded bundle");
        assert_eq!(files[1].label, "Run record");
        assert_eq!(files[2].label, "Diff metrics and file list");
    }

    #[test]
    fn only_the_bundle_and_the_run_record_are_required() {
        let files = judge_files(Some(&two_diff_scope()), true);

        let required: Vec<&str> = files
            .iter()
            .filter(|file| file.required)
            .map(|file| file.name.as_str())
            .collect();
        assert_eq!(required, [JUDGE_EVIDENCE_FILE, JUDGE_RUN_RECORD_FILE]);
    }

    #[test]
    fn one_entry_per_captured_patch_labelled_by_its_source() {
        let files = judge_files(Some(&two_diff_scope()), false);

        assert_eq!(files.len(), 5);
        assert_eq!(files[3].name, PATCH_FILE);
        assert_eq!(files[3].label, "Complete captured patch");
        assert_eq!(files[4].name, "diff.worktree-add-cache.patch");
        assert_eq!(
            files[4].label,
            "Complete captured patch, worktree .claude/worktrees/add-cache"
        );
    }

    #[test]
    fn a_cell_without_diff_scope_lists_the_legacy_patch_name() {
        let files = judge_files(None, false);

        assert_eq!(files.len(), 4);
        assert_eq!(files[3].name, PATCH_FILE);
        assert_eq!(files[3].label, "Complete captured patch");
        assert!(!files[3].required);
    }

    #[test]
    fn the_plan_entry_is_listed_only_when_present_and_is_optional() {
        assert!(!names(&judge_files(Some(&two_diff_scope()), false)).contains(&JUDGE_PLAN_FILE));

        let files = judge_files(Some(&two_diff_scope()), true);

        assert_eq!(
            names(&files[3..]),
            [PATCH_FILE, "diff.worktree-add-cache.patch", JUDGE_PLAN_FILE],
            "the plan follows the patches"
        );
        let plan = &files[5];
        assert_eq!(plan.label, "Complete plan");
        assert!(!plan.required);
    }

    #[test]
    fn cell_judge_files_lists_the_plan_only_when_the_cell_has_one() {
        let temp = tempfile::TempDir::new().unwrap();
        assert!(!names(&cell_judge_files(temp.path()).unwrap()).contains(&JUDGE_PLAN_FILE));

        fs::write(temp.path().join(JUDGE_PLAN_FILE), "1. Add an LRU\n").unwrap();

        assert!(names(&cell_judge_files(temp.path()).unwrap()).contains(&JUDGE_PLAN_FILE));
    }

    #[test]
    fn cell_judge_files_reads_patch_names_from_the_cells_diff_scope() {
        let temp = tempfile::TempDir::new().unwrap();
        write_scope(temp.path(), &two_diff_scope());

        let files = cell_judge_files(temp.path()).unwrap();

        assert_eq!(
            names(&files),
            [
                JUDGE_EVIDENCE_FILE,
                JUDGE_RUN_RECORD_FILE,
                DIFF_SCOPE_FILE,
                PATCH_FILE,
                "diff.worktree-add-cache.patch",
            ]
        );
    }

    #[test]
    fn cell_judge_files_refuses_a_patch_name_that_leaves_the_cell() {
        for name in ["../x.patch", "sub/x.patch", "/abs/x.patch", ".."] {
            let temp = tempfile::TempDir::new().unwrap();
            let mut scope = two_diff_scope();
            scope.diffs[1].patch.path = name.to_string();
            write_scope(temp.path(), &scope);

            let error = cell_judge_files(temp.path()).unwrap_err();

            let PipelineError::Message(message) = &error else {
                panic!("{name}: expected a message, got {error:?}");
            };
            assert_eq!(
                message,
                &format!(
                    "diff-scope.json in {} names a patch outside the cell: {name}",
                    temp.path().display()
                )
            );
        }
    }
}
