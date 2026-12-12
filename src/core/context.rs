//! `RunContext` detection.
//!
//! `clap` owns flag parsing, so `detect_run_context` takes already-parsed
//! values (a [`DetectInput`]) and performs the filesystem validation,
//! sibling-skill enumeration, and path defaulting that produce a
//! [`RunContext`].

use std::path::{Path, PathBuf};

use serde::Serialize;

/// The agent harness an eval runs against: a validated handle to an entry in
/// the descriptor registry. Constructible only through registry resolution, so
/// a held `Harness` always names a registered harness and adapter lookup never
/// fails. The registry-dependent behavior lives next to the registry in
/// `crate::adapters::harness`: `Harness::resolve` (the string-to-handle
/// gateway, resolving `--harness` after parsing), `Harness::known` (every
/// registered harness), `Default` (the registry's default harness), and
/// `Deserialize` (resolves artifact values, rejecting unknown names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Harness {
    name: &'static str,
}

impl Harness {
    /// Registry-only constructor: `name` must be a registry entry's label.
    pub(crate) const fn from_static_name(name: &'static str) -> Self {
        Harness { name }
    }

    /// The kebab-case identifier (`claude-code`, `codex`, `opencode`, …) — the
    /// `--harness` flag value and the `harness` value in artifacts.
    pub fn name(self) -> &'static str {
        self.name
    }
}

impl Serialize for Harness {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name)
    }
}

/// The resolved environment for a run: validated skill location, sibling skills,
/// workspace/stage roots, optional bootstrap file, and the target harness. Built
/// by [`detect_run_context`]; held in memory and never (de)serialized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunContext {
    pub skill_dir: PathBuf,
    /// The workspace namespace (`<workspace_root>/<skill_name>/iteration-N`). For a suite in a
    /// skill's own `evals/` this is that skill's name; for a standalone suite (`suite_name`) it
    /// is the suite's directory name plus a digest of its path, so it names the suite rather than
    /// any one of its skills.
    pub skill_name: String,
    /// The skill whose `evals/` holds the suite. With a standalone suite no skill does, and this
    /// is the skills directory itself: every reader that needs one skill handles `suite_name`
    /// first.
    pub skill_subdir: PathBuf,
    pub sibling_skill_names: Vec<String>,
    pub stage_siblings: bool,
    /// The suite directory: the one holding `evals.json` and every file the suite
    /// references by a relative path (overlays, setup and mutation sources, plans,
    /// calibration fixtures, the promoted `baseline/`). Every suite lookup reads it
    /// from here: `<skill_subdir>/evals`, or the `--evals-dir` given.
    pub evals_dir: PathBuf,
    /// The suite's own name when `--evals-dir` named a suite that belongs to no single skill (a
    /// plugin-level suite): its directory's name. Its `skill_name` is then the whole treatment
    /// roster, no member owns it, and reports and the promoted baseline name it. `None` for a
    /// skill's own `evals/`.
    pub suite_name: Option<String>,
    pub workspace_root: PathBuf,
    pub stage_root: PathBuf,
    pub bootstrap_path: Option<PathBuf>,
    pub harness: Harness,
    /// The absolutized `--harness-file` descriptor this invocation loaded, if
    /// any. Carried so generated follow-up commands can re-emit the flag
    /// (#294) and the iteration can record which descriptor it was prepared
    /// with.
    pub harness_file: Option<PathBuf>,
    /// Things the operator should know about how this context resolved. `core`
    /// never prints; `cli::run_context_with_bootstrap` owns the `⚠ ` prefix.
    pub warnings: Vec<String>,
}

/// Already-parsed flag values handed to [`detect_run_context`]. `clap` owns the
/// actual argv parsing, and `--harness` is resolved against the registry before
/// this struct is built (unknown names are rejected there); it carries the raw
/// values through to filesystem validation and defaulting.
#[derive(Debug, Clone, Default)]
pub struct DetectInput {
    pub skill_dir: Option<String>,
    pub skill: Option<String>,
    /// `--evals-dir`: a suite directory outside every skill. Needs `skill_dir` and excludes
    /// `skill`.
    pub evals_dir: Option<String>,
    pub bootstrap: Option<String>,
    pub workspace_dir: Option<String>,
    pub harness: Option<Harness>,
    /// The `--harness-file` this invocation loaded, already absolutized by the
    /// registry init layer; passed through to [`RunContext`] untouched.
    pub harness_file: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
}

