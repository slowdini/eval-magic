//! Calibration fixture files: finding, loading, and matching them to
//! the rubric they calibrate.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::core::{Assertion, AssertionRubricJudge, Eval, EvalsConfig};
use crate::pipeline::error::PipelineError;
use crate::validation::{SchemaName, validate_against_schema};

use super::{join_points, levels_highest_first};

/// A fixture file as authored. `deny_unknown_fields` repeats the schema's closed shape, so a
/// field the schema learns about cannot be silently dropped here.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CalibrationFixture {
    eval: String,
    assertion: String,
    pub(super) expected_points: u32,
    pub(super) final_message: String,
    #[serde(default)]
    pub(super) tool_invocations: Vec<FixtureToolInvocation>,
    #[serde(default)]
    patch_file: Option<String>,
}

/// One authored tool call. Its `ordinal` is its position, so it is not authored.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FixtureToolInvocation {
    pub(super) name: String,
    #[serde(default)]
    pub(super) args: Option<Value>,
    #[serde(default)]
    pub(super) result: Option<Value>,
}

/// A fixture that parsed and passed the schema, with the file it came from and the text of its
/// `patch_file`, when it names one.
pub(super) struct LoadedFixture {
    pub(super) id: String,
    file_name: String,
    pub(super) body: CalibrationFixture,
    pub(super) patch: Option<String>,
}

/// A fixture matched to the eval and rubric it calibrates.
pub(super) struct ResolvedFixture<'a> {
    pub(super) loaded: LoadedFixture,
    pub(super) eval: &'a Eval,
    pub(super) rubric: &'a AssertionRubricJudge,
}

/// The `*.json` files directly inside `dir`, in file-name order. A directory that does not exist
/// holds none.
pub(super) fn fixture_paths(dir: &Path) -> Result<Vec<PathBuf>, PipelineError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension == "json")
        {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

/// Read and schema-check each fixture file. A file that fails adds a line to `problems`, which
/// is already shaped as `  - <text>`.
pub(super) fn load_fixtures(paths: &[PathBuf], problems: &mut Vec<String>) -> Vec<LoadedFixture> {
    let mut loaded = Vec::with_capacity(paths.len());
    for path in paths {
        let file_name = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let id = path
            .file_stem()
            .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
        let directory = path.parent().unwrap_or_else(|| Path::new("."));
        // A fixture that is a link out of the calibration directory is not read at all.
        if !resolves_inside(path, directory) {
            problems.push(format!(
                "  - {file_name}: the fixture file resolves outside the calibration directory"
            ));
            continue;
        }
        let parsed = fs::read_to_string(path)
            .map_err(|error| error.to_string())
            .and_then(|raw| serde_json::from_str::<Value>(&raw).map_err(|error| error.to_string()));
        let value = match parsed {
            Ok(value) => value,
            Err(message) => {
                problems.push(format!("  - {file_name}: {message}"));
                continue;
            }
        };
        match validate_against_schema::<CalibrationFixture>(
            SchemaName::CalibrationFixture,
            &value,
            &path.to_string_lossy(),
        ) {
            Ok(body) => {
                // A bad patch is one more problem, and the fixture still goes on to be resolved,
                // so its other problems are reported in the same pass.
                let patch = match body
                    .patch_file
                    .as_deref()
                    .map(|value| resolve_patch_file(directory, value))
                {
                    Some(Ok(text)) => Some(text),
                    Some(Err(problem)) => {
                        problems.push(format!("  - {file_name}: {problem}"));
                        None
                    }
                    None => None,
                };
                loaded.push(LoadedFixture {
                    id,
                    file_name,
                    body,
                    patch,
                });
            }
            // The validation error already names the file's full path.
            Err(error) => problems.push(format!("  - {error}")),
        }
    }
    loaded
}

/// The text of a fixture's `patch_file`, or the problem with it. `directory` holds the fixture
/// file, which is where `value` is relative to.
///
/// The path is checked by its components, not read first: a `..` or an absolute path is refused
/// whether or not a file exists there, so a fixture cannot reach outside its own directory. A
/// path that resolves outside through a link is refused too; a link that stays inside is followed.
fn resolve_patch_file(directory: &Path, value: &str) -> Result<String, String> {
    let escapes = Path::new(value).components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    });
    if escapes {
        return Err(format!(
            "patch_file '{value}' must be a relative path inside the calibration directory (no leading / and no .. components)"
        ));
    }
    let path = directory.join(value);
    if !path.is_file() {
        return Err(format!(
            "patch_file '{value}' does not exist or is not a file"
        ));
    }
    if !resolves_inside(&path, directory) {
        return Err(format!(
            "patch_file '{value}' resolves outside the calibration directory"
        ));
    }
    let bytes = fs::read(&path)
        .map_err(|error| format!("patch_file '{value}' could not be read: {error}"))?;
    String::from_utf8(bytes).map_err(|_| format!("patch_file '{value}' is not valid UTF-8 text"))
}

