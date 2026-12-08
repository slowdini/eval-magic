//! Deterministic grading for final-environment diff-scope assertions.

use crate::core::path_globs::compile_path_globs;
use crate::core::{AssertionDiffScope, AssertionResult, Grader};
use crate::pipeline::DiffScopeRecord;

/// Compare the measured final-environment diff with every configured limit.
pub fn grade_diff_scope(
    assertion: &AssertionDiffScope,
    record: &DiffScopeRecord,
) -> AssertionResult {
    let metrics = record.metrics;
    let path_verdict = match grade_paths(assertion, record) {
        Ok(verdict) => verdict,
        Err(message) => {
            return AssertionResult {
                id: assertion.id.clone(),
                passed: false,
                evidence: format!("path rules could not be applied: {message}"),
                confidence: Some(1.0),
                grader: Some(Grader::DiffScope),
                weight: None,
            };
        }
    };
    let files_passed = assertion
        .max_files_touched
        .is_none_or(|limit| metrics.files_touched <= limit);
    let lines_changed = metrics.lines_changed();
    let lines_passed = assertion
        .max_lines_changed
        .is_none_or(|limit| lines_changed <= limit);

    let files_evidence = assertion.max_files_touched.map_or_else(
        || format!("files touched: {} (no limit)", metrics.files_touched),
        |limit| {
            let comparison = if metrics.files_touched <= limit {
                "<="
            } else {
                ">"
            };
            format!(
                "files touched: {} {comparison} {limit}",
                metrics.files_touched
            )
        },
    );
    let lines_evidence = assertion.max_lines_changed.map_or_else(
        || {
            format!(
                "lines changed: {lines_changed} ({} added + {} removed; no limit)",
                metrics.lines_added, metrics.lines_removed
            )
        },
        |limit| {
            let comparison = if lines_changed <= limit { "<=" } else { ">" };
            format!(
                "lines changed: {lines_changed} {comparison} {limit} ({} added + {} removed)",
                metrics.lines_added, metrics.lines_removed
            )
        },
    );

    AssertionResult {
        id: assertion.id.clone(),
        passed: files_passed && lines_passed && path_verdict.as_ref().is_none_or(|v| v.passed),
        evidence: format!(
            "{files_evidence}; {lines_evidence}; hunks: {}{}",
            metrics.hunks,
            path_verdict.map_or_else(String::new, |v| format!("; {}", v.evidence))
        ),
        confidence: Some(1.0),
        grader: Some(Grader::DiffScope),
        weight: None,
    }
}

/// How many offending paths the evidence lists before summarizing the rest.
const LISTED_PATH_LIMIT: usize = 10;

struct PathVerdict {
    passed: bool,
    evidence: String,
}