/// A user-facing failure while detecting the run context. Display strings carry
/// the offending flag/path so the `error: <msg>` boundary in `main.rs` is
/// actionable.
#[derive(Debug, thiserror::Error)]
pub enum ContextError {
    #[error(
        "missing skill. Run from a skill directory containing SKILL.md, pass --skill <path-or-name>, or pass --skill-dir <dir> --skill <name>"
    )]
    MissingSkill,
    #[error("--skill-dir contains multiple skills; pass --skill <name>. Candidates: {0}")]
    AmbiguousSkillSelection(String),
    #[error("no skills found under --skill-dir: {0}")]
    NoSkillsInSkillDir(String),
    #[error("--skill-dir is not a directory: {0}")]
    SkillDirNotDirectory(String),
    #[error("skill not found: {0}")]
    SkillNotFound(String),
    #[error("--bootstrap file not found: {0}")]
    BootstrapNotFound(String),
    #[error("--evals-dir is not a directory: {0}")]
    EvalsDirNotDirectory(String),
    #[error(
        "--evals-dir needs --skill-dir: the suite's skill_name names skills, and --skill-dir is where they are"
    )]
    EvalsDirNeedsSkillDir,
    #[error(
        "--evals-dir and --skill are mutually exclusive: a suite given by --evals-dir belongs to no single skill, and its skill_name lists the treatment"
    )]
    EvalsDirWithSkill,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Absolutize a path (join onto `cwd` if relative) and resolve it to the one
/// spelling every path in a [`RunContext`] shares — see
/// [`crate::core::fs::real_path`]. Routing every path through here is what makes
/// that a property of the struct rather than of the one field someone remembered.
fn absolutize(cwd: &Path, p: &str) -> Result<PathBuf, ContextError> {
    let path = Path::new(p);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    Ok(crate::core::fs::real_path(&joined)?)
}

fn skill_name_from_dir(skill_subdir: &Path) -> Result<String, ContextError> {
    skill_subdir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .ok_or(ContextError::MissingSkill)
}

fn parent_dir(skill_subdir: &Path) -> PathBuf {
    skill_subdir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| skill_subdir.to_path_buf())
}

fn enumerate_skill_children(skill_dir: &Path) -> Result<Vec<String>, ContextError> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(skill_dir)? {
        let entry = entry?;
        let sub = entry.path();
        if !sub.is_dir() || !sub.join("SKILL.md").exists() {
            continue;
        }
        out.push(entry.file_name().to_string_lossy().into_owned());
    }
    out.sort();
    Ok(out)
}

/// Other dirs in `skill_dir` (excluding the skill-under-test) that contain a
/// `SKILL.md`. Sorted for deterministic output.
fn enumerate_siblings(skill_dir: &Path, skill_name: &str) -> Result<Vec<String>, ContextError> {
    Ok(enumerate_skill_children(skill_dir)?
        .into_iter()
        .filter(|name| name != skill_name)
        .collect())
}

fn infer_only_skill_name(skill_dir: &Path) -> Result<String, ContextError> {
    let skills = enumerate_skill_children(skill_dir)?;
    match skills.as_slice() {
        [only] => Ok(only.clone()),
        [] => Err(ContextError::NoSkillsInSkillDir(
            skill_dir.display().to_string(),
        )),
        _ => Err(ContextError::AmbiguousSkillSelection(skills.join(", "))),
    }
}

/// Directory name a derived eval home is namespaced by: the skill directory's
/// own name, plus a digest of its full path.
///
/// The name alone would collide — two repositories can each hold a `code-review`
/// — and colliding roots would interleave two skills' iterations under one tree,
/// where `--iteration N` could reach the wrong one. The digest alone would be
/// unreadable. Together they are recognizable and unambiguous.
fn workspace_slug(skill_dir: &Path) -> String {
    let raw = skill_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut name: String = raw
        .chars()
        .take(32)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if name.is_empty() {
        name.push_str("skills");
    }
    format!("{name}-{}", path_digest(skill_dir))
}

/// FNV-1a over `path`, as 8 hex characters.
///
/// Hand-rolled rather than `DefaultHasher`, which carries no stability guarantee
/// across Rust releases. This digest names a directory the operator re-types and
/// that every generated command embeds; a toolchain upgrade silently relocating
/// someone's workspace is the one failure it must not have.
fn path_digest(path: &Path) -> String {
    crate::core::fs::fnv1a_hex(path.to_string_lossy().as_bytes())[..8].to_string()
}

