//! Resolve and apply eval-authored files on top of a staged codebase.

use std::fs;
use std::path::Path;

use crate::core::fs::copy_entry_materialized;
use crate::core::{AssertionCommandCheck, AssertionMutationCheck, Eval, MutationChange};

use super::RunError;

/// True for a path that is absolute under either supported portable-data shape.
fn is_absolute_on_any_platform(raw: &str) -> bool {
    let path = Path::new(raw);
    path.has_root()
        || raw.starts_with('\\')
        || matches!(
            path.components().next(),
            Some(std::path::Component::Prefix(_))
        )
}

/// Reject a task-relative path that can escape the private environment or
/// replace runner-owned root Git metadata.
fn validate_task_relative_path(raw: &str) -> Result<(), RunError> {
    let path = Path::new(raw);
    let escapes = is_absolute_on_any_platform(raw)
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir));
    if escapes {
        return Err(RunError::msg(format!(
            "task-relative path must be relative and stay within the environment: {raw}"
        )));
    }
    let first_normal = path.components().find_map(|component| match component {
        std::path::Component::Normal(value) => Some(value.to_string_lossy()),
        _ => None,
    });
    if first_normal.is_some_and(|component| component.eq_ignore_ascii_case(".git")) {
        return Err(RunError::msg(format!(
            "task-relative path uses reserved runner-owned Git metadata at task root: {raw}"
        )));
    }
    Ok(())
}

/// Reject an overlay source root that escapes the suite directory.
fn validate_files_root_rel(root: &str) -> Result<(), RunError> {
    let path = Path::new(root);
    let escapes = is_absolute_on_any_platform(root)
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir));
    if escapes {
        return Err(RunError::msg(format!(
            "files_root must be relative and stay within the skill's evals directory: {root}"
        )));
    }
    Ok(())
}

/// Resolve an eval's overlay files without copying them.
pub fn overlay_file_pairs(
    eval: &Eval,
    evals_dir: &Path,
) -> Result<Vec<(String, String)>, RunError> {
    pairs_for(
        eval.files.as_deref().unwrap_or_default(),
        eval.files_root.as_deref(),
        evals_dir,
        "overlay file",
    )
}

/// Resolve the files an eval's `starting_state` leaves uncommitted, without copying them. The
/// sources resolve exactly as an overlay's do, beneath the suite directory or `files_root`.
pub fn starting_state_file_pairs(
    eval: &Eval,
    evals_dir: &Path,
) -> Result<Vec<(String, String)>, RunError> {
    let Some(files) = eval
        .starting_state
        .as_ref()
        .and_then(|state| state.uncommitted_files.as_deref())
    else {
        return Ok(Vec::new());
    };
    pairs_for(
        files,
        eval.files_root.as_deref(),
        evals_dir,
        "starting_state file",
    )
}

/// `(destination, absolute source)` for each of `files`, which resolve beneath
/// the suite directory `evals_dir` or `files_root`. `noun` names a missing source in the error. The root is
/// validated even when `files` is empty.
fn pairs_for(
    files: &[String],
    files_root: Option<&str>,
    evals_dir: &Path,
    noun: &str,
) -> Result<Vec<(String, String)>, RunError> {
    let mut source_root = evals_dir.to_path_buf();
    if let Some(root) = files_root {
        validate_files_root_rel(root)?;
        source_root = source_root.join(root);
    }
    let mut pairs = Vec::with_capacity(files.len());
    for file in files {
        validate_task_relative_path(file)?;
        let source = source_root.join(file);
        if !source.exists() {
            return Err(RunError::msg(format!(
                "{noun} not found: {}",
                source.display()
            )));
        }
        pairs.push((file.clone(), source.to_string_lossy().into_owned()));
    }
    Ok(pairs)
}

