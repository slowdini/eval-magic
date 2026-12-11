//! Command-check cache identity and legacy-result detection.

use std::path::Path;

use super::resolve_setup_source;
use crate::core::AssertionCommandCheck;
use crate::pipeline::error::PipelineError;
use crate::pipeline::grade::runner_checks::absorb_entry;

/// Digest of a check's authored definition, so reuse never crosses an edit.
pub(super) fn definition_digest(check: &AssertionCommandCheck) -> String {
    // The weight is applied when results are folded into `grading.json`; it does not change
    // what the command does, so editing it must not re-run the command.
    let mut hashed = check.clone();
    hashed.weight = None;
    crate::core::fs::fnv1a_hex(
        serde_json::to_string(&hashed)
            .expect("an authored command_check serializes")
            .as_bytes(),
    )
}

/// Digest the content of the files a check will inject, resolved exactly as
/// injection resolves them. Relative paths are hashed with the bytes, and a
/// directory is walked in sorted order, so the digest is stable and moves when
/// any file is added, removed, renamed or edited. A missing source is the same
/// error injection would raise.
pub(super) fn setup_digest(
    check: &AssertionCommandCheck,
    skill_dir: &Path,
) -> Result<String, PipelineError> {
    let mut buffer = Vec::new();
    for relative in check.setup_files.as_deref().unwrap_or(&[]) {
        let source = resolve_setup_source(relative, skill_dir)?;
        absorb_entry(&mut buffer, relative, &source)?;
    }
    Ok(crate::core::fs::fnv1a_hex(&buffer))
}