/// Apply `allowed_paths` and `forbidden_paths` to every changed path; `None`
/// when the assertion sets neither. A path fails when it matches any forbidden
/// pattern, or when allowed patterns are set and it matches none of them.
fn grade_paths(
    assertion: &AssertionDiffScope,
    record: &DiffScopeRecord,
) -> Result<Option<PathVerdict>, String> {
    if assertion.allowed_paths.is_none() && assertion.forbidden_paths.is_none() {
        return Ok(None);
    }
    let allowed = assertion
        .allowed_paths
        .as_deref()
        .map(compile_path_globs)
        .transpose()
        .map_err(|error| format!("allowed_paths: {error}"))?;
    let forbidden = assertion
        .forbidden_paths
        .as_deref()
        .map(compile_path_globs)
        .transpose()
        .map_err(|error| format!("forbidden_paths: {error}"))?;

    let violations: Vec<String> = record
        .files
        .iter()
        .filter_map(|file| {
            if forbidden
                .as_ref()
                .is_some_and(|set| set.is_match(&file.path))
            {
                Some(format!("{} (matches forbidden_paths)", file.path))
            } else if allowed
                .as_ref()
                .is_some_and(|set| !set.is_match(&file.path))
            {
                Some(format!("{} (outside allowed_paths)", file.path))
            } else {
                None
            }
        })
        .collect();

    let total = record.files.len();
    if violations.is_empty() {
        return Ok(Some(PathVerdict {
            passed: true,
            evidence: format!("changed paths: {total}, all within the path rules"),
        }));
    }
    let mut listed = violations
        .iter()
        .take(LISTED_PATH_LIMIT)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if violations.len() > LISTED_PATH_LIMIT {
        listed.push_str(&format!(
            ", and {} more",
            violations.len() - LISTED_PATH_LIMIT
        ));
    }
    Ok(Some(PathVerdict {
        passed: false,
        evidence: format!(
            "changed paths breaking the path rules: {} of {total}: {listed}",
            violations.len()
        ),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::DiffScopeMetrics;
    use crate::pipeline::diff_scope::{ChangeStatus, ChangedFile, PatchRecord};

    fn assertion(files: Option<u64>, lines: Option<u64>) -> AssertionDiffScope {
        AssertionDiffScope {
            id: "focused-change".to_string(),
            max_files_touched: files,
            max_lines_changed: lines,
            allowed_paths: None,
            forbidden_paths: None,
            weight: None,
        }
    }

    fn path_rules(allowed: Option<&[&str]>, forbidden: Option<&[&str]>) -> AssertionDiffScope {
        let list = |patterns: &[&str]| patterns.iter().map(|p| p.to_string()).collect();
        AssertionDiffScope {
            id: "stay-in-scope".to_string(),
            max_files_touched: None,
            max_lines_changed: None,
            allowed_paths: allowed.map(list),
            forbidden_paths: forbidden.map(list),
            weight: None,
        }
    }

    fn record(metrics: DiffScopeMetrics, paths: &[(&str, ChangeStatus)]) -> DiffScopeRecord {
        DiffScopeRecord {
            metrics,
            files: paths
                .iter()
                .map(|(path, status)| ChangedFile {
                    path: path.to_string(),
                    status: *status,
                    lines_added: 0,
                    lines_removed: 0,
                })
                .collect(),
            patch: PatchRecord {
                path: "diff.patch".to_string(),
                bytes: 0,
                truncated: false,
            },
        }
    }

    fn counts_only(metrics: DiffScopeMetrics) -> DiffScopeRecord {
        record(metrics, &[])
    }

    fn changed(paths: &[(&str, ChangeStatus)]) -> DiffScopeRecord {
        record(DiffScopeMetrics::default(), paths)
    }

    #[test]
    fn passes_when_all_configured_thresholds_are_met() {
        let result = grade_diff_scope(
            &assertion(Some(2), Some(5)),
            &counts_only(DiffScopeMetrics {
                files_touched: 2,
                lines_added: 3,
                lines_removed: 2,
                hunks: 2,
            }),
        );

        assert!(result.passed);
        assert_eq!(result.grader, Some(Grader::DiffScope));
        assert_eq!(result.confidence, Some(1.0));
        assert!(result.evidence.contains("files touched: 2 <= 2"));
        assert!(result.evidence.contains("lines changed: 5 <= 5"));
        assert!(result.evidence.contains("3 added + 2 removed"));
    }

    #[test]
    fn fails_when_any_configured_threshold_is_exceeded() {
        let result = grade_diff_scope(
            &assertion(Some(1), Some(4)),
            &counts_only(DiffScopeMetrics {
                files_touched: 2,
                lines_added: 3,
                lines_removed: 2,
                hunks: 2,
            }),
        );

        assert!(!result.passed);
        assert!(result.evidence.contains("files touched: 2 > 1"));
        assert!(result.evidence.contains("lines changed: 5 > 4"));
        assert!(result.evidence.contains("hunks: 2"));
    }

    #[test]
    fn only_configured_thresholds_gate_the_result() {
        let files_only = grade_diff_scope(
            &assertion(Some(1), None),
            &counts_only(DiffScopeMetrics {
                files_touched: 1,
                lines_added: 100,
                lines_removed: 100,
                hunks: 50,
            }),
        );
        assert!(files_only.passed);

        let lines_only = grade_diff_scope(
            &assertion(None, Some(1)),
            &counts_only(DiffScopeMetrics {
                files_touched: 100,
                lines_added: 1,
                lines_removed: 0,
                hunks: 1,
            }),
        );
        assert!(lines_only.passed);
    }

    use ChangeStatus::{Added, Deleted, Modified};

    #[test]
    fn allowed_paths_pass_when_every_changed_path_matches_one() {
        let result = grade_diff_scope(
            &path_rules(Some(&["skills/**", "README.md"]), None),
            &changed(&[("skills/a/SKILL.md", Added), ("README.md", Modified)]),
        );
        assert!(result.passed, "{}", result.evidence);
        assert!(result.evidence.contains("changed paths: 2, all within"));
    }

    #[test]
    fn allowed_paths_fail_naming_each_path_outside_the_set() {
        let result = grade_diff_scope(
            &path_rules(Some(&["skills/**"]), None),
            &changed(&[
                ("skills/a/SKILL.md", Added),
                ("src/main.rs", Modified),
                ("notes.txt", Added),
            ]),
        );
        assert!(!result.passed);
        assert!(
            result
                .evidence
                .contains("src/main.rs (outside allowed_paths)"),
            "{}",
            result.evidence
        );
        assert!(
            result
                .evidence
                .contains("notes.txt (outside allowed_paths)")
        );
        assert!(!result.evidence.contains("skills/a/SKILL.md ("));
    }

    #[test]
    fn forbidden_paths_fail_even_inside_the_allowed_set() {
        let result = grade_diff_scope(
            &path_rules(Some(&["src/**"]), Some(&["src/secrets/**"])),
            &changed(&[("src/secrets/key.txt", Deleted), ("src/lib.rs", Modified)]),
        );
        assert!(!result.passed);
        assert!(
            result
                .evidence
                .contains("src/secrets/key.txt (matches forbidden_paths)"),
            "{}",
            result.evidence
        );
        assert!(!result.evidence.contains("src/lib.rs ("));
    }

    #[test]
    fn forbidden_paths_alone_allow_everything_else() {
        let result = grade_diff_scope(
            &path_rules(None, Some(&["*.lock"])),
            &changed(&[("anywhere/new.txt", Added), ("Cargo.lock", Modified)]),
        );
        assert!(!result.passed);
        assert!(
            result
                .evidence
                .contains("Cargo.lock (matches forbidden_paths)")
        );

        let ok = grade_diff_scope(
            &path_rules(None, Some(&["*.lock"])),
            &changed(&[("sub/Cargo.lock", Modified)]),
        );
        assert!(
            ok.passed,
            "a single * stays within one segment: {}",
            ok.evidence
        );
    }

    #[test]
    fn path_rules_combine_with_count_caps() {
        let mut assertion = path_rules(Some(&["src/**"]), None);
        assertion.max_files_touched = Some(1);
        let result = grade_diff_scope(
            &assertion,
            &record(
                DiffScopeMetrics {
                    files_touched: 2,
                    ..DiffScopeMetrics::default()
                },
                &[("src/a.rs", Added), ("src/b.rs", Added)],
            ),
        );
        assert!(!result.passed);
        assert!(result.evidence.contains("files touched: 2 > 1"));
        assert!(result.evidence.contains("changed paths: 2, all within"));
    }

    #[test]
    fn a_rename_counts_under_both_old_and_new_path() {
        let result = grade_diff_scope(
            &path_rules(Some(&["new/**"]), None),
            &changed(&[("old/a.txt", Deleted), ("new/a.txt", Added)]),
        );
        assert!(!result.passed);
        assert!(
            result
                .evidence
                .contains("old/a.txt (outside allowed_paths)")
        );
        assert!(!result.evidence.contains("new/a.txt ("));
    }

    #[test]
    fn evidence_caps_the_listed_paths_and_counts_the_rest() {
        let paths: Vec<(String, ChangeStatus)> = (0..13)
            .map(|i| (format!("out/{i:02}.txt"), Added))
            .collect();
        let borrowed: Vec<(&str, ChangeStatus)> =
            paths.iter().map(|(p, s)| (p.as_str(), *s)).collect();
        let result = grade_diff_scope(&path_rules(Some(&["in/**"]), None), &changed(&borrowed));
        assert!(!result.passed);
        assert!(
            result.evidence.contains("out/09.txt"),
            "{}",
            result.evidence
        );
        assert!(
            !result.evidence.contains("out/10.txt"),
            "{}",
            result.evidence
        );
        assert!(
            result.evidence.contains("and 3 more"),
            "{}",
            result.evidence
        );
        assert!(result.evidence.contains("13 of 13"), "{}", result.evidence);
    }
}