/// Read the plan an eval was handed, when it declares one. The path resolves
/// exactly where an overlay source does — beneath the suite directory, under
/// `files_root` when one is set — and the text goes into the dispatch prompt
/// rather than into the task environment, so it is context the agent is given
/// rather than a file it has to be told to find.
pub fn plan_source_text(eval: &Eval, evals_dir: &Path) -> Result<Option<String>, RunError> {
    let Some(relative) = eval.plan_source.as_deref() else {
        return Ok(None);
    };
    validate_task_relative_path(relative)?;
    let mut source_root = evals_dir.to_path_buf();
    if let Some(root) = eval.files_root.as_deref() {
        validate_files_root_rel(root)?;
        source_root = source_root.join(root);
    }
    let source = source_root.join(relative);
    fs::read_to_string(&source).map(Some).map_err(|error| {
        RunError::msg(format!(
            "plan source not found: {} ({error})",
            source.display()
        ))
    })
}

/// Resolve a command check's held-out setup paths without copying them.
pub fn setup_file_pairs(
    check: &AssertionCommandCheck,
    evals_dir: &Path,
) -> Result<Vec<(String, String)>, RunError> {
    let Some(files) = check.setup_files.as_ref().filter(|files| !files.is_empty()) else {
        return Ok(Vec::new());
    };
    let mut pairs = Vec::with_capacity(files.len());
    for file in files {
        validate_task_relative_path(file)?;
        let source = evals_dir.join(file);
        if !source.exists() {
            return Err(RunError::msg(format!(
                "command-check setup file not found: {}",
                source.display()
            )));
        }
        pairs.push((file.clone(), source.to_string_lossy().into_owned()));
    }
    Ok(pairs)
}

/// Check a mutation check's `replace` sources and `patch` files without copying them: each must
/// be a valid task-relative path and name an existing file under the suite directory.
pub fn check_mutation_sources(
    check: &AssertionMutationCheck,
    evals_dir: &Path,
) -> Result<(), RunError> {
    for change in std::iter::once(&check.mutant).chain(check.reference.as_ref()) {
        match change {
            MutationChange::Replace { replace } => {
                for (destination, source) in replace {
                    validate_task_relative_path(destination)?;
                    check_mutation_source(source, evals_dir)?;
                }
            }
            MutationChange::Patch { patch } => check_mutation_source(patch, evals_dir)?,
        }
    }
    Ok(())
}

/// One source of a change: a valid path to an existing file under the suite directory.
fn check_mutation_source(source: &str, evals_dir: &Path) -> Result<(), RunError> {
    validate_task_relative_path(source)?;
    let path = evals_dir.join(source);
    if !path.is_file() {
        return Err(RunError::msg(format!(
            "mutation_check source not found: {}",
            path.display()
        )));
    }
    Ok(())
}

