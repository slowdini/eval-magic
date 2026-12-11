//! Deterministic grading for final-environment diff-scope assertions.

use crate::core::path_globs::compile_path_globs;
use crate::core::{AssertionDiffScope, AssertionResult, Grader};
use crate::pipeline::DiffScopeRecord;

/// Compare every measured diff with every configured limit.
///
/// The counters are the totals over all diffs, and the path rules apply to the
/// files of each of them.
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
                unverifiable: None,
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

    // Said only when there is more than one diff, so a single diff reads as it
    // always has.
    let diffs_evidence = if record.diffs.len() <= 1 {
        String::new()
    } else {
        let parts = record
            .diffs
            .iter()
            .map(|diff| {
                let label = diff
                    .source_label()
                    .unwrap_or_else(|| "environment".to_string());
                let count = diff.files.len();
                let noun = if count == 1 { "file" } else { "files" };
                format!("{label} {count} {noun}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("; diffs: {parts}")
    };

    AssertionResult {
        id: assertion.id.clone(),
        passed: files_passed && lines_passed && path_verdict.as_ref().is_none_or(|v| v.passed),
        evidence: format!(
            "{files_evidence}; {lines_evidence}; hunks: {}{diffs_evidence}{}",
            metrics.hunks,
            path_verdict.map_or_else(String::new, |v| format!("; {}", v.evidence))
        ),
        confidence: Some(1.0),
        grader: Some(Grader::DiffScope),
        weight: None,
        unverifiable: None,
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

    let mut violations = Vec::new();
    for diff in &record.diffs {
        // The environment's paths read bare; any other diff names where the
        // path was changed, since the same path can recur across diffs.
        let place = diff
            .source_label()
            .map_or_else(String::new, |label| format!(" in {label}"));
        for file in &diff.files {
            let reason = if forbidden
                .as_ref()
                .is_some_and(|set| set.is_match(&file.path))
            {
                "matches forbidden_paths"
            } else if allowed
                .as_ref()
                .is_some_and(|set| !set.is_match(&file.path))
            {
                "outside allowed_paths"
            } else {
                continue;
            };
            violations.push(format!("{}{place} ({reason})", file.path));
        }
    }

    let total: usize = record.diffs.iter().map(|diff| diff.files.len()).sum();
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
    use crate::pipeline::diff_scope::{ChangeStatus, ChangedFile};
    use crate::pipeline::{DiffKind, DiffRecord, DiffScopeMetrics};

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

    fn files(paths: &[(&str, ChangeStatus)]) -> Vec<ChangedFile> {
        paths
            .iter()
            .map(|(path, status)| ChangedFile {
                path: path.to_string(),
                status: *status,
                lines_added: 0,
                lines_removed: 0,
                final_content: None,
            })
            .collect()
    }

    fn record(metrics: DiffScopeMetrics, paths: &[(&str, ChangeStatus)]) -> DiffScopeRecord {
        let mut diff = DiffRecord::fixture(DiffKind::Environment, ".", files(paths));
        diff.metrics = metrics;
        DiffScopeRecord::from_diffs(vec![diff])
    }

    /// An environment diff and a second diff of another kind, with the counters
    /// each fixture sums from its files.
    fn two_diffs(
        environment: Vec<ChangedFile>,
        kind: DiffKind,
        name: &str,
        other: Vec<ChangedFile>,
    ) -> DiffScopeRecord {
        DiffScopeRecord::from_diffs(vec![
            DiffRecord::fixture(DiffKind::Environment, ".", environment),
            DiffRecord::fixture(kind, name, other),
        ])
    }

    fn file_with_lines(path: &str, status: ChangeStatus, added: u64, removed: u64) -> ChangedFile {
        ChangedFile {
            path: path.to_string(),
            status,
            lines_added: added,
            lines_removed: removed,
            final_content: None,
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

    /// An environment diff of one file and a worktree diff of two, whose
    /// counters sum to three files.
    fn environment_and_worktree() -> DiffScopeRecord {
        two_diffs(
            vec![file_with_lines("NOTES.md", Modified, 3, 0)],
            DiffKind::Worktree,
            ".claude/worktrees/x",
            vec![
                file_with_lines("src/a.rs", Added, 3, 1),
                file_with_lines("src/b.rs", Added, 1, 0),
            ],
        )
    }

    #[test]
    fn counters_cover_every_diff() {
        let result = grade_diff_scope(&assertion(Some(2), None), &environment_and_worktree());
        assert!(!result.passed);
        assert!(
            result.evidence.contains("files touched: 3 > 2"),
            "{}",
            result.evidence
        );
    }

    #[test]
    fn path_rules_cover_every_diff_and_name_a_non_environment_source() {
        let record = two_diffs(
            vec![file_with_lines("README.md", Modified, 1, 1)],
            DiffKind::Worktree,
            ".claude/worktrees/add-cache",
            vec![file_with_lines("src/main.rs", Added, 5, 0)],
        );
        let result = grade_diff_scope(&path_rules(Some(&["README.md"]), None), &record);
        assert!(!result.passed);
        assert!(
            result.evidence.contains(
                "src/main.rs in worktree .claude/worktrees/add-cache (outside allowed_paths)"
            ),
            "{}",
            result.evidence
        );
        assert!(result.evidence.contains("1 of 2"), "{}", result.evidence);
        assert!(
            !result.evidence.contains("README.md ("),
            "{}",
            result.evidence
        );
    }

    #[test]
    fn a_forbidden_path_in_a_ref_diff_names_the_ref() {
        let record = two_diffs(
            vec![],
            DiffKind::Ref,
            "refs/heads/spike",
            vec![file_with_lines("secrets/key.txt", Added, 1, 0)],
        );
        let result = grade_diff_scope(&path_rules(None, Some(&["secrets/**"])), &record);
        assert!(!result.passed);
        assert!(
            result
                .evidence
                .contains("secrets/key.txt in ref refs/heads/spike (matches forbidden_paths)"),
            "{}",
            result.evidence
        );
    }

    #[test]
    fn evidence_lists_each_diff_only_when_there_is_more_than_one() {
        let several = grade_diff_scope(&assertion(Some(5), None), &environment_and_worktree());
        assert!(
            several
                .evidence
                .contains("; diffs: environment 1 file, worktree .claude/worktrees/x 2 files"),
            "{}",
            several.evidence
        );

        let single = grade_diff_scope(&assertion(Some(5), None), &changed(&[("a.txt", Added)]));
        assert!(!single.evidence.contains("diffs:"), "{}", single.evidence);
    }
}
