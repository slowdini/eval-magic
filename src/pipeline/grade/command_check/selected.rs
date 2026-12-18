//! One assertion can try several trees, but each tree must pass the entire check.

use std::path::Path;

use super::{
    AssertionCommandCheck, CheckLocation, CheckUnverifiable, CommandCheckResult, Injection,
    PipelineError, definition_digest, execute_command_check, truncate_diagnostic,
};
use crate::core::ResultTree;
use crate::pipeline::grade::result_tree::{CapturedScope, Selection};

fn without_command(
    check: &AssertionCommandCheck,
    evidence: String,
    unverifiable: Option<CheckUnverifiable>,
) -> CommandCheckResult {
    CommandCheckResult {
        id: check.id.clone(),
        passed: false,
        evidence: truncate_diagnostic(&evidence),
        unverifiable,
        expected_exit_code: check.expect_exit_code,
        actual_exit_code: None,
        stdout: String::new(),
        stderr: String::new(),
        cells: None,
        definition_digest: Some(definition_digest(check)),
        run_record_digest: None,
        setup_digest: None,
        diff_scope_digest: None,
    }
}

pub(super) fn execute(
    check: &AssertionCommandCheck,
    mode: ResultTree,
    scope: Option<&CapturedScope>,
    setup: &Path,
    location: CheckLocation<'_>,
) -> Result<CommandCheckResult, PipelineError> {
    let label = match mode {
        ResultTree::Working => "working",
        ResultTree::Committed => "committed",
    };
    let could_not_run = |error: PipelineError| {
        without_command(
            check,
            format!("{label} result could not run: {error}"),
            Some(CheckUnverifiable::CouldNotRun),
        )
    };
    let selection = match Selection::resolve(scope, location.eval_root, mode) {
        Ok(selection) => selection,
        Err(error) => return Ok(could_not_run(error)),
    };

    let mut best: Option<CommandCheckResult> = None;
    let mut failures = Vec::new();
    for candidate in &selection.candidates {
        let oid = match mode {
            ResultTree::Working => &candidate.tree,
            ResultTree::Committed => &candidate.head,
        };
        let source = format!(
            "{label} {} {:.256} {oid}",
            candidate.kind.as_str(),
            candidate.name.escape_debug().to_string()
        );
        let prepared = selection.checkout(candidate).and_then(|dir| {
            // Discard everything together. Restoring after an arbitrary command
            // would follow any symlinks it replaced the injected files with.
            let mut injection = Injection {
                scratch_root: Some(dir.path().to_owned()),
                ..Default::default()
            };
            injection.inject(check, setup, dir.path())?;
            Ok(dir)
        });
        let mut result = match prepared {
            Ok(dir) => execute_command_check(
                check,
                CheckLocation {
                    eval_root: dir.path(),
                    task_root: Some(&selection.task_root),
                    ..location
                },
            )?,
            Err(error) => could_not_run(error),
        };
        result.evidence = truncate_diagnostic(&format!("{source}: {}", result.evidence));
        if result.passed {
            best = Some(result);
            break;
        }
        failures.push(result.evidence.clone());
        // A failed attempt cannot rule out success on an unverified tree.
        if best
            .as_ref()
            .is_none_or(|previous| previous.unverifiable.is_none() && result.unverifiable.is_some())
        {
            best = Some(result);
        }
    }
    let Some(mut result) = best else {
        return Ok(without_command(
            check,
            "committed: no new commit in any recorded checkout or local branch".into(),
            None,
        ));
    };
    failures.retain(|attempt| attempt != &result.evidence);
    if !failures.is_empty() {
        result.evidence = truncate_diagnostic(&format!(
            "{}; other attempts: {}",
            result.evidence,
            failures.join("; ")
        ));
    }
    Ok(result)
}