/// Whether `path` resolves, through any links, to a location inside `directory`.
///
/// Both sides are canonicalized: the directory may itself sit behind an alias, such as macOS's
/// /var -> /private/var, and a path that cannot be resolved counts as outside.
fn resolves_inside(path: &Path, directory: &Path) -> bool {
    match (fs::canonicalize(path), fs::canonicalize(directory)) {
        (Ok(path), Ok(directory)) => path.starts_with(directory),
        _ => false,
    }
}

/// Match every fixture to its eval and rubric. Each miss adds a line to `problems`.
pub(super) fn resolve_fixtures<'a>(
    loaded: Vec<LoadedFixture>,
    evals: &'a EvalsConfig,
    problems: &mut Vec<String>,
) -> Vec<ResolvedFixture<'a>> {
    let mut resolved = Vec::with_capacity(loaded.len());
    for loaded in loaded {
        match resolve_fixture(&loaded.body, evals) {
            Ok((eval, rubric)) => resolved.push(ResolvedFixture {
                loaded,
                eval,
                rubric,
            }),
            Err(problem) => problems.push(format!("  - {}: {problem}", loaded.file_name)),
        }
    }
    resolved
}

fn resolve_fixture<'a>(
    fixture: &CalibrationFixture,
    evals: &'a EvalsConfig,
) -> Result<(&'a Eval, &'a AssertionRubricJudge), String> {
    let Some(eval) = evals.evals.iter().find(|eval| eval.id == fixture.eval) else {
        let ids: Vec<&str> = evals.evals.iter().map(|eval| eval.id.as_str()).collect();
        return Err(format!(
            "eval '{}' is not in evals.json. Available evals: {}",
            fixture.eval,
            ids.join(", ")
        ));
    };
    let assertions = eval.assertions.as_deref().unwrap_or_default();
    let Some(assertion) = assertions
        .iter()
        .find(|assertion| assertion_identity(assertion).0 == fixture.assertion)
    else {
        return Err(format!(
            "eval '{}' has no assertion '{}'",
            fixture.eval, fixture.assertion
        ));
    };
    let Assertion::RubricJudge(rubric) = assertion else {
        return Err(format!(
            "assertion '{}' of eval '{}' is a {}, not a rubric_judge",
            fixture.assertion,
            fixture.eval,
            assertion_identity(assertion).1
        ));
    };
    if !rubric.has_level(fixture.expected_points) {
        return Err(format!(
            "expected_points {} is not a level of '{}'. Levels: {}",
            fixture.expected_points,
            rubric.id,
            join_points(&levels_highest_first(rubric))
        ));
    }
    Ok((eval, rubric))
}

/// An assertion's id and its `type` as authored. Both are read from the serialized form, where
/// every assertion type carries them, so this needs no arm per type.
fn assertion_identity(assertion: &Assertion) -> (String, String) {
    let value = serde_json::to_value(assertion).unwrap_or_default();
    let field = |name: &str| value[name].as_str().unwrap_or_default().to_string();
    (field("id"), field("type"))
}
