//! Command-check cache identity and legacy-result detection.

use std::fs;
use std::path::Path;

use super::resolve_setup_source;
use crate::core::AssertionCommandCheck;
use crate::pipeline::error::PipelineError;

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

/// Digest the exact runner-owned record bytes that a result grades.
pub(super) fn run_record_digest(path: &Path) -> Result<String, PipelineError> {
    Ok(crate::core::fs::fnv1a_hex(&fs::read(path)?))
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

/// Append `name` and the content under `path`. Lengths prefix every variable
/// part, so no two different trees produce the same byte stream.
fn absorb_entry(buffer: &mut Vec<u8>, name: &str, path: &Path) -> Result<(), PipelineError> {
    buffer.extend((name.len() as u64).to_le_bytes());
    buffer.extend(name.as_bytes());
    // `metadata` follows links, matching how injection copies them.
    if fs::metadata(path)?.is_dir() {
        buffer.push(b'd');
        let mut children = fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<Result<Vec<_>, _>>()?;
        children.sort();
        buffer.extend((children.len() as u64).to_le_bytes());
        for child in children {
            absorb_entry(buffer, &child.to_string_lossy(), &path.join(&child))?;
        }
    } else {
        let bytes = fs::read(path)?;
        buffer.push(b'f');
        buffer.extend((bytes.len() as u64).to_le_bytes());
        buffer.extend(bytes);
    }
    Ok(())
}

/// True when an incomplete task already carries a result left by an older
/// grader. Presence alone is enough for the safety warning: a malformed legacy
/// result still means held-out setup or its command may have touched the env.
pub(super) fn has_cached_results(results_dir: &Path) -> Result<bool, PipelineError> {
    if !results_dir.exists() {
        return Ok(false);
    }
    for entry in fs::read_dir(results_dir)? {
        if entry?
            .path()
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Delete `*.json` result files directly in `results_dir` whose id no
/// `command_check` of the eval names any more, left behind when an assertion is
/// renamed or removed. Anything else in the directory is left alone.
pub(super) fn remove_stale_results(
    results_dir: &Path,
    live_ids: &[&str],
) -> Result<(), PipelineError> {
    if !results_dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(results_dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
            continue;
        };
        if !live_ids.contains(&id) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}
