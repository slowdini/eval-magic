//! The prompt and verdict files shared by judge tasks and responder consultations.

use std::fs;
use std::io;
use std::path::Path;

use super::DispatchRole;

/// The prompt copy in the process's working directory.
pub const PROMPT_FILE: &str = "prompt.txt";
/// The file the process writes beside its prompt.
pub const VERDICT_FILE: &str = "verdict.json";

pub(crate) fn write_instruction() -> String {
    format!(
        "Write your verdict as a JSON file named `{VERDICT_FILE}` in the same directory as this prompt file."
    )
}

/// Copy a nonempty regular verdict out of scratch. Return false if the process left none.
/// A responder must only act on a verdict collected from this consultation.
pub(crate) fn collect(
    dir: &Path,
    response_path: &Path,
    role: DispatchRole,
) -> Result<bool, String> {
    let verdict = dir.join(VERDICT_FILE);
    let metadata = match fs::symlink_metadata(&verdict) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("failed to inspect {}: {error}", verdict.display())),
    };
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "{VERDICT_FILE} in the {} directory is a symbolic link; refusing to follow it",
            role.label()
        ));
    }
    if !metadata.is_file() || metadata.len() == 0 {
        return Ok(false);
    }
    copy_verdict(&verdict, response_path).map_err(|error| {
        format!(
            "failed to copy the verdict to {}: {error}",
            response_path.display()
        )
    })?;
    Ok(true)
}

/// The harness can write into its capture directory. Replace any link it left at the
/// destination without following it or exposing a partial verdict to a retry.
fn copy_verdict(source: &Path, destination: &Path) -> io::Result<()> {
    let parent = destination.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    io::copy(&mut fs::File::open(source)?, &mut temp)?;
    temp.persist(destination)?;
    Ok(())
}