/// Copy an eval's overlay files into its private task environment.
pub fn copy_overlay_files(
    eval: &Eval,
    evals_dir: &Path,
    env_root: &Path,
) -> Result<Vec<String>, RunError> {
    let pairs = overlay_file_pairs(eval, evals_dir)?;
    let mut copied = Vec::with_capacity(pairs.len());
    for (dest, source) in &pairs {
        let destination = env_root.join(dest);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        copy_entry_materialized(Path::new(source), &destination)?;
        copied.push(dest.clone());
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{PlanMode, StartingState};

    fn eval_with_files(files: &[&str]) -> Eval {
        Eval {
            id: "e1".to_string(),
            prompt: "p".to_string(),
            expected_output: "o".to_string(),
            files: Some(files.iter().map(|file| (*file).to_string()).collect()),
            files_root: None,
            assertions: None,
            skill_should_trigger: None,
            runs: None,
            turns: None,
            codebase: None,
            responder: None,
            guard: None,
            plan_mode: PlanMode::Off,
            plan_source: None,
            files_commit: None,
            baseline_check: None,
            setup: None,
            starting_state: None,
            interaction: None,
        }
    }

    fn eval_with_uncommitted(files: &[&str]) -> Eval {
        let mut eval = eval_with_files(&[]);
        eval.starting_state = Some(StartingState {
            branch: None,
            uncommitted_files: Some(files.iter().map(|file| (*file).to_string()).collect()),
        });
        eval
    }

    #[test]
    fn starting_state_file_pairs_resolve_like_files_beneath_files_root() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        let source = skill_dir.join("evals/pack/notes/wip.md");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, "wip\n").unwrap();
        let mut eval = eval_with_uncommitted(&["notes/wip.md"]);
        eval.files_root = Some("pack".to_string());

        let pairs = starting_state_file_pairs(&eval, &skill_dir.join("evals")).unwrap();

        assert_eq!(
            pairs,
            [(
                "notes/wip.md".to_string(),
                source.to_string_lossy().into_owned()
            )]
        );
    }

    #[test]
    fn a_missing_starting_state_source_is_named() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        fs::create_dir_all(skill_dir.join("evals")).unwrap();

        let error = starting_state_file_pairs(
            &eval_with_uncommitted(&["gone.md"]),
            &skill_dir.join("evals"),
        )
        .unwrap_err()
        .to_string();

        assert_eq!(
            error,
            format!(
                "starting_state file not found: {}",
                skill_dir.join("evals/gone.md").display()
            )
        );
    }

    #[test]
    fn overlay_file_pairs_keeps_its_missing_file_message() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        fs::create_dir_all(skill_dir.join("evals")).unwrap();

        let error = overlay_file_pairs(&eval_with_files(&["gone.md"]), &skill_dir.join("evals"))
            .unwrap_err()
            .to_string();

        assert_eq!(
            error,
            format!(
                "overlay file not found: {}",
                skill_dir.join("evals/gone.md").display()
            )
        );
    }

    #[test]
    fn an_eval_without_starting_state_has_no_pairs() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        fs::create_dir_all(skill_dir.join("evals")).unwrap();

        let none = eval_with_files(&[]);
        assert!(
            starting_state_file_pairs(&none, &skill_dir.join("evals"))
                .unwrap()
                .is_empty()
        );

        let mut branch_only = eval_with_files(&[]);
        branch_only.starting_state = Some(StartingState {
            branch: Some("wip".to_string()),
            uncommitted_files: None,
        });
        assert!(
            starting_state_file_pairs(&branch_only, &skill_dir.join("evals"))
                .unwrap()
                .is_empty()
        );
    }

    /// A `plan_source` resolves beneath the skill's evals directory, exactly
    /// where an overlay file would, and its text is read verbatim.
    #[test]
    fn plan_source_reads_the_named_file_under_evals() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        fs::create_dir_all(skill_dir.join("evals/plans")).unwrap();
        fs::write(
            skill_dir.join("evals/plans/add-cache.md"),
            "1. Add an LRU\n2. Test it\n",
        )
        .unwrap();

        let mut eval = eval_with_files(&[]);
        eval.plan_source = Some("plans/add-cache.md".to_string());

        assert_eq!(
            plan_source_text(&eval, &skill_dir.join("evals"))
                .unwrap()
                .as_deref(),
            Some("1. Add an LRU\n2. Test it\n")
        );
    }

    /// `files_root` moves the plan source with the overlay files, so an eval
    /// that keeps its fixtures in a subdirectory keeps its plan there too.
    #[test]
    fn plan_source_honors_files_root() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        fs::create_dir_all(skill_dir.join("evals/fixtures")).unwrap();
        fs::write(skill_dir.join("evals/fixtures/plan.md"), "the plan\n").unwrap();

        let mut eval = eval_with_files(&[]);
        eval.files_root = Some("fixtures".to_string());
        eval.plan_source = Some("plan.md".to_string());

        assert_eq!(
            plan_source_text(&eval, &skill_dir.join("evals"))
                .unwrap()
                .as_deref(),
            Some("the plan\n")
        );
    }

    /// An eval that declares no plan source reads nothing, and one that names
    /// a file that is not there says so by name rather than dispatching a task
    /// whose prompt is quietly missing its plan.
    #[test]
    fn plan_source_is_optional_and_missing_files_are_named() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        fs::create_dir_all(skill_dir.join("evals")).unwrap();

        assert!(
            plan_source_text(&eval_with_files(&[]), &skill_dir.join("evals"))
                .unwrap()
                .is_none()
        );

        let mut missing = eval_with_files(&[]);
        missing.plan_source = Some("nope.md".to_string());
        let error = plan_source_text(&missing, &skill_dir.join("evals"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("plan source"), "error was: {error}");
        assert!(error.contains("nope.md"), "error was: {error}");
    }

    /// The containment rules that hold for overlay sources hold here: a plan
    /// source may not climb out of the skill's evals directory.
    #[test]
    fn plan_source_may_not_escape_the_evals_directory() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        fs::create_dir_all(skill_dir.join("evals")).unwrap();

        let mut escaping = eval_with_files(&[]);
        escaping.plan_source = Some("../outside.md".to_string());
        let error = plan_source_text(&escaping, &skill_dir.join("evals"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("relative"), "error was: {error}");
    }

    #[test]
    fn overlay_pairs_resolve_without_copying() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        let evals = skill_dir.join("evals");
        fs::create_dir_all(evals.join("data")).unwrap();
        fs::write(evals.join("config.json"), "cfg").unwrap();
        fs::write(evals.join("data/x.json"), "xx").unwrap();

        let pairs = overlay_file_pairs(
            &eval_with_files(&["config.json", "data/x.json"]),
            &skill_dir.join("evals"),
        )
        .unwrap();

        assert_eq!(
            pairs,
            vec![
                (
                    "config.json".to_string(),
                    evals.join("config.json").to_string_lossy().into_owned()
                ),
                (
                    "data/x.json".to_string(),
                    evals.join("data/x.json").to_string_lossy().into_owned()
                ),
            ]
        );
        assert!(!tmp.path().join("env").exists());
    }

    #[test]
    fn overlay_pairs_validate_source_root_and_files() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        fs::create_dir_all(skill_dir.join("evals")).unwrap();

        let mut escaping_root = eval_with_files(&[]);
        escaping_root.files_root = Some("../outside".to_string());
        let error = overlay_file_pairs(&escaping_root, &skill_dir.join("evals"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("files_root"), "error was: {error}");

        let missing =
            overlay_file_pairs(&eval_with_files(&["missing.txt"]), &skill_dir.join("evals"))
                .unwrap_err()
                .to_string();
        assert!(missing.contains("overlay file not found"), "{missing}");
    }

    #[test]
    fn task_paths_reject_escapes_and_root_git_metadata() {
        for bad in [
            "../escape.txt",
            "/etc/passwd",
            "a/../../b.txt",
            r"\etc\passwd",
        ] {
            let error = validate_task_relative_path(bad).unwrap_err().to_string();
            assert!(error.contains("relative"), "{bad}: {error}");
        }
        for bad in [".git", ".git/config", "./.GIT/config"] {
            let error = validate_task_relative_path(bad).unwrap_err().to_string();
            assert!(error.contains("reserved"), "{bad}: {error}");
        }
        validate_task_relative_path("vendor/.git/config").unwrap();
    }

    fn mutation_check(
        mutant: &[(&str, &str)],
        reference: Option<&[(&str, &str)]>,
    ) -> AssertionMutationCheck {
        let change = |pairs: &[(&str, &str)]| MutationChange::Replace {
            replace: pairs
                .iter()
                .map(|(dest, source)| ((*dest).to_string(), (*source).to_string()))
                .collect(),
        };
        AssertionMutationCheck {
            id: "catches".to_string(),
            command: "true".to_string(),
            mutant: change(mutant),
            reference: reference.map(change),
            timeout_seconds: None,
            weight: None,
        }
    }

    /// The preflight reads the sources of both changes without touching the
    /// environment, so a mutant or reference file that is not there stops the
    /// run before anything is staged.
    #[test]
    fn mutation_sources_are_checked_for_the_mutant_and_the_reference() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        let evals = skill_dir.join("evals");
        fs::create_dir_all(evals.join("mutants")).unwrap();
        fs::write(evals.join("mutants/bad.txt"), "bad").unwrap();

        let present = mutation_check(&[("src/lib.txt", "mutants/bad.txt")], None);
        check_mutation_sources(&present, &skill_dir.join("evals")).unwrap();

        let missing_mutant = mutation_check(&[("src/lib.txt", "mutants/gone.txt")], None);
        let error = check_mutation_sources(&missing_mutant, &skill_dir.join("evals"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("mutation_check source not found"), "{error}");
        assert!(error.contains("gone.txt"), "{error}");

        let missing_reference = mutation_check(
            &[("src/lib.txt", "mutants/bad.txt")],
            Some(&[("src/lib.txt", "reference/good.txt")]),
        );
        let error = check_mutation_sources(&missing_reference, &skill_dir.join("evals"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("good.txt"), "{error}");
    }

    /// A source that is a directory is not a file the grader can copy, and a
    /// destination or source path that escapes is refused before any lookup.
    #[test]
    fn mutation_sources_must_be_files_on_valid_paths() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        fs::create_dir_all(skill_dir.join("evals/mutants")).unwrap();

        let directory = mutation_check(&[("src/lib.txt", "mutants")], None);
        let error = check_mutation_sources(&directory, &skill_dir.join("evals"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("mutation_check source not found"), "{error}");

        for (destination, source) in [("../x", "mutants/bad.txt"), ("src/lib.txt", "../x")] {
            let check = mutation_check(&[(destination, source)], None);
            let error = check_mutation_sources(&check, &skill_dir.join("evals"))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("relative"),
                "{destination} {source}: {error}"
            );
        }
    }

    /// A patch is looked up exactly where a replacement source is: a file beneath the skill's
    /// evals directory, on a path that stays inside it.
    #[test]
    fn a_patch_is_checked_like_a_replacement_source() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        fs::create_dir_all(skill_dir.join("evals/patches/a-directory")).unwrap();
        fs::write(skill_dir.join("evals/patches/bad.patch"), "diff").unwrap();
        let with_patch = |mutant: &str, reference: Option<&str>| {
            let change = |path: &str| MutationChange::Patch {
                patch: path.to_string(),
            };
            let mut check = mutation_check(&[], None);
            check.mutant = change(mutant);
            check.reference = reference.map(change);
            check
        };

        check_mutation_sources(
            &with_patch("patches/bad.patch", None),
            &skill_dir.join("evals"),
        )
        .unwrap();

        for (mutant, reference) in [
            ("patches/gone.patch", None),
            ("patches/bad.patch", Some("patches/gone.patch")),
            ("patches/a-directory", None),
        ] {
            let error =
                check_mutation_sources(&with_patch(mutant, reference), &skill_dir.join("evals"))
                    .unwrap_err()
                    .to_string();
            assert!(
                error.contains("mutation_check source not found"),
                "{mutant} {reference:?}: {error}"
            );
        }
        for escaping in ["../x.patch", "/abs.patch", ".git/x.patch"] {
            assert!(
                check_mutation_sources(&with_patch(escaping, None), &skill_dir.join("evals"))
                    .is_err(),
                "{escaping}"
            );
        }
    }

    #[test]
    fn copy_overlay_files_preserves_task_relative_paths() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill_dir = tmp.path().join("skill");
        let evals = skill_dir.join("evals");
        fs::create_dir_all(evals.join("data")).unwrap();
        fs::write(evals.join("config.json"), "cfg").unwrap();
        fs::write(evals.join("data/x.json"), "xx").unwrap();
        let env_root = tmp.path().join("env");

        let copied = copy_overlay_files(
            &eval_with_files(&["config.json", "data/x.json"]),
            &skill_dir.join("evals"),
            &env_root,
        )
        .unwrap();

        assert_eq!(
            fs::read_to_string(env_root.join("config.json")).unwrap(),
            "cfg"
        );
        assert_eq!(
            fs::read_to_string(env_root.join("data/x.json")).unwrap(),
            "xx"
        );
        assert_eq!(copied, vec!["config.json", "data/x.json"]);
    }
}
