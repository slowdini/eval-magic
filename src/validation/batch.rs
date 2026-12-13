//! Batch validation of every `<skill>/evals/evals.json` under a skills dir.
//!
//! Pure logic: it returns a [`ValidationReport`] instead of printing. The CLI
//! handler renders the report (the `✓`/`✗` lines, the summary, the exit code),
//! which keeps this batch logic unit-testable without capturing stdout.

use std::fs;
use std::io;
use std::path::Path;

use crate::validation::evals::validate_evals_config;

/// The result of validating one `<skill>/evals/evals.json`.
#[derive(Debug, Clone)]
pub struct FileOutcome {
    /// The skill directory name (used to label summary lines).
    pub skill: String,
    /// Display path relative to the skills dir: `<skill>/evals/evals.json`.
    pub rel_path: String,
    /// `None` if the file validated; otherwise the failure message.
    pub error: Option<String>,
}

/// The outcome of a batch run, one entry per skill that had an `evals.json`.
#[derive(Debug, Default)]
pub struct ValidationReport {
    pub outcomes: Vec<FileOutcome>,
}

impl ValidationReport {
    /// How many files validated cleanly.
    pub fn validated(&self) -> usize {
        self.outcomes.iter().filter(|o| o.error.is_none()).count()
    }

    /// How many files failed validation.
    pub fn failed(&self) -> usize {
        self.outcomes.iter().filter(|o| o.error.is_some()).count()
    }
}

/// Validate `<skill>/evals/evals.json` for every immediate child directory of
/// `skill_dir` that has one. Directories without an `evals.json` are skipped;
/// a parse or validation failure is recorded as a [`FileOutcome`] rather than
/// aborting the batch. Skills are processed in sorted order for deterministic
/// output.
pub fn validate_all(skill_dir: &Path) -> io::Result<ValidationReport> {
    // `entry.path().is_dir()` follows symlinks (matching the original's
    // `statSync().isDirectory()`), so a symlinked skill directory is still seen.
    let mut skills: Vec<String> = fs::read_dir(skill_dir)?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            entry
                .path()
                .is_dir()
                .then(|| entry.file_name().to_string_lossy().into_owned())
        })
        .collect();
    skills.sort();

    let mut report = ValidationReport::default();
    for skill in skills {
        let evals_path = skill_dir.join(&skill).join("evals").join("evals.json");
        if !evals_path.exists() {
            continue;
        }

        let rel_path = format!("{skill}/evals/evals.json");
        let error = match fs::read_to_string(&evals_path) {
            Err(e) => Some(format!("{rel_path}: {e}")),
            Ok(contents) => match serde_json::from_str(&contents) {
                Err(e) => Some(format!("{rel_path}: invalid JSON: {e}")),
                Ok(raw) => validate_evals_config(&raw, &rel_path)
                    .err()
                    .map(|e| e.to_string()),
            },
        };

        report.outcomes.push(FileOutcome {
            skill,
            rel_path,
            error,
        });
    }

    Ok(report)
}

/// Validate exactly one skill's `evals/evals.json`, reporting paths relative to
/// that skill directory.
pub fn validate_one(skill_subdir: &Path) -> io::Result<ValidationReport> {
    let skill = skill_subdir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "skill".to_string());
    let evals_path = skill_subdir.join("evals").join("evals.json");
    let rel_path = "evals/evals.json".to_string();
    let error = match fs::read_to_string(&evals_path) {
        Err(e) => Some(format!("{rel_path}: {e}")),
        Ok(contents) => match serde_json::from_str(&contents) {
            Err(e) => Some(format!("{rel_path}: invalid JSON: {e}")),
            Ok(raw) => validate_evals_config(&raw, &rel_path)
                .err()
                .map(|e| e.to_string()),
        },
    };

    Ok(ValidationReport {
        outcomes: vec![FileOutcome {
            skill,
            rel_path,
            error,
        }],
    })
}

