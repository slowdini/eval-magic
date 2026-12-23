//! Harness descriptor files: the data half of a harness adapter.
//!
//! A descriptor is a TOML file carrying every declarative value a harness
//! adapter exposes (label, dirs, capability booleans, phrases, templates,
//! banner prose, the write-guard data block) plus references to *named
//! capabilities* — the code-backed features in [`super::capabilities`]
//! (transcript summary/denial readers, slug generation, shadow preflight).
//!
//! Loading is schema-gated: the TOML transcodes to JSON and must satisfy the
//! bundled `schema/harness-descriptor.schema.json`, then the cross-field
//! invariants in [`validate_descriptor`] — the load-time form of the old
//! cross-harness adapter tests, so user-supplied descriptor files inherit the
//! same checks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::validation::{SchemaName, ValidationError, validate_against_schema};

use super::capabilities::{ShadowPreflight, SlugCapability};
use super::harness::TokenUsageAggregation;

pub(crate) mod interaction;
pub mod layers;
pub use interaction::InteractionSection;
pub use transcript_section::TranscriptSection;
mod transcript_section;
mod validation;

/// The built-in harness descriptors, embedded like the schemas: a
/// `(source path, TOML text)` pair per harness, in registry order.
pub const EMBEDDED_DESCRIPTORS: [(&str, &str); 5] = [
    (
        "harnesses/antigravity.toml",
        include_str!("../../harnesses/antigravity.toml"),
    ),
    (
        "harnesses/claude-code.toml",
        include_str!("../../harnesses/claude-code.toml"),
    ),
    (
        "harnesses/cline.toml",
        include_str!("../../harnesses/cline.toml"),
    ),
    (
        "harnesses/codex.toml",
        include_str!("../../harnesses/codex.toml"),
    ),
    (
        "harnesses/opencode.toml",
        include_str!("../../harnesses/opencode.toml"),
    ),
];

/// A parsed, schema-checked, invariant-checked harness descriptor.
///
/// Field docs live in `schema/harness-descriptor.schema.json` (the schema gate
/// and this struct are kept honest against each other by
/// [`validate_against_schema`]'s deserialize step).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct HarnessDescriptor {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_project_skill_dirs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_dirs: Vec<String>,
    #[serde(default, skip_serializing_if = "RunSection::is_default")]
    pub run: RunSection,
    #[serde(default, skip_serializing_if = "ToolsSection::is_empty")]
    pub tools: ToolsSection,
    #[serde(default, skip_serializing_if = "StagingSection::is_unconfigured")]
    pub staging: StagingSection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills_block: Option<SkillsBlockSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<TranscriptSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guard: Option<GuardSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<ShadowSection>,
    #[serde(default, skip_serializing_if = "DispatchSection::is_empty")]
    pub dispatch: DispatchSection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation: Option<ConversationSection>,
    /// Native plan mode: the per-round arguments the `{mode_args}` slot takes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_mode: Option<PlanModeSection>,
    /// Questions and plan approvals in the middle of a session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interaction: Option<InteractionSection>,
}

impl HarnessDescriptor {
    pub(crate) fn observation_support(&self) -> super::observations::ObservationSupport {
        let mut support = self
            .transcript
            .as_ref()
            .map(TranscriptSection::observation_support)
            .unwrap_or_default();
        if self
            .plan_mode
            .as_ref()
            .and_then(|plan| plan.plan_file.as_ref())
            .is_none()
        {
            use crate::core::ObservationKind::{PlanDraft, PlanRevision};
            for kind in [PlanDraft, PlanRevision] {
                if support
                    .owners
                    .get(&kind)
                    .is_some_and(|owner| owner == "claude-stream-json")
                {
                    support.kinds.remove(&kind);
                }
            }
        }
        support.with_project_actions(&self.tools.vocabulary())
    }
}

/// Run-option capabilities. The `Default` mirrors the baseline every harness
/// gets without opting in: no guard, bootstrap/stage-name allowed unstaged.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct RunSection {
    #[serde(default)]
    pub supports_guard: bool,
    #[serde(default = "default_true")]
    pub supports_bootstrap_with_no_stage: bool,
    #[serde(default = "default_true")]
    pub supports_stage_name_with_no_stage: bool,
}

impl RunSection {
    /// True when every capability sits at its baseline default — the signal
    /// `harness show` uses to omit the section from authorable output.
    pub fn is_default(&self) -> bool {
        *self == RunSection::default()
    }
}

