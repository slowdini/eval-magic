//! The scratch directory one judge task runs from.
//!
//! A judge starts in a directory that holds copies of only its own task's files, so the process
//! cannot read the iteration's other cells, `conditions.json` (which maps every blind cell key to
//! its condition) or `dispatch.json` by relative path. The runner fills the directory before the
//! judge starts, copies the verdict the judge wrote back to the task's response path after it
//! ends, and removes the directory however the judge ended.
//!
//! The directory is a convenience for the judge, not a sandbox: it can still leave the directory
//! by absolute path, and it runs without the write guard.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::core::fs::copy_entry_materialized;
use crate::core::layout;
use crate::pipeline::grade::judge_files::{
    JUDGE_PROMPT_FILE, JUDGE_VERDICT_FILE, cell_judge_files,
};

/// A staged judge directory. Dropping it removes the directory.
#[derive(Debug)]
pub(super) struct JudgeDir {
    path: PathBuf,
}

impl JudgeDir {
    /// Create `layout::judge_dir(iteration_dir, response_path)` empty and fill it with a copy of
    /// the judge prompt at `dispatch_prompt_path` and the files of the cell that
    /// `run_record_path` sits in.
    ///
    /// Only that cell's own judge files are copied (`cell_judge_files`), never `run.json`,
    /// `grading.json`, the verdicts or the other judges' prompts. A directory left by an earlier
    /// attempt at the same task is removed first. A failure part-way removes what was staged.
    pub(super) fn stage(
        iteration_dir: &Path,
        response_path: &str,
        dispatch_prompt_path: &str,
        run_record_path: Option<&str>,
    ) -> Result<JudgeDir, String> {
        let run_record_path = run_record_path.ok_or_else(|| {
            "judge task has no run_record_path; run `eval-magic grade` again".to_string()
        })?;
        let cell = Path::new(run_record_path)
            .parent()
            .ok_or_else(|| format!("run_record_path {run_record_path} has no parent directory"))?;

        let path = layout::judge_dir(iteration_dir, Path::new(response_path));
        match fs::remove_dir_all(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "failed to clear the judge directory {}: {error}",
                    path.display()
                ));
            }
        }
        fs::create_dir_all(&path).map_err(|error| {
            format!(
                "failed to create the judge directory {}: {error}",
                path.display()
            )
        })?;
        // From here an early return drops the guard, which removes the half-filled directory.
        let judge_dir = JudgeDir { path };
        judge_dir.fill(dispatch_prompt_path, cell)?;
        Ok(judge_dir)
    }

    fn fill(&self, dispatch_prompt_path: &str, cell: &Path) -> Result<(), String> {
        fs::copy(dispatch_prompt_path, self.prompt_path()).map_err(|error| {
            format!("cannot copy the judge prompt {dispatch_prompt_path}: {error}")
        })?;
        let files = cell_judge_files(cell).map_err(|error| error.to_string())?;
        for file in files {
            let source = cell.join(&file.name);
            if !source.exists() {
                if file.required {
                    return Err(format!(
                        "{} is missing from {}; run `eval-magic grade` again (`eval-magic calibrate` for a calibration cell)",
                        file.name,
                        cell.display()
                    ));
                }
                continue;
            }
            copy_entry_materialized(&source, &self.path.join(&file.name)).map_err(|error| {
                format!(
                    "failed to copy {} into the judge directory: {error}",
                    source.display()
                )
            })?;
        }
        Ok(())
    }

    /// The directory itself: the judge's working directory.
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// The copy of the judge prompt inside the directory.
    pub(super) fn prompt_path(&self) -> PathBuf {
        self.path.join(JUDGE_PROMPT_FILE)
    }

    /// Copy the verdict the judge wrote to `response_path`, creating its parent directory.
    ///
    /// A verdict counts only when it is a non-empty regular file; no verdict, an empty one or a
    /// directory of that name leaves the response untouched. A symbolic link is refused: the
    /// judge is an agent whose output is untrusted, and following the link would copy whatever it
    /// points at into the results.
    pub(super) fn collect_verdict(&self, response_path: &Path) -> Result<(), String> {
        let verdict = self.path.join(JUDGE_VERDICT_FILE);
        let metadata = match fs::symlink_metadata(&verdict) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(format!("failed to inspect {}: {error}", verdict.display())),
        };
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "{JUDGE_VERDICT_FILE} in the judge directory is a symbolic link; refusing to follow it"
            ));
        }
        if !metadata.is_file() || metadata.len() == 0 {
            return Ok(());
        }
        if let Some(parent) = response_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("failed to create {}: {error}", parent.display()))?;
        }
        fs::copy(&verdict, response_path).map_err(|error| {
            format!(
                "failed to copy the verdict to {}: {error}",
                response_path.display()
            )
        })?;
        Ok(())
    }
}