/// Resolve the eval home from explicit/environment inputs: `$EVAL_MAGIC_WORKSPACE_DIR`
/// as given (empty reads as unset), else `$XDG_DATA_HOME/eval-magic/<slug>`, else
/// `<home>/.local/share/eval-magic/<slug>`, else a temp-directory root.
///
/// The environment override is taken verbatim, exactly as `--workspace-dir` is:
/// someone who names a directory means that directory. Only the *derived*
/// default is namespaced, because only it has to serve every skill on the host.
pub fn workspace_root_from(
    env: Option<&str>,
    xdg_data_home: Option<&str>,
    home: Option<&Path>,
    skill_dir: &Path,
) -> PathBuf {
    if let Some(explicit) = env.filter(|value| !value.is_empty()) {
        return PathBuf::from(explicit);
    }
    let slug = workspace_slug(skill_dir);
    if let Some(xdg) = xdg_data_home.filter(|value| !value.is_empty()) {
        return Path::new(xdg).join("eval-magic").join(slug);
    }
    match home {
        Some(home) => home
            .join(".local")
            .join("share")
            .join("eval-magic")
            .join(slug),
        None => std::env::temp_dir().join("eval-magic").join(slug),
    }
}

/// [`workspace_root_from`] over the live environment.
pub fn default_workspace_root(skill_dir: &Path) -> PathBuf {
    workspace_root_from(
        std::env::var("EVAL_MAGIC_WORKSPACE_DIR").ok().as_deref(),
        std::env::var("XDG_DATA_HOME").ok().as_deref(),
        std::env::home_dir().as_deref(),
        skill_dir,
    )
}

/// The name of the pre-relocation eval home, and of the project-local descriptor
/// layer. The two are unrelated uses of one name; only the first has moved.
const LEGACY_WORKSPACE_DIR: &str = ".eval-magic";

/// Notice for an operator whose in-flight campaign lives at the old default.
///
/// Only a `<cwd>/.eval-magic` holding something other than `harnesses/` counts:
/// that subdirectory is the descriptor layer, which still belongs there.
fn legacy_workspace_notice(cwd: &Path, workspace_root: &Path) -> Option<String> {
    let legacy = cwd.join(LEGACY_WORKSPACE_DIR);
    // Nothing was left behind if the run is using that very directory.
    if workspace_root == legacy {
        return None;
    }
    let has_campaign = std::fs::read_dir(&legacy)
        .ok()?
        .filter_map(Result::ok)
        .any(|entry| entry.file_name() != std::ffi::OsStr::new("harnesses"));
    has_campaign.then(|| {
        format!(
            "a workspace from an earlier version exists at {}; artifacts now default to {}. \
             Pass --workspace-dir {} to continue the campaign already there.",
            legacy.display(),
            workspace_root.display(),
            legacy.display()
        )
    })
}

/// Validate the parsed flags against the filesystem and assemble a
/// [`RunContext`]: resolves either a seeded `--skill-dir` environment or a direct
/// single skill selected from `--skill <path-or-name>` / the current directory,
/// validates `SKILL.md`, an optional existing `--bootstrap`, and defaults the
/// workspace/stage roots from the current directory.
pub fn detect_run_context(mut input: DetectInput) -> Result<RunContext, ContextError> {
    let cwd = input.cwd.take().map_or_else(std::env::current_dir, Ok)?;
    // Every root below derives from this one path, so resolving the alias here
    // is what keeps a run's paths and an agent's paths comparable at all.
    let cwd = crate::core::fs::real_path(&cwd)?;
    if let Some(evals_dir) = input.evals_dir.take() {
        return detect_suite_context(&cwd, &evals_dir, input);
    }
    let (skill_dir, skill_name, skill_subdir, sibling_skill_names, stage_siblings) =
        match input.skill_dir {
            Some(skill_dir_raw) => {
                let skill_dir = absolutize(&cwd, &skill_dir_raw)?;
                if !skill_dir.is_dir() {
                    return Err(ContextError::SkillDirNotDirectory(
                        skill_dir.display().to_string(),
                    ));
                }
                let skill_name = match input.skill {
                    Some(skill) => skill,
                    None => infer_only_skill_name(&skill_dir)?,
                };
                let skill_subdir = skill_dir.join(&skill_name);
                let sibling_skill_names = enumerate_siblings(&skill_dir, &skill_name)?;
                (
                    skill_dir,
                    skill_name,
                    skill_subdir,
                    sibling_skill_names,
                    true,
                )
            }
            None => {
                let skill_subdir = match input.skill {
                    Some(skill_raw) => absolutize(&cwd, &skill_raw)?,
                    None if cwd.join("SKILL.md").exists() => cwd.clone(),
                    None => return Err(ContextError::MissingSkill),
                };
                let skill_name = skill_name_from_dir(&skill_subdir)?;
                let skill_dir = parent_dir(&skill_subdir);
                (skill_dir, skill_name, skill_subdir, Vec::new(), false)
            }
        };
    let skill_md = skill_subdir.join("SKILL.md");
    if !skill_md.exists() {
        return Err(ContextError::SkillNotFound(skill_md.display().to_string()));
    }

    let bootstrap_path = resolve_bootstrap(&cwd, input.bootstrap)?;
    let (workspace_root, warnings) = resolve_workspace_root(&cwd, input.workspace_dir, &skill_dir)?;
    let evals_dir = skill_subdir.join("evals");

    Ok(RunContext {
        skill_dir,
        skill_name,
        skill_subdir,
        sibling_skill_names,
        stage_siblings,
        evals_dir,
        suite_name: None,
        workspace_root,
        stage_root: cwd,
        bootstrap_path,
        harness: input.harness.unwrap_or_default(),
        harness_file: input.harness_file,
        warnings,
    })
}