/// Validate a suite given by `--evals-dir`: `<evals_dir>/evals.json`, labelled
/// `<suite>/evals.json` by the suite directory's name. With `skill_dir`, also check that every
/// member its `skill_name` lists is a skill there, as `run --skill-dir` will need it to be.
pub fn validate_suite(evals_dir: &Path, skill_dir: Option<&Path>) -> io::Result<ValidationReport> {
    let suite = evals_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "suite".to_string());
    let rel_path = format!("{suite}/evals.json");
    let error = match fs::read_to_string(evals_dir.join("evals.json")) {
        Err(e) => Some(format!("{rel_path}: {e}")),
        Ok(contents) => match serde_json::from_str(&contents) {
            Err(e) => Some(format!("{rel_path}: invalid JSON: {e}")),
            Ok(raw) => match validate_evals_config(&raw, &rel_path) {
                Err(e) => Some(e.to_string()),
                Ok(config) => skill_dir.and_then(|skill_dir| {
                    let missing = config
                        .skill_names()
                        .iter()
                        .map(|name| skill_dir.join(name).join("SKILL.md"))
                        .zip(config.skill_names())
                        .filter(|(skill_md, _)| !skill_md.is_file())
                        .map(|(skill_md, name)| format!("'{name}' ({})", skill_md.display()))
                        .collect::<Vec<_>>();
                    (!missing.is_empty()).then(|| {
                        format!(
                            "{rel_path}: skill_name lists skills --skill-dir does not hold: {}",
                            missing.join(", ")
                        )
                    })
                }),
            },
        },
    };

    Ok(ValidationReport {
        outcomes: vec![FileOutcome {
            skill: suite,
            rel_path,
            error,
        }],
    })
}

#[cfg(test)]
mod tests {
    use super::{validate_all, validate_suite};
    use std::fs;
    use tempfile::TempDir;

    /// A minimal valid `evals.json` body.
    const VALID: &str = r#"{ "skill_name": "demo", "codebase": { "path": "." }, "evals": [
        { "id": "e1", "prompt": "p", "expected_output": "o" } ] }"#;

    /// Write `<root>/<skill>/evals/evals.json` with the given contents.
    fn write_evals(root: &std::path::Path, skill: &str, contents: &str) {
        let dir = root.join(skill).join("evals");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("evals.json"), contents).unwrap();
    }

    #[test]
    fn reports_one_outcome_per_skill_with_an_evals_file() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        write_evals(root, "good", VALID);
        write_evals(root, "bad", r#"{ "skill_name": "x", "evals": [] }"#); // empty evals
        write_evals(root, "broken", "{ not json"); // parse failure
        // A skill directory with no evals.json is skipped entirely.
        fs::create_dir_all(root.join("nofile")).unwrap();
        // A plain file at the top level is not a skill directory.
        fs::write(root.join("README.md"), "hi").unwrap();

        let report = validate_all(root).unwrap();

        assert_eq!(report.validated(), 1);
        assert_eq!(report.failed(), 2);

        let good = report.outcomes.iter().find(|o| o.skill == "good").unwrap();
        assert!(good.error.is_none());
        assert_eq!(good.rel_path, "good/evals/evals.json");

        let bad = report.outcomes.iter().find(|o| o.skill == "bad").unwrap();
        assert!(bad.error.is_some());

        let broken = report
            .outcomes
            .iter()
            .find(|o| o.skill == "broken")
            .unwrap();
        assert!(broken.error.is_some());

        assert!(report.outcomes.iter().all(|o| o.skill != "nofile"));
        assert!(report.outcomes.iter().all(|o| o.skill != "README.md"));
    }

    #[test]
    fn an_all_valid_dir_has_no_failures() {
        let tmp = TempDir::new().unwrap();
        write_evals(tmp.path(), "a", VALID);
        write_evals(tmp.path(), "b", VALID);

        let report = validate_all(tmp.path()).unwrap();

        assert_eq!(report.validated(), 2);
        assert_eq!(report.failed(), 0);
        assert!(report.outcomes.iter().all(|o| o.error.is_none()));
    }

    /// A suite given by `--evals-dir` is labelled by its own name, and with a skills directory
    /// every member its `skill_name` lists has to be a skill there.
    #[test]
    fn a_suite_is_validated_with_its_roster() {
        let tmp = TempDir::new().unwrap();
        let suite = tmp.path().join("evals").join("plugin");
        fs::create_dir_all(&suite).unwrap();
        let skills = tmp.path().join("skills");
        fs::create_dir_all(skills.join("alpha")).unwrap();
        fs::write(skills.join("alpha/SKILL.md"), "alpha").unwrap();
        fs::write(
            suite.join("evals.json"),
            VALID.replace("\"demo\"", "[\"alpha\", \"gamma\"]"),
        )
        .unwrap();

        let alone = validate_suite(&suite, None).unwrap();
        assert_eq!(alone.validated(), 1);
        assert_eq!(alone.outcomes[0].rel_path, "plugin/evals.json");
        assert_eq!(alone.outcomes[0].skill, "plugin");

        let with_skills = validate_suite(&suite, Some(&skills)).unwrap();
        assert_eq!(with_skills.failed(), 1);
        let error = with_skills.outcomes[0].error.as_deref().unwrap();
        assert!(error.starts_with("plugin/evals.json: "), "{error}");
        assert!(error.contains("'gamma'"), "{error}");
        assert!(
            error.contains(&skills.join("gamma").join("SKILL.md").display().to_string()),
            "{error}"
        );
        assert!(!error.contains("'alpha'"), "{error}");
    }
}