impl Drop for JudgeDir {
    /// Best effort: a directory that cannot be removed is scratch that `teardown` removes later.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::core::fs::{create_symlink, skip_without_symlinks};
    use crate::pipeline::diff_scope::{DiffKind, DiffRecord, DiffScopeRecord};

    /// A workspace laid out as `<ws>/mr-review/iteration-1/` with one cell holding every file a
    /// real cell does, the ones a judge may see and the ones it may not.
    struct Staged {
        temp: tempfile::TempDir,
        iteration: PathBuf,
        cell: PathBuf,
        prompt: PathBuf,
        response: PathBuf,
    }

    impl Staged {
        fn new() -> Self {
            let temp = tempfile::TempDir::new().unwrap();
            let iteration = temp.path().join("ws/mr-review/iteration-1");
            let cell = iteration.join("eval-reviewed/k1a2b3c4d");
            write(&cell.join("judge-evidence.md"), "the bundle");
            write(&cell.join("judge-run.json"), "{\"eval_id\":\"reviewed\"}");
            write(&cell.join("diff.patch"), "+changed\n");
            let scope = DiffScopeRecord::from_diffs(vec![DiffRecord::fixture(
                DiffKind::Environment,
                ".",
                Vec::new(),
            )]);
            write(
                &cell.join("diff-scope.json"),
                &serde_json::to_string(&scope).unwrap(),
            );
            // What a judge must not receive.
            write(&cell.join("run.json"), "{\"condition\":\"with_skill\"}");
            write(&cell.join("grading.json"), "{}");
            write(&cell.join("judge-responses/other.json"), "{}");
            write(
                &cell.join("judge-prompts/other.txt"),
                "another judge's prompt",
            );
            let prompt = cell.join("judge-prompts/clear.txt");
            write(&prompt, "the prompt");
            let response = cell.join("judge-responses/clear.json");
            Self {
                temp,
                iteration,
                cell,
                prompt,
                response,
            }
        }

        fn stage(&self) -> Result<JudgeDir, String> {
            JudgeDir::stage(
                &self.iteration,
                &self.response.to_string_lossy(),
                &self.prompt.to_string_lossy(),
                Some(&self.cell.join("run.json").to_string_lossy()),
            )
        }

        fn judge_dir(&self) -> PathBuf {
            layout::judge_dir(&self.iteration, &self.response)
        }
    }