/// [`detect_run_context`] for `--evals-dir`: a suite that lives in no skill's `evals/`.
///
/// `--skill-dir` supplies the skills and the suite's `skill_name` is the whole treatment, so no
/// skill is selected here and none needs to own the suite. The suite owns the workspace
/// namespace instead, named as [`workspace_slug`] names a skills directory: its directory name
/// plus a digest of its path, which keeps two suites called `plugin` apart and keeps a suite from
/// sharing a namespace with a skill of the same name.
fn detect_suite_context(
    cwd: &Path,
    evals_dir_raw: &str,
    input: DetectInput,
) -> Result<RunContext, ContextError> {
    if input.skill.is_some() {
        return Err(ContextError::EvalsDirWithSkill);
    }
    let skill_dir_raw = input
        .skill_dir
        .as_deref()
        .ok_or(ContextError::EvalsDirNeedsSkillDir)?;
    let skill_dir = absolutize(cwd, skill_dir_raw)?;
    if !skill_dir.is_dir() {
        return Err(ContextError::SkillDirNotDirectory(
            skill_dir.display().to_string(),
        ));
    }
    let evals_dir = absolutize(cwd, evals_dir_raw)?;
    if !evals_dir.is_dir() {
        return Err(ContextError::EvalsDirNotDirectory(
            evals_dir.display().to_string(),
        ));
    }
    let suite_name = skill_name_from_dir(&evals_dir)?;
    let bootstrap_path = resolve_bootstrap(cwd, input.bootstrap)?;
    let (workspace_root, warnings) = resolve_workspace_root(cwd, input.workspace_dir, &skill_dir)?;

    Ok(RunContext {
        skill_name: workspace_slug(&evals_dir),
        skill_subdir: skill_dir.clone(),
        sibling_skill_names: enumerate_skill_children(&skill_dir)?,
        stage_siblings: true,
        skill_dir,
        evals_dir,
        suite_name: Some(suite_name),
        workspace_root,
        stage_root: cwd.to_path_buf(),
        bootstrap_path,
        harness: input.harness.unwrap_or_default(),
        harness_file: input.harness_file,
        warnings,
    })
}

/// The `--bootstrap` file, absolutized, when one was given and exists.
fn resolve_bootstrap(cwd: &Path, raw: Option<String>) -> Result<Option<PathBuf>, ContextError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let resolved = absolutize(cwd, &raw)?;
    if !resolved.exists() {
        return Err(ContextError::BootstrapNotFound(
            resolved.display().to_string(),
        ));
    }
    Ok(Some(resolved))
}

/// The eval home and any notice about how it resolved.
///
/// The eval home derives from the skill directory, not the cwd: artifacts belong to the skill
/// under test, not to wherever the operator was standing.
fn resolve_workspace_root(
    cwd: &Path,
    workspace_dir: Option<String>,
    skill_dir: &Path,
) -> Result<(PathBuf, Vec<String>), ContextError> {
    Ok(match workspace_dir {
        Some(raw) => (absolutize(cwd, &raw)?, Vec::new()),
        None => {
            let root = absolutize(cwd, &default_workspace_root(skill_dir).to_string_lossy())?;
            let warnings = legacy_workspace_notice(cwd, &root)
                .map(|notice| vec![notice])
                .unwrap_or_default();
            (root, warnings)
        }
    })
}

impl RunContext {
    /// What reports call the suite: a standalone suite's own name, else the skill that owns it.
    pub fn suite_label(&self) -> &str {
        self.suite_name.as_deref().unwrap_or(&self.skill_name)
    }
}

#[cfg(test)]
mod tests;