impl Default for RunSection {
    fn default() -> Self {
        RunSection {
            supports_guard: false,
            supports_bootstrap_with_no_stage: true,
            supports_stage_name_with_no_stage: true,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ToolsSection {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patch: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shell: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<String>,
}

impl ToolsSection {
    pub(crate) fn vocabulary(&self) -> super::ToolVocabulary {
        super::ToolVocabulary {
            write_tools: self.write.clone(),
            patch_tools: self.patch.clone(),
            shell_tools: self.shell.clone(),
            read_tools: self.read.clone(),
        }
    }

    /// True when no role declares any tool names.
    pub fn is_empty(&self) -> bool {
        self.write.is_empty()
            && self.patch.is_empty()
            && self.shell.is_empty()
            && self.read.is_empty()
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct StagingSection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug_capability: Option<SlugCapability>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage_name_pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage_name_max_len: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage_name_invalid_message: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub rewrites_frontmatter_name: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub advertises_staged_slug_name: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_phrase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unresolved_phrase: Option<String>,
}

impl StagingSection {
    /// True when any field departs from the defaults — the signal that the
    /// descriptor actually configures native staging.
    pub fn is_configured(&self) -> bool {
        !self.is_unconfigured()
    }

    fn is_unconfigured(&self) -> bool {
        self.slug_template.is_none()
            && self.slug_capability.is_none()
            && self.stage_name_pattern.is_none()
            && self.stage_name_max_len.is_none()
            && self.stage_name_invalid_message.is_none()
            && !self.rewrites_frontmatter_name
            && !self.advertises_staged_slug_name
            && self.surface_phrase.is_none()
            && self.unresolved_phrase.is_none()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SkillsBlockSection {
    pub header: String,
    pub item: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub footer: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModelSection {
    pub flag: String,
}

/// Which install mechanism the guard engine uses: `json-hooks` (the default)
/// merges a rendered hook entry into the harness's hook-config file (Claude
/// Code, Codex); `opencode-plugin` stages an embedded JS plugin whose
/// `tool.execute.before` hook blocks a tool call by throwing; `cline-plugin`
/// stages an embedded JS plugin *directory* whose `beforeTool` hook blocks by
/// returning `{skip: true, reason}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuardEngine {
    #[default]
    JsonHooks,
    OpencodePlugin,
    ClinePlugin,
}

impl GuardEngine {
    /// True at the default — `skip_serializing_if` keeps the discriminator
    /// out of authorable output for the engine every pre-#155 descriptor uses.
    fn is_default(&self) -> bool {
        *self == GuardEngine::default()
    }
}

/// The write-guard data block: everything the guard engine ([`super::guard`])
/// needs to arm the hook surface and render a deny verdict. Which fields apply
/// depends on `engine`: the JSON-hooks four (`hooks_file`, `matcher`,
/// `command_template`, `hook_entry`) are required for `json-hooks` and barred
/// for `opencode-plugin`, which declares `plugin_file` instead — the schema's
/// conditional-required gate plus load-time validation prove the shape, so the
/// engine unwraps with "proven at load". Embedded built-in descriptors only —
/// the guard fails open, so [`layers::check_user_layer_restrictions`] bars user
/// layers from declaring it.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GuardSection {
    /// Install mechanism; absent means `json-hooks`.
    #[serde(default, skip_serializing_if = "GuardEngine::is_default")]
    pub engine: GuardEngine,
    /// (json-hooks) Hook-config file the entry is merged into, `/`-separated
    /// relative to the staged env root (e.g. `.claude/settings.local.json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks_file: Option<String>,
    /// (json-hooks) Top-level object key under which event arrays (such as
    /// `PreToolUse`) are nested in `hooks_file`. Defaults to `"hooks"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks_key: Option<String>,
    /// (json-hooks) Tool-name matcher the hook registers for; also the source
    /// of the matcher⊆declared-tools invariant: every `|`-separated token
    /// (without its `^`/`$` anchors) is a `[tools]` write/patch/shell name, a
    /// `worktree_tools` entry, or a `mcp_tool_prefixes` entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    /// (json-hooks) Shell command the hook runs, with `{exe}` and `{marker}`
    /// placeholders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_template: Option<String>,
    /// (json-hooks) JSON template of the hook entry appended to the hook
    /// config's `hooks.PreToolUse` array, with `{matcher}` and `{command}`
    /// placeholders in its string values. Authored key order is serialized
    /// verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_entry: Option<String>,
    /// Names of this harness's tools that enter or create a linked working
    /// tree (`EnterWorktree`). The arbiter denies a call whose path argument is
    /// outside the allowed roots, the containment `git worktree add` gets, and
    /// allows a call with no path argument. With the json-hooks engine each
    /// entry must also be a `matcher` token, or the data would be inert.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worktree_tools: Vec<String>,
    /// Tool-name prefixes that mark an MCP tool on this harness (`mcp__`). The
    /// arbiter denies every tool whose name starts with one unless the eval's
    /// `guard.allow_tools` names it. With the json-hooks engine each entry
    /// must also be a `matcher` token.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_tool_prefixes: Vec<String>,
    /// (opencode-plugin) Plugin file staged from the embedded JS template
    /// (`{exe}`/`{marker}` substituted), `/`-separated relative to the staged
    /// env root (e.g. `.opencode/plugins/write-guard.js`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_file: Option<String>,
    /// JSON template of the deny verdict printed on stdout, with a `{reason}`
    /// placeholder. Authored key order is the harness's on-disk contract.
    pub verdict_template: String,
    /// Banner printed after `--guard` arms the hook.
    pub armed_message: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ShadowSection {
    pub preflight: ShadowPreflight,
    #[serde(default, skip_serializing_if = "is_false")]
    pub isolates_live_sources: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct DispatchSection {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guard_args: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_steps_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exec_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_subject: Option<InitialSubjectSection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judge_exec_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub responder_exec_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest_template: Option<String>,
}

/// An alternate command and stdin transport for the first subject round.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct InitialSubjectSection {
    pub stdin: InitialSubjectStdin,
    pub exec_template: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InitialSubjectStdin {
    Text,
    ClaudeStreamJson,
}

impl InitialSubjectStdin {
    pub(crate) fn delivery_label(encoding: Option<Self>) -> &'static str {
        match encoding {
            None => "file reference",
            Some(Self::Text) => "stdin (text)",
            Some(Self::ClaudeStreamJson) => "stdin (claude-stream-json)",
        }
    }
}

/// Native same-session continuation for scripted multi-turn evals.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ConversationSection {
    /// Command template for one follow-up turn. The driver fills
    /// `{session_arg}` and `{prompt_arg}` with shell-quoted values and the
    /// usual angle-bracket paths with task-local destinations.
    pub resume_exec_template: String,
    /// How token totals from resumed turns combine. `sum` is the default for
    /// per-turn reports; `last` selects the final cumulative report.
    #[serde(default, skip_serializing_if = "token_usage_aggregation_is_sum")]
    pub token_usage_aggregation: TokenUsageAggregation,
}

/// The harness's native plan mode, entered for the planning phase of a
/// `plan_mode` eval. `plan_args` and `act_args` fill the `{mode_args}` slot in
/// `dispatch.exec_template` and `conversation.resume_exec_template`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PlanModeSection {
    /// Arguments spliced at `{mode_args}` for every plan-phase round.
    pub plan_args: String,
    /// Arguments spliced at `{mode_args}` for every other dispatch: act-mode
    /// rounds, judges, responder consultations, and `harness lint --probe`.
    pub act_args: String,
    /// The file the harness writes its plan to, when it writes one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_file: Option<PlanFileSection>,
}

/// The plan file a harness writes in plan mode. Writes under `root` are allowed
/// by the write guard and the stray-write audit; a plan-phase round that wrote
/// one has presented its plan, and that write's `content_field` is the plan
/// artifact.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PlanFileSection {
    /// Directory the plan file lands in. A leading `~` means the home directory.
    pub root: String,
    /// The write tool's input field carrying the file contents.
    pub content_field: String,
}

impl PlanFileSection {
    /// [`Self::root`] with a leading `~` replaced by `home`.
    pub fn expanded_root(&self, home: &Path) -> PathBuf {
        match self.root.strip_prefix('~') {
            Some(rest) => home.join(rest.trim_start_matches('/')),
            None => PathBuf::from(&self.root),
        }
    }
}

fn token_usage_aggregation_is_sum(value: &TokenUsageAggregation) -> bool {
    *value == TokenUsageAggregation::Sum
}

impl DispatchSection {
    /// True when no dispatch field is set.
    pub fn is_empty(&self) -> bool {
        self.env.is_empty()
            && self.guard_args.is_none()
            && self.model_note.is_none()
            && self.next_steps_template.is_none()
            && self.exec_template.is_none()
            && self.initial_subject.is_none()
            && self.judge_exec_template.is_none()
            && self.responder_exec_template.is_none()
            && self.manifest_template.is_none()
    }
}

fn default_true() -> bool {
    true
}

/// `skip_serializing_if` helpers for boolean fields at their defaults.
fn is_false(value: &bool) -> bool {
    !*value
}

fn is_true(value: &bool) -> bool {
    *value
}

/// A descriptor that failed to load. Every variant carries the descriptor's
/// source path so the message is actionable on its own.
#[derive(Debug, thiserror::Error)]
pub enum DescriptorError {
    #[error("{path}: invalid TOML: {message}")]
    Toml { path: String, message: String },
    #[error(transparent)]
    Validation(#[from] ValidationError),
    #[error("{path}: {message}")]
    Invariant { path: String, message: String },
}

/// Parse, schema-check, and invariant-check one descriptor. `source` names the
/// descriptor in error messages (its file path).
pub fn load_descriptor(toml_src: &str, source: &str) -> Result<HarnessDescriptor, DescriptorError> {
    finalize_descriptor(&parse_descriptor_value(toml_src, source)?, source)
}

/// Parse one descriptor file's TOML into a JSON value and schema-check it.
/// This is the per-file gate every layered source passes individually — the
/// schema requires only `label`, so partial override files validate here too,
/// while unknown fields and bad capability names are still rejected with the
/// file's own path in the message.
pub fn parse_descriptor_value(
    toml_src: &str,
    source: &str,
) -> Result<serde_json::Value, DescriptorError> {
    let value: serde_json::Value = toml::from_str(toml_src).map_err(|e| DescriptorError::Toml {
        path: source.to_string(),
        message: e.to_string(),
    })?;
    let _: serde_json::Value =
        validate_against_schema(SchemaName::HarnessDescriptor, &value, source)?;
    Ok(value)
}

/// Merge `overlay` onto `base`, field by field: objects merge recursively per
/// key; scalars, arrays, and nulls replace wholesale. This is the layering
/// rule — a later descriptor file overrides individual fields of an earlier
/// one, never whole-file shadowing.
pub fn merge_descriptor_value(base: &mut serde_json::Value, overlay: serde_json::Value) {
    match (base, overlay) {
        (serde_json::Value::Object(base), serde_json::Value::Object(overlay)) => {
            for (key, value) in overlay {
                match base.get_mut(&key) {
                    Some(slot) if slot.is_object() && value.is_object() => {
                        merge_descriptor_value(slot, value);
                    }
                    _ => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (base, overlay) => *base = overlay,
    }
}

/// Deserialize and invariant-check a (possibly merged) descriptor value.
/// `provenance` names every contributing file (e.g. `base.toml (built-in) +
/// overlay.toml (project)`) so a post-merge violation is traceable.
pub fn finalize_descriptor(
    value: &serde_json::Value,
    provenance: &str,
) -> Result<HarnessDescriptor, DescriptorError> {
    let descriptor: HarnessDescriptor =
        validate_against_schema(SchemaName::HarnessDescriptor, value, provenance)?;
    validation::validate_descriptor(&descriptor, provenance)?;
    Ok(descriptor)
}

/// Substitute single-brace `{token}` placeholders in `template`.
///
/// Single left-to-right pass over the original template: substituted values
/// are never re-scanned, and unknown or unterminated tokens (shell text like
/// `${JOBS:-4}` or `-I{}`) pass through verbatim.
pub(crate) fn subst(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push('{');
            rest = after;
            continue;
        };
        match vars.iter().find(|(k, _)| *k == &after[..end]) {
            Some((_, value)) => {
                out.push_str(value);
                rest = &after[end + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The staged-slug shape used when a descriptor declares neither a template
/// nor a capability.
pub(crate) const DEFAULT_SLUG_TEMPLATE: &str = "{prefix}{skill_name}";

/// Render the staged slug for one `(iteration, condition, skill)` cell from
/// the descriptor's slug capability or template (or the default template).
pub(crate) fn render_staged_slug(
    staging: &StagingSection,
    prefix: &str,
    iteration: u32,
    condition: &str,
    skill_name: &str,
) -> String {
    if let Some(capability) = staging.slug_capability {
        return capability.staged_slug(prefix, skill_name);
    }
    let iteration = iteration.to_string();
    subst(
        staging
            .slug_template
            .as_deref()
            .unwrap_or(DEFAULT_SLUG_TEMPLATE),
        &[
            ("prefix", prefix),
            ("iteration", &iteration),
            ("condition", condition),
            ("skill_name", skill_name),
        ],
    )
}

/// Check `name` against the descriptor's declarative stage-name rules,
/// returning the rejection message on violation.
pub(crate) fn stage_name_error(
    staging: &StagingSection,
    regex: Option<&Regex>,
    name: &str,
) -> Option<String> {
    let len_ok = staging
        .stage_name_max_len
        .is_none_or(|max| name.len() <= max);
    let pattern_ok = regex.is_none_or(|r| r.is_match(name));
    if len_ok && pattern_ok {
        return None;
    }
    Some(match &staging.stage_name_invalid_message {
        Some(message) => subst(message, &[("name", name)]),
        None => format!("stage name \"{name}\" violates the descriptor's naming rules"),
    })
}

#[cfg(test)]
mod transcript_composition_tests;

#[cfg(test)]
mod tests;