    fn write(path: &Path, body: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    /// Every file and directory below `dir`, relative, `/` separated.
    fn names_below(dir: &Path) -> BTreeSet<String> {
        fn walk(root: &Path, dir: &Path, names: &mut BTreeSet<String>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let relative = path.strip_prefix(root).unwrap();
                names.insert(relative.to_string_lossy().replace('\\', "/"));
                if path.is_dir() {
                    walk(root, &path, names);
                }
            }
        }
        let mut names = BTreeSet::new();
        walk(dir, dir, &mut names);
        names
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn stage_copies_the_prompt_and_exactly_the_cells_judge_files() {
        let staged = Staged::new();

        let judge_dir = staged.stage().unwrap();

        assert_eq!(judge_dir.path(), staged.judge_dir());
        assert_eq!(
            judge_dir.prompt_path(),
            staged.judge_dir().join("prompt.txt")
        );
        assert_eq!(
            names_below(judge_dir.path()),
            set(&[
                "diff-scope.json",
                "diff.patch",
                "judge-evidence.md",
                "judge-run.json",
                "prompt.txt",
            ]),
            "run.json, grading.json, judge-responses and sibling prompts stay behind"
        );
        assert_eq!(
            fs::read_to_string(judge_dir.prompt_path()).unwrap(),
            "the prompt"
        );
        assert_eq!(
            fs::read_to_string(judge_dir.path().join("judge-evidence.md")).unwrap(),
            "the bundle"
        );
    }

    #[test]
    fn stage_copies_the_plan_file_but_leaves_cell_outputs_behind() {
        let staged = Staged::new();
        let without = staged.stage().unwrap();
        assert!(!names_below(without.path()).contains("plan.md"));
        drop(without);
        write(&staged.cell.join("plan.md"), "1. Add an LRU\n");
        write(&staged.cell.join("outputs/extra.log"), "raw transcript");

        let with = staged.stage().unwrap();

        let names = names_below(with.path());
        assert!(names.contains("plan.md"));
        assert!(!names.contains("outputs"), "{names:?}");
        assert_eq!(
            fs::read_to_string(with.path().join("plan.md")).unwrap(),
            "1. Add an LRU\n"
        );
    }

    #[test]
    fn stage_leaves_no_trace_of_another_cell() {
        let staged = Staged::new();
        let other = staged.iteration.join("eval-reviewed/k9z8y7x6w");
        write(&other.join("judge-evidence.md"), "SIBLING-BUNDLE");
        write(&other.join("judge-run.json"), "SIBLING-RUN");
        write(
            &staged.iteration.join("conditions.json"),
            "SIBLING-CONDITIONS",
        );
        write(&staged.iteration.join("dispatch.json"), "SIBLING-DISPATCH");

        let judge_dir = staged.stage().unwrap();

        for name in names_below(judge_dir.path()) {
            let body = fs::read_to_string(judge_dir.path().join(&name)).unwrap();
            assert!(
                !body.contains("SIBLING"),
                "{name} holds another cell's text"
            );
        }
        let names = names_below(judge_dir.path());
        assert!(!names.contains("conditions.json"));
        assert!(!names.contains("dispatch.json"));
    }

    #[test]
    fn stage_fails_without_a_run_record_path() {
        let staged = Staged::new();

        let error = JudgeDir::stage(
            &staged.iteration,
            &staged.response.to_string_lossy(),
            &staged.prompt.to_string_lossy(),
            None,
        )
        .unwrap_err();

        assert_eq!(
            error,
            "judge task has no run_record_path; run `eval-magic grade` again"
        );
        assert!(!staged.judge_dir().exists());
    }

    #[test]
    fn stage_fails_naming_the_missing_required_file() {
        let staged = Staged::new();
        fs::remove_file(staged.cell.join("judge-run.json")).unwrap();

        let error = staged.stage().unwrap_err();

        assert!(
            error.starts_with("judge-run.json is missing from "),
            "{error}"
        );
        assert!(error.contains("run `eval-magic grade` again"), "{error}");
    }

    #[test]
    fn stage_skips_a_missing_optional_file() {
        let staged = Staged::new();
        fs::remove_file(staged.cell.join("diff.patch")).unwrap();
        fs::remove_file(staged.cell.join("diff-scope.json")).unwrap();

        let judge_dir = staged.stage().unwrap();

        assert_eq!(
            names_below(judge_dir.path()),
            set(&["judge-evidence.md", "judge-run.json", "prompt.txt"])
        );
    }

    #[test]
    fn stage_removes_a_stale_directory_first() {
        let staged = Staged::new();
        write(&staged.judge_dir().join("stale.txt"), "left by a crash");
        write(&staged.judge_dir().join("verdict.json"), "{\"stale\":true}");
        write(
            &staged.judge_dir().join("nested/deep.txt"),
            "left by a crash",
        );

        let judge_dir = staged.stage().unwrap();

        let names = names_below(judge_dir.path());
        assert!(!names.contains("stale.txt"), "{names:?}");
        assert!(!names.contains("verdict.json"), "{names:?}");
        assert!(!names.contains("nested"), "{names:?}");
        assert!(names.contains("prompt.txt"));
    }

    #[test]
    fn a_failed_stage_leaves_no_directory() {
        let staged = Staged::new();
        fs::remove_file(staged.cell.join("judge-evidence.md")).unwrap();

        staged.stage().unwrap_err();

        assert!(!staged.judge_dir().exists(), "a missing required file");

        fs::remove_file(&staged.prompt).unwrap();
        let error = staged.stage().unwrap_err();

        assert!(
            error.starts_with("cannot copy the judge prompt "),
            "{error}"
        );
        assert!(!staged.judge_dir().exists(), "a missing prompt");
    }

    #[test]
    fn stage_materializes_a_symlinked_patch() {
        let staged = Staged::new();
        if skip_without_symlinks(staged.temp.path(), "stage_materializes_a_symlinked_patch") {
            return;
        }
        let real = staged.temp.path().join("real.patch");
        fs::write(&real, "+from the real file\n").unwrap();
        fs::remove_file(staged.cell.join("diff.patch")).unwrap();
        create_symlink(&real, &staged.cell.join("diff.patch")).unwrap();

        let judge_dir = staged.stage().unwrap();

        let copy = judge_dir.path().join("diff.patch");
        assert!(
            fs::symlink_metadata(&copy).unwrap().file_type().is_file(),
            "the copy is a regular file, not a link out of the directory"
        );
        assert_eq!(fs::read_to_string(&copy).unwrap(), "+from the real file\n");
    }

    #[test]
    fn collect_verdict_copies_a_nonempty_regular_file_and_creates_the_parent() {
        let staged = Staged::new();
        let judge_dir = staged.stage().unwrap();
        write(&judge_dir.path().join("verdict.json"), "{\"passed\":true}");
        let response = staged.temp.path().join("fresh/parent/clear.json");

        judge_dir.collect_verdict(&response).unwrap();

        assert_eq!(fs::read_to_string(&response).unwrap(), "{\"passed\":true}");

        write(&response, "an older verdict");
        judge_dir.collect_verdict(&response).unwrap();
        assert_eq!(
            fs::read_to_string(&response).unwrap(),
            "{\"passed\":true}",
            "a verdict replaces the response that was there"
        );
    }

    #[test]
    fn collect_verdict_ignores_a_missing_or_empty_verdict() {
        let staged = Staged::new();
        let judge_dir = staged.stage().unwrap();
        let response = staged.response.clone();
        write(&response, "the verdict already on disk");

        judge_dir.collect_verdict(&response).unwrap();
        assert_eq!(
            fs::read_to_string(&response).unwrap(),
            "the verdict already on disk",
            "no verdict.json"
        );

        write(&judge_dir.path().join("verdict.json"), "");
        judge_dir.collect_verdict(&response).unwrap();
        assert_eq!(
            fs::read_to_string(&response).unwrap(),
            "the verdict already on disk",
            "an empty verdict.json"
        );

        fs::remove_file(judge_dir.path().join("verdict.json")).unwrap();
        fs::create_dir(judge_dir.path().join("verdict.json")).unwrap();
        judge_dir.collect_verdict(&response).unwrap();
        assert_eq!(
            fs::read_to_string(&response).unwrap(),
            "the verdict already on disk",
            "a directory named verdict.json"
        );
    }

    #[test]
    fn collect_verdict_refuses_a_symlink() {
        let staged = Staged::new();
        if skip_without_symlinks(staged.temp.path(), "collect_verdict_refuses_a_symlink") {
            return;
        }
        let secret = staged.temp.path().join("secret.txt");
        fs::write(&secret, "not a verdict").unwrap();
        let judge_dir = staged.stage().unwrap();
        create_symlink(&secret, &judge_dir.path().join("verdict.json")).unwrap();

        let error = judge_dir.collect_verdict(&staged.response).unwrap_err();

        assert_eq!(
            error,
            "verdict.json in the judge directory is a symbolic link; refusing to follow it"
        );
        assert!(!staged.response.exists(), "nothing was copied");
    }

    #[test]
    fn dropping_the_guard_removes_the_directory() {
        let staged = Staged::new();
        let judge_dir = staged.stage().unwrap();
        write(&judge_dir.path().join("verdict.json"), "{}");
        assert!(staged.judge_dir().is_dir());

        drop(judge_dir);

        assert!(!staged.judge_dir().exists());
        assert!(
            staged.judge_dir().parent().unwrap().is_dir(),
            "the shared scope directory stays for the judges still running"
        );
    }
}
