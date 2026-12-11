//! Core domain types.
//!
//! The serde-modeled artifacts every pipeline stage reads and writes. Struct
//! field order is the serialized key order, so changing it changes every
//! artifact on disk; keep it stable so artifacts diff cleanly across runs.
//! Types are honest and strict about what each artifact contains, but tolerate
//! unknown fields (no `deny_unknown_fields`) so older artifacts stay readable.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

// Preserve the established `core::types::*` artifact API while focused
// implementations live in sibling modules.
pub use super::grading::*;
pub use super::timing::{TimingRecord, TimingSource};
use serde_json::Value;

use crate::core::context::Harness;

/// Meta-assertion id reserved for the skill-invocation check.
pub const SKILL_INVOKED_META_ID: &str = "__skill_invoked";

/// Meta-assertion id reserved for the non-invocation check on `skill_should_trigger: false`
/// evals: it passes when the treatment run never used the skill.
pub const SKILL_NOT_INVOKED_META_ID: &str = "__skill_not_invoked";

/// A single assertion attached to an eval, tagged on `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Assertion {
    TranscriptCheck(AssertionTranscriptCheck),
    LlmJudge(AssertionLlmJudge),
    RubricJudge(AssertionRubricJudge),
    CommandCheck(AssertionCommandCheck),
    DiffScope(AssertionDiffScope),
    MutationCheck(AssertionMutationCheck),
}

impl Assertion {
    /// The authored `weight`: `None` when unset, and always `None` for `rubric_judge`,
    /// which is scored on its own endpoint.
    pub fn weight(&self) -> Option<f64> {
        match self {
            Self::TranscriptCheck(assertion) => assertion.weight,
            Self::LlmJudge(assertion) => assertion.weight,
            Self::RubricJudge(_) => None,
            Self::CommandCheck(assertion) => assertion.weight,
            Self::DiffScope(assertion) => assertion.weight,
            Self::MutationCheck(assertion) => assertion.weight,
        }
    }

    /// Whether this authored assertion counts toward the pass rate. A `rubric_judge` never does,
    /// and a weight of 0 records the result without counting it. An unset weight defaults to 1.
    /// This is the authored-assertion counterpart of `counts_toward_pass_rate` on graded results
    /// in `src/core/grading.rs`; both default an unset weight to 1.
    pub fn counts_toward_pass_rate(&self) -> bool {
        !matches!(self, Self::RubricJudge(_)) && self.weight().unwrap_or(1.0) > 0.0
    }
}

/// A check evaluated against the run transcript (substring/pattern match).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssertionTranscriptCheck {
    pub id: String,
    pub check: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub must_precede: Option<MustPrecede>,
    /// Whether the evidence must be found (`present`, the default) or must not
    /// be (`absent`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<TranscriptExpectation>,
    /// Requires the match at or after the last write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub must_follow: Option<MustFollow>,
    /// Regex over the path a write targets; narrows `first_write` and `last_write`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_pattern: Option<String>,
    /// How much this result counts toward `pass_rate`; absent means 1, and 0 records the result
    /// without counting it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
}

/// Whether a `transcript_check` passes when its evidence is found or when it
/// is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptExpectation {
    Present,
    Absent,
}

/// An assertion graded by an LLM judge against a rubric.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssertionLlmJudge {
    pub id: String,
    pub rubric: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Independent judge verdicts requested for this assertion. Absence resolves
    /// through the run-level default and ultimately to one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub samples: Option<u32>,
    /// How much this result counts toward `pass_rate`; absent means 1, and 0 records the result
    /// without counting it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
}

/// An assertion an LLM judge scores by choosing one point level of its own
/// rubric, instead of returning pass/fail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssertionRubricJudge {
    pub id: String,
    /// What the judge assesses, such as "Does the review rank defects by impact?".
    pub question: String,
    /// The levels the judge chooses between. Validation requires at least two
    /// with distinct `points`; authored order is preserved.
    pub levels: Vec<RubricLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Independent judge verdicts requested for this assertion. Absence resolves
    /// through the run-level default and ultimately to one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub samples: Option<u32>,
}

/// One scoring level of a `rubric_judge` assertion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RubricLevel {
    pub points: u32,
    pub criteria: String,
}

impl AssertionRubricJudge {
    /// The lowest and highest points any level awards.
    pub fn point_range(&self) -> (u32, u32) {
        let points = self.levels.iter().map(|level| level.points);
        (points.clone().min().unwrap_or(0), points.max().unwrap_or(0))
    }

    /// Whether `points` is exactly one of the authored levels.
    pub fn has_level(&self, points: u32) -> bool {
        self.levels.iter().any(|level| level.points == points)
    }

    /// The question and its levels, highest first, as one judge-facing text.
    /// This is also what a cached verdict is compared against, so editing any
    /// level's points or criteria marks that verdict stale.
    pub fn rendered_rubric(&self) -> String {
        let mut levels: Vec<&RubricLevel> = self.levels.iter().collect();
        levels.sort_by_key(|level| std::cmp::Reverse(level.points));
        let mut out = format!("{}\n\nScore levels (choose exactly one):", self.question);
        for level in levels {
            let unit = if level.points == 1 { "point" } else { "points" };
            out.push_str(&format!("\n- {} {unit}: {}", level.points, level.criteria));
        }
        out
    }
}

/// A runner-owned command assertion evaluated against the final task environment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssertionCommandCheck {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_files: Option<Vec<String>>,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matrix: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub expect_exit_code: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect_stdout: Option<String>,
    /// Longest the command may run, in seconds, per run (so per matrix cell). Absent means 1800.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    /// An exit code that means "could not run" rather than "failed", for a command that checks
    /// its own dependencies. Must differ from `expect_exit_code`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unverifiable_exit_code: Option<i32>,
    /// How much this result counts toward `pass_rate`; absent means 1, and 0 records the result
    /// without counting it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
}

/// The longest a runner-owned check command may run when it sets no `timeout_seconds`, in
/// seconds. Matches the default of `dispatch --timeout`.
pub const DEFAULT_CHECK_TIMEOUT_SECONDS: u64 = 1800;

/// A deliberate bug or known-good version that a `mutation_check` swaps into the task environment
/// before it runs its command. A change takes one of two forms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MutationChange {
    /// Overwrite files in the environment with files from the skill's `evals/` directory:
    /// destination (relative to the environment root) to source (relative to `evals/`).
    Replace { replace: BTreeMap<String, String> },
    /// Apply a unified diff, written the way `git diff` writes it, at the environment root. The
    /// path is relative to the skill's `evals/` directory.
    Patch { patch: String },
}

/// A runner-owned assertion that plants a bug and expects the project's tests to notice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssertionMutationCheck {
    pub id: String,
    pub command: String,
    pub mutant: MutationChange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<MutationChange>,
    /// Longest each command run may take, in seconds. Absent means 1800.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    /// How much this result counts toward `pass_rate`; absent means 1, and 0 records the result
    /// without counting it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
}

/// A deterministic threshold over the diff scope of the final task environment
/// and of any worktree or branch the run moved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssertionDiffScope {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_files_touched: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_lines_changed: Option<u64>,
    /// Glob patterns, relative to the task environment root; every changed
    /// path must match at least one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_paths: Option<Vec<String>>,
    /// Glob patterns, relative to the task environment root; no changed path
    /// may match any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forbidden_paths: Option<Vec<String>>,
    /// How much this result counts toward `pass_rate`; absent means 1, and 0 records the result
    /// without counting it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
}

fn is_zero(value: &i32) -> bool {
    *value == 0
}

/// Ordering constraint for a transcript check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MustPrecede {
    CompletionClaim,
    FirstWrite,
    Any,
}

/// Lower ordering bound for a transcript check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MustFollow {
    LastWrite,
}

/// How an eval's `files` overlay is recorded in its task repository's history.
///
/// The overlay becomes one commit under this message, author and date; the
/// runner's own files are committed separately beneath it. See
/// `eval-magic docs codebase`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesCommit {
    pub message: String,
    /// `Name <email>`, as `git commit --author` spells it. Both the author and
    /// the committer of the overlay commit.
    pub author: String,
    /// RFC 3339 with whole seconds. Both the author and committer date of
    /// the overlay commit and of the framework commit beneath it.
    pub date: String,
}

impl FilesCommit {
    /// `(name, email)` from [`Self::author`], or `None` when it is not
    /// `Name <email>`: a blank name, a blank or whitespace-bearing email,
    /// an email without `@`, or `<`, `>`, newline or NUL where they cannot be.
    pub fn identity(&self) -> Option<(&str, &str)> {
        let (untrimmed, rest) = self.author.split_once('<')?;
        let email = rest.strip_suffix('>')?;
        let name = untrimmed.trim();
        let bad = |text: &str| text.contains(['<', '>', '\n', '\0']);
        // Checked before trimming: `trim` would otherwise swallow a newline at
        // the edge of the name.
        let valid = !name.is_empty()
            && !bad(untrimmed)
            && email.contains('@')
            && !bad(email)
            && !email.contains(char::is_whitespace);
        valid.then_some((name, email))
    }
}

/// One eval case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Eval {
    pub id: String,
    pub prompt: String,
    pub expected_output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<String>>,
    /// Optional source base under `<skill>/evals/`. Overlay destinations remain
    /// the task-relative paths declared in [`Self::files`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assertions: Option<Vec<Assertion>>,
    /// Whether the skill-under-test is expected to fire on this eval. Defaults to
    /// true; set false for negative evals where not invoking the skill is correct.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_should_trigger: Option<bool>,
    /// Runs per condition for this eval; overrides the `--runs` flag. Defaults
    /// to the flag's value (1 unless raised).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs: Option<u32>,
    /// Ordered scripted user follow-ups. Absence preserves one-shot dispatch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turns: Option<Vec<ScriptedTurn>>,
    /// Codebase this eval's task environment is built from, overriding the
    /// config-level default. Appended last so an eval that declares none
    /// serializes exactly as it did before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codebase: Option<CodebaseSource>,
    /// Derives each follow-up from what the agent just said, instead of
    /// scripting them. Mutually exclusive with [`Self::turns`]; absence of both
    /// preserves one-shot dispatch. Appended last so an eval that declares none
    /// serializes exactly as it did before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub responder: Option<ResponderPolicy>,
    /// Shell-command policy for this eval. When present it replaces the
    /// config-level policy rather than extending it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<GuardPolicyConfig>,
    /// Whether the session starts in the harness's native plan mode, and what
    /// happens once the plan is presented. Appended last so an eval that
    /// declares none serializes exactly as it did before the field existed.
    #[serde(default, skip_serializing_if = "PlanMode::is_off")]
    pub plan_mode: PlanMode,
    /// A plan written before the run, named as a path beneath `<skill>/evals/`
    /// (under [`Self::files_root`] when one is set). Its text is spliced into
    /// the dispatch prompt as an already-approved plan and the session runs in
    /// act mode, so this needs no plan-mode capability from the harness.
    /// Mutually exclusive with [`Self::plan_mode`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_source: Option<String>,
    /// Records the [`Self::files`] overlay as its own commit under this identity
    /// instead of folding it into the `eval-magic task baseline` commit. Requires
    /// `files`. Appended last so an eval that declares none serializes exactly as
    /// it did before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_commit: Option<FilesCommit>,
    /// A command `run` executes once in each of this eval's task environments
    /// before dispatch. Replaces the config-level default;
    /// `resolve_request` injects the effective value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_check: Option<EnvCommand>,
    /// A command `run` executes once in each of this eval's task environments,
    /// before any `baseline_check`, to prepare the project (for example install
    /// dependencies). Replaces the config-level default; `resolve_request`
    /// injects the effective value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<EnvCommand>,
    /// The git state this eval's task environments start in: a named branch and files left
    /// uncommitted. Per eval only; it is never injected from the config.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting_state: Option<StartingState>,
}

/// The git state an eval's environments start in, applied after the baseline commit and any
/// `setup`. See `eval-magic docs codebase`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartingState {
    /// A new branch, created at the baseline `HEAD`, that the agent starts on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Destination paths, relative to the environment root, copied in after the branch switch
    /// and left uncommitted. Sources resolve as `files` do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncommitted_files: Option<Vec<String>>,
}

/// What an eval's `plan_mode` declaration asks for.
///
/// Tri-state on the wire, but only one spelling is new. `false` and an absent
/// key are [`Self::Off`]; `true` is [`Self::PlanThenAct`] and serializes back as
/// `true`, so every evals.json and dispatch.json written before this existed
/// round-trips byte-identically. `"plan_only"` is the addition: the plan is the
/// deliverable and the session ends once it is presented.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PlanMode {
    /// Not a plan-mode eval: the session opens in act mode.
    #[default]
    Off,
    /// Plan, approve, then implement in the same session.
    PlanThenAct,
    /// Plan and stop. `outputs/plan.md` is the run's output.
    PlanOnly,
}

impl PlanMode {
    /// Whether the opening round is dispatched with the harness's plan
    /// arguments. True for both plan-mode shapes.
    pub fn starts_in_plan_mode(self) -> bool {
        !self.is_off()
    }

    /// Whether the runner approves the presented plan and resumes the session
    /// in act mode. False for a plan-only eval, which stops at the plan.
    pub fn implements_the_plan(self) -> bool {
        matches!(self, Self::PlanThenAct)
    }

    /// Whether the eval declares no plan mode. The `skip_serializing_if`
    /// predicate that keeps the key off a non-plan-mode eval.
    pub fn is_off(&self) -> bool {
        matches!(self, Self::Off)
    }
}

impl Serialize for PlanMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Off => serializer.serialize_bool(false),
            Self::PlanThenAct => serializer.serialize_bool(true),
            Self::PlanOnly => serializer.serialize_str("plan_only"),
        }
    }
}

impl<'de> Deserialize<'de> for PlanMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Untagged rather than hand-rolled visitor: the accepted shapes are a
        // bool and two strings, and the error below is clearer than serde's
        // "data did not match any variant" for a misspelled shape.
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Declared {
            Shorthand(bool),
            Named(String),
        }
        match Declared::deserialize(deserializer)? {
            Declared::Shorthand(false) => Ok(Self::Off),
            Declared::Shorthand(true) => Ok(Self::PlanThenAct),
            Declared::Named(name) => match name.as_str() {
                "plan_then_act" => Ok(Self::PlanThenAct),
                "plan_only" => Ok(Self::PlanOnly),
                other => Err(serde::de::Error::custom(format!(
                    "unknown plan_mode {other:?}: expected true, false, \"plan_then_act\", or \"plan_only\""
                ))),
            },
        }
    }
}

/// Authored shell-command allowances for a guarded eval run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardPolicyConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_commands: Vec<String>,
}

/// A shell command `run` executes once in each task environment before dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvCommand {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
}

impl EnvCommand {
    /// Seconds before an undeclared `timeout_seconds` kills the command.
    pub const DEFAULT_TIMEOUT_SECONDS: u64 = 600;

    /// How long the command may run before it and its children are killed.
    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.timeout_seconds
                .unwrap_or(Self::DEFAULT_TIMEOUT_SECONDS),
        )
    }
}

/// One scripted user follow-up delivered after an assistant response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptedTurn {
    pub prompt: String,
    pub deliver_when: DeliverWhen,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_response_matches: Option<String>,
}

/// Gate controlling whether a scripted user follow-up is delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliverWhen {
    Always,
    AgentAsks,
}

/// How the runner answers the agent when an eval has no scripted script to
/// follow: the alternative to [`ScriptedTurn`], not a layer on top of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponderPolicy {
    #[serde(rename = "type")]
    pub kind: ResponderKind,
    /// Maximum follow-up turns the responder may synthesize. The opening prompt
    /// is not one of them, so this counts exactly what `delivered_followups`
    /// counts. `None` takes [`DEFAULT_RESPONDER_MAX_TURNS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
}

/// The bound a responder eval gets when it declares none: high enough that a
/// real clarifying exchange is not cut short, low enough that an agent stuck in
/// a question loop cannot burn a campaign.
pub const DEFAULT_RESPONDER_MAX_TURNS: u32 = 8;

impl ResponderPolicy {
    /// The bound this policy actually runs under.
    pub fn max_turns(&self) -> u32 {
        self.max_turns.unwrap_or(DEFAULT_RESPONDER_MAX_TURNS)
    }
}

/// Where a task environment's contents come from: a Git repository at an
/// explicit ref, or a directory on this host.
///
/// Untagged because the config spells the two apart by their keys (`url`+`ref`
/// versus `path`) rather than by a discriminator. `evals.schema.json` rejects
/// the ambiguous shapes before serde ever sees them, so the poor error messages
/// untagged enums produce on their own never reach a user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CodebaseSource {
    Git {
        url: String,
        /// Required: the runner records the *resolved* SHA, so an eval that
        /// tracked a moving branch could not be re-run against what it measured.
        #[serde(rename = "ref")]
        reference: String,
        #[serde(default)]
        exclude_skill_sources: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ignore_files: Option<Vec<String>>,
    },
    Path {
        path: String,
        #[serde(default)]
        exclude_skill_sources: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ignore_files: Option<Vec<String>>,
    },
}

impl CodebaseSource {
    pub fn exclude_skill_sources(&self) -> bool {
        match self {
            Self::Git {
                exclude_skill_sources,
                ..
            }
            | Self::Path {
                exclude_skill_sources,
                ..
            } => *exclude_skill_sources,
        }
    }

    /// The ignore files `run` writes its framework block into, as declared.
    ///
    /// `None` leaves detection in charge; `Some` replaces it outright, and an
    /// empty slice is the opt-out. See [`crate::workspace::tool_ignore`].
    pub fn ignore_files(&self) -> Option<&[String]> {
        match self {
            Self::Git { ignore_files, .. } | Self::Path { ignore_files, .. } => {
                ignore_files.as_deref()
            }
        }
    }
}

/// Whether a source came from a repository URL or a directory on this host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Git,
    Path,
}

/// A resolved source, as every provenance artifact records it. The codebase a
/// task environment is built from and the skill under test are both recorded
/// through this one shape, so a reader learns them the same way.
///
/// The declared ref is not enough to identify what a run measured — a branch
/// moves — so [`Self::revision`] is the field a report is read against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRecord {
    pub kind: SourceKind,
    /// The url or path exactly as declared, so a reader can find it in the config.
    pub source: String,
    /// Where a path source resolved to on the host that ran it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// The commit the run actually ran against. Absent only for a directory
    /// that carried no history to name one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// The source repository's `origin`. For a host-local path this is the only
    /// handle another reader can resolve: `origin_url` + `revision` names the
    /// same tree anywhere, where `source` names it only here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_url: Option<String>,
    pub branch: String,
    /// Set when the source cannot be resolved off the host that ran it, so a
    /// published claim citing it is not reproducible from the config alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host_local: bool,
    /// Set when the copy this record describes carries uncommitted work from its
    /// source, so [`Self::revision`] alone does not name what ran. A codebase is
    /// checked out at a commit and is never dirty; a skill is copied as it sits
    /// on disk, which is the point of it, and can be.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dirty: bool,
}

/// The resolved skill under test, plus the sibling skills staged alongside it.
///
/// The roster is recorded here rather than rescanned per environment: it is a
/// property of the resolution, and a later scan of the live tree could disagree
/// with what the run actually staged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSource {
    #[serde(flatten)]
    pub source: SourceRecord,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub siblings: Vec<String>,
    /// Eval owner and complete treatment provenance for the multi-skill form.
    /// Absent for scalar legacy records, whose flattened source remains the
    /// authoritative single-skill record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eval_owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<SkillSourceEntry>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSourceEntry {
    pub name: String,
    #[serde(flatten)]
    pub source: SourceRecord,
}

/// One resolved codebase plus the evals built from it. `conditions.json` and
/// `benchmark.json` carry a list of these; a `run.json` carries the bare
/// [`CodebaseRecord`], having exactly one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodebaseRecord {
    #[serde(flatten)]
    pub source: SourceRecord,
    #[serde(default)]
    pub exclude_skill_sources: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodebaseUse {
    #[serde(flatten)]
    pub codebase: CodebaseRecord,
    pub evals: Vec<String>,
}

/// One skill name or an ordered set of coordinated skills under test.
///
/// The scalar form remains the wire representation for existing evals. The
/// list form is deliberately ordered: artifacts, prompts, and per-skill grading
/// use the authored order so readers can join those surfaces without sorting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SkillNames {
    One(String),
    Many(Vec<String>),
}

impl SkillNames {
    pub fn as_slice(&self) -> &[String] {
        match self {
            Self::One(name) => std::slice::from_ref(name),
            Self::Many(names) => names,
        }
    }

    pub fn is_multi(&self) -> bool {
        matches!(self, Self::Many(_))
    }
}

impl std::fmt::Display for SkillNames {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::One(name) => formatter.write_str(name),
            Self::Many(names) => formatter.write_str(&names.join(", ")),
        }
    }
}

impl PartialEq<&str> for SkillNames {
    fn eq(&self, other: &&str) -> bool {
        matches!(self, Self::One(name) if name == other)
    }
}

/// The parsed `evals.json` for one skill or coordinated skill set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalsConfig {
    pub skill_name: SkillNames,
    /// Default codebase for every eval in this config; a per-eval `codebase`
    /// overrides it. Mirrors how `runs` defaults and is overridden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codebase: Option<CodebaseSource>,
    pub evals: Vec<Eval>,
    /// Default shell-command policy for evals that do not replace it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<GuardPolicyConfig>,
    /// Default environment check for evals that do not replace it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_check: Option<EnvCommand>,
    /// Default environment setup for evals that do not replace it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<EnvCommand>,
}

impl EvalsConfig {
    pub fn skill_names(&self) -> &[String] {
        self.skill_name.as_slice()
    }

    /// Return the authored policy effective for `eval`. A per-eval block is a
    /// complete replacement, including when it is empty.
    pub fn guard_for<'a>(&'a self, eval: &'a Eval) -> Option<&'a GuardPolicyConfig> {
        eval.guard.as_ref().or(self.guard.as_ref())
    }

    /// Return the environment check effective for `eval`. A per-eval value
    /// replaces the config default completely.
    pub fn baseline_check_for<'a>(&'a self, eval: &'a Eval) -> Option<&'a EnvCommand> {
        eval.baseline_check
            .as_ref()
            .or(self.baseline_check.as_ref())
    }

    /// Return the environment setup effective for `eval`. A per-eval value
    /// replaces the config default completely.
    pub fn setup_for<'a>(&'a self, eval: &'a Eval) -> Option<&'a EnvCommand> {
        eval.setup.as_ref().or(self.setup.as_ref())
    }
}

/// A skill staged and discoverable for an eval — its natural name, on-disk
/// `SKILL.md` path, and frontmatter description.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailableSkill {
    pub name: String,
    pub path: String,
    pub description: String,
}

/// One member of the treatment roster in a condition, dispatch task, or run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConditionSkill {
    pub name: String,
    pub skill_path: String,
    pub staged_skill_slug: Option<String>,
    /// Exact task-environment path to the staged `SKILL.md`. Absent in
    /// conditions-level and historical records, where no single task env owns
    /// the roster yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_skill_path: Option<String>,
}

/// One condition in a comparison run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConditionEntry {
    pub name: String,
    /// Opaque key that names this condition on disk: in task-environment directory names now, and
    /// in cell directory names later. Deterministic (`core::layout::blind_key`), not secret. This
    /// field is the operator's map from a directory name back to the condition.
    pub blind_key: String,
    pub skill_path: Option<String>,
    /// Optional and nullable: absent (omitted), explicit `null`, or a slug.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_key"
    )]
    pub staged_skill_slug: Option<Option<String>>,
    /// Present for list-authored evals, including an empty list in the control
    /// arm. Absent for scalar artifacts so their established shape is stable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<ConditionSkill>>,
}

/// Tri-state field deserializer: a present key — even an explicit `null` —
/// becomes `Some(inner)`, while a missing key falls back to `None` via
/// `default`. The stock `Option<Option<T>>` impl collapses `null` to the outer
/// `None`, which would drop the key on re-serialization and break artifact
/// round-trips.
fn deserialize_present_key<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

/// The conditions manifest written for a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConditionsRecord {
    pub mode: Mode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline: Option<String>,
    pub conditions: Vec<ConditionEntry>,
    pub timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<Harness>,
    /// Per-run nonce; namespaces dispatch descriptions so they stay unique across
    /// iterations of the same skill.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_nonce: Option<String>,
    /// The `--runs` value the iteration was built with (provenance; per-eval
    /// `runs` overrides may raise or lower individual cells).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs: Option<u32>,
    /// Operator-declared agent model (provenance; the runner never dispatches
    /// the agent itself, so it cannot observe this).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_model: Option<String>,
    /// Resolved descriptor defaults plus run-level overrides applied only to
    /// eval-agent dispatches.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_env: BTreeMap<String, String>,
    /// Operator-declared judge model (provenance, like `agent_model`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judge_model: Option<String>,
    /// Non-default judge verdict count selected for authored judge assertions.
    /// Absence means one for compatibility with older iterations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge_samples: Option<u32>,
    /// Operator-declared responder model (provenance, like `agent_model`). A
    /// responder eval puts a third model in the attribution picture, so a
    /// report that names the agent and the judge has to name this one too.
    /// Appended last so a record written before it existed still round-trips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub responder_model: Option<String>,
    /// Operator-declared provenance label, surfaced in `BASELINE.md` on promote.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Codebases the iteration's environments were built from. Empty only when
    /// reading a historical iteration that predates codebase provenance.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub codebases: Vec<CodebaseUse>,
    /// The skill under test, as the run resolved and copied it. Appended last,
    /// and omitted when absent, so a record written before skills were sourced
    /// still round-trips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_source: Option<SkillSource>,
    /// The `--harness-file` descriptor the iteration was prepared with
    /// (absolute, wire-format path). With `harness_descriptor_digest`, this
    /// lets a later stage detect a follow-up invocation that resolves a
    /// different descriptor than the run was prepared with (#294).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_file: Option<String>,
    /// FNV-1a hex of the fully-resolved harness descriptor's canonical JSON at
    /// prep time. Absent in records written before descriptor provenance
    /// existed, which read as "nothing to compare against".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_descriptor_digest: Option<String>,
    /// Whether the run preflight resolved the write guard to armed. Absent in
    /// historical records, where the effective state is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_armed: Option<bool>,
    /// Whether the run used `--neutral-prompt`. Omitted when false, so a record written without the
    /// flag (or before it existed) reads as framed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub neutral_prompt: bool,
    /// Descriptor digests the operator accepted with `--accept-harness-drift` after a deliberate
    /// edit mid-iteration. A digest listed here no longer raises the drift warning. Omitted when
    /// empty, so a record written before this field existed round-trips unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub harness_descriptor_acknowledged: Vec<String>,
}

/// Comparison mode for a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    NewSkill,
    Revision,
}

/// One tool call captured from a run transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInvocation {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
    // `ordinal` is serialized before `result`: the adapters construct each
    // invocation without a result and attach it when the matching tool_result
    // arrives, so artifacts list the call before its outcome.
    pub ordinal: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

/// A single subagent run — the artifact bridging dispatch to grading.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    pub eval_id: String,
    pub condition: String,
    pub skill_path: Option<String>,
    /// Exact task-environment path to the staged scalar skill. Absent for
    /// unstaged/control runs and historical records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_skill_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<ConditionSkill>>,
    pub prompt: String,
    pub files: Vec<String>,
    pub final_message: String,
    pub tool_invocations: Vec<ToolInvocation>,
    pub total_tokens: Option<i64>,
    pub duration_ms: Option<i64>,
    /// 1-based run index within a multi-run cell; absent for single-run cells.
    /// Appended last so legacy single-run records serialize byte-identically.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_index: Option<u32>,
    /// Ordered multi-turn evidence and scripted-delivery outcome. Absent for
    /// legacy one-shot runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation: Option<ConversationRecord>,
    /// The codebase this run's environment was built from. Grading reads
    /// `run.json` and nothing else, so a result can only be tied to a tree if
    /// the record names one. Appended last, and omitted when absent, so a
    /// historical records that predate codebase provenance still deserialize.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codebase: Option<CodebaseRecord>,
    /// The skill under test this run staged. Grading reads `run.json` and nothing
    /// else, so a result can only be tied to a skill revision if the record names
    /// one. Appended last, and omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_source: Option<SkillSource>,
}

/// Which of a harness's two session modes a round runs in: the read-only
/// planning mode a `plan_mode` eval starts in, or the act mode every other
/// round uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    Plan,
    Act,
}

/// Which kind of process a harness command is spawned for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchRole {
    /// An eval agent under test.
    Agent,
    /// A judge scoring one assertion.
    Judge,
    /// The responder simulating the person who asked for the work.
    Responder,
}

impl DispatchRole {
    /// The lowercase name used in warnings and documentation: `agent`, `judge`, `responder`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Judge => "judge",
            Self::Responder => "responder",
        }
    }
}

/// The completed outcome of one dispatched task's conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConversationRecord {
    pub status: ConversationStatus,
    pub delivered_followups: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<ConversationStopReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_before_followup: Option<u32>,
    /// The round the dispatch was killed in, when it outran its deadline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timed_out_in_round: Option<u32>,
    /// Monotonic wall time spent inside the eval-agent harness subprocesses,
    /// summed across the initial dispatch and every resumed round. Runner
    /// bookkeeping and responder/judge subprocesses are outside this measure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    pub events: Vec<ConversationEvent>,
    /// How the responder ended the conversation, when it was the responder that
    /// ended it. Absent for a scripted or one-shot task, for a timeout, and for
    /// `max_turns_reached` — the bound is the runner's decision, not a verdict.
    /// Appended last so a record written before it existed still round-trips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub responder_outcome: Option<ResponderOutcome>,
    /// How a plan-mode session moved from planning to implementation. Absent
    /// unless the eval declared `plan_mode` and a plan was approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanRecord>,
}

/// How a plan-mode session moved from planning to implementation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanRecord {
    /// The plan-phase round whose output was taken as the plan.
    pub presented_in_round: u32,
    /// The round the runner's fixed approval opened in act mode. Absent on a
    /// plan-only run, which presents its plan and stops without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_in_round: Option<u32>,
    pub signal: PlanSignal,
    /// Where the plan text was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<String>,
}

/// What marked a plan as presented. Tried in this order: a native plan file is
/// the most specific evidence, a responder's judgement the next, and the
/// planning round's final message the fallback that always exists — the
/// dispatch prompt tells a planning agent to close its turn with the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanSignal {
    /// The harness wrote its plan file, as declared by `[plan_mode.plan_file]`.
    PlanFile,
    /// The responder judged the agent finished planning.
    Responder,
    /// Neither of the above was available, so the planning round's final
    /// message was taken as the plan.
    FinalMessage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationStatus {
    Completed,
    /// Halted at a scripted gate — a normal, recorded result.
    Stopped,
    /// Killed at its deadline. Recorded rather than lost, so the campaign shows
    /// what hung instead of silently missing a cell.
    TimedOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationStopReason {
    AgentDidNotAsk,
    AgentResponseMismatch,
    /// The responder did not produce a usable reply — it declined, its dispatch
    /// failed, or what it wrote failed validation. The specific cause is on the
    /// record's [`ResponderOutcome`]. One reason covers all of them because the
    /// outcome is the same: the run ended mid-task rather than being handed a
    /// reply nobody vouched for.
    ResponderCannotAnswer,
    /// The agent was still asking when the responder's `max_turns` bound was
    /// reached. A bounded conversation, not a failed one.
    MaxTurnsReached,
    /// A plan-mode session ended its planning phase without presenting a plan
    /// the runner could approve. Retained for reading artifacts written before
    /// the planning round's final message became the last plan signal: a
    /// planning phase now always has a plan to record, so nothing produces this.
    PlanNotPresented,
}

/// One globally ordered event across every delivered conversation round.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConversationEvent {
    UserMessage {
        ordinal: u32,
        round: u32,
        text: String,
        /// How a responder derived this turn. Absent on the seeded eval prompt
        /// and on scripted turns, which are authored rather than derived — the
        /// absence is what tells the two apart. Appended last so a scripted
        /// conversation serializes exactly as it did before the field existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<TurnOrigin>,
        /// The session mode of the round this message opens. Present on every
        /// user message of a plan-mode eval; absent otherwise, since those runs
        /// are entirely in act mode.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<SessionMode>,
    },
    AssistantMessage {
        ordinal: u32,
        round: u32,
        text: String,
    },
    ToolInvocation {
        ordinal: u32,
        round: u32,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        args: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
    },
}

/// Who produced a user turn the eval did not author, recorded on the turn
/// itself so a reader can audit whether the run was distorted. Absent on the
/// seeded eval prompt and on scripted turns. Untagged, so the responder shape
/// serializes exactly as it did before the runner shape existed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TurnOrigin {
    /// Derived by a responder from what the agent just said.
    Responder {
        responder: ResponderKind,
        /// One line from the responder on why it answered this way. Absent
        /// when it offered none; the tag is what marks the turn derived.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rationale: Option<String>,
    },
    /// Authored by the runner: a fixed turn every run receives the same way.
    Runner { runner: RunnerTurn },
}

/// The fixed turns the runner itself sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunnerTurn {
    /// The approval that moves a plan-mode session into act mode.
    PlanApproval,
}

/// Which responder produced a turn. Named in the record even though there is
/// one of them, because a record outlives the version that wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponderKind {
    Llm,
}

/// How the responder brought a conversation to an end, recorded once on the
/// conversation rather than on a turn — no turn was delivered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponderOutcome {
    pub ending: ResponderEnding,
    /// Why no usable reply was produced. Absent for [`ResponderEnding::Done`],
    /// where nothing went wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<ResponderStopCause>,
    /// The responder's own one-line account, when it produced one. A dispatch
    /// that never answered has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

/// The two ways a responder ends a conversation. Deliberately not the parsed
/// verdict, which also carries an answer: an answer is recorded on the turn it
/// became, so it cannot reach here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponderEnding {
    /// The responder judged the agent finished and waiting on nothing.
    Done,
    /// No usable reply, for the reason in [`ResponderOutcome::cause`].
    CannotAnswer,
}

/// Why the responder produced no usable reply. Every variant stops the run with
/// [`ConversationStopReason::ResponderCannotAnswer`]; naming the cause is what
/// lets an operator tell an honest refusal from a broken dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponderStopCause {
    /// The responder said it could not answer without inventing something.
    Declined,
    /// The harness command exited nonzero or could not be spawned.
    DispatchFailed,
    /// The harness command outran the consultation budget.
    DispatchTimedOut,
    /// The dispatch succeeded but wrote no verdict file, or an empty one.
    MissingVerdict,
    /// The verdict file did not parse, or named a verdict that does not exist.
    MalformedVerdict,
    /// An `answer` verdict whose reply was blank.
    EmptyReply,
    /// The reply exceeded the byte cap — a simulated user answers in sentences,
    /// so a long one means the responder started doing the agent's work.
    ReplyTooLong,
    /// The reply carried a fenced code block, for the same reason.
    ReplyContainsCode,
    /// The reply repeated the previous one verbatim: the exchange is circling,
    /// and spending the remaining turns on it would only cost more.
    ReplyRepeated,
}

impl ResponderStopCause {
    /// The cause's serialized name. Warnings print this rather than prose so
    /// what an operator reads is what they would grep the artifacts for.
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Declined => "declined",
            Self::DispatchFailed => "dispatch_failed",
            Self::DispatchTimedOut => "dispatch_timed_out",
            Self::MissingVerdict => "missing_verdict",
            Self::MalformedVerdict => "malformed_verdict",
            Self::EmptyReply => "empty_reply",
            Self::ReplyTooLong => "reply_too_long",
            Self::ReplyContainsCode => "reply_contains_code",
            Self::ReplyRepeated => "reply_repeated",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{MetaSummary, context::Harness};
    use serde_json::{Value, json};

    #[test]
    fn assertion_transcript_check_roundtrips_and_tags() {
        let json_in = json!({"id": "a", "type": "transcript_check", "check": "ran tests"});
        let parsed: Assertion = serde_json::from_value(json_in).unwrap();
        match &parsed {
            Assertion::TranscriptCheck(c) => {
                assert_eq!(c.id, "a");
                assert_eq!(c.check, "ran tests");
                assert!(c.pattern.is_none());
                assert!(c.must_precede.is_none());
            }
            _ => panic!("expected transcript_check variant"),
        }
        let out = serde_json::to_value(&parsed).unwrap();
        assert_eq!(
            out.get("type"),
            Some(&Value::String("transcript_check".into()))
        );
        // Absent optionals are omitted, not emitted as null.
        assert!(out.get("pattern").is_none());
        assert!(out.get("must_precede").is_none());
    }

    #[test]
    fn transcript_check_roundtrips_must_follow_and_write_pattern() {
        let parsed: Assertion = serde_json::from_value(json!({
            "id": "a", "type": "transcript_check", "check": "tool_invocation_matches",
            "pattern": "x", "must_follow": "last_write", "write_pattern": "src/"
        }))
        .unwrap();
        let Assertion::TranscriptCheck(check) = &parsed else {
            panic!("expected transcript_check variant");
        };
        assert_eq!(check.must_follow, Some(MustFollow::LastWrite));
        assert_eq!(check.write_pattern.as_deref(), Some("src/"));
        let out = serde_json::to_value(&parsed).unwrap();
        assert_eq!(out["must_follow"], json!("last_write"));
        assert_eq!(out["write_pattern"], json!("src/"));

        let plain: Assertion = serde_json::from_value(json!({
            "id": "a", "type": "transcript_check", "check": "tool_invocation_matches",
            "pattern": "x"
        }))
        .unwrap();
        let out = serde_json::to_value(&plain).unwrap();
        assert!(out.get("must_follow").is_none());
        assert!(out.get("write_pattern").is_none());
    }

    #[test]
    fn assertion_llm_judge_tag() {
        let parsed: Assertion =
            serde_json::from_value(json!({"id": "j", "type": "llm_judge", "rubric": "is correct"}))
                .unwrap();
        assert!(matches!(parsed, Assertion::LlmJudge(_)));
        let out = serde_json::to_value(&parsed).unwrap();
        assert_eq!(out.get("type"), Some(&Value::String("llm_judge".into())));
    }

    #[test]
    fn assertion_rubric_judge_round_trips_and_renders_levels_highest_first() {
        let raw = json!({
            "id": "quality", "type": "rubric_judge", "question": "Is it tested?",
            "levels": [
                {"points": 0, "criteria": "No tests."},
                {"points": 2, "criteria": "Thorough tests."},
                {"points": 1, "criteria": "Some tests."}
            ]
        });
        let parsed: Assertion = serde_json::from_value(raw.clone()).unwrap();
        let Assertion::RubricJudge(rubric) = &parsed else {
            panic!("expected rubric_judge");
        };
        assert_eq!(rubric.point_range(), (0, 2));
        assert!(rubric.has_level(1));
        assert!(!rubric.has_level(3));
        assert_eq!(
            rubric.rendered_rubric(),
            "Is it tested?\n\nScore levels (choose exactly one):\n- 2 points: Thorough tests.\n- 1 point: Some tests.\n- 0 points: No tests."
        );
        assert_eq!(serde_json::to_value(&parsed).unwrap(), raw);
    }

    /// One minimal assertion of each pass/fail type, as authored.
    fn pass_fail_assertions() -> Vec<Value> {
        vec![
            json!({"id": "t", "type": "transcript_check", "check": "tool_invocation_matches"}),
            json!({"id": "j", "type": "llm_judge", "rubric": "is correct"}),
            json!({"id": "c", "type": "command_check", "command": "cargo test"}),
            json!({"id": "d", "type": "diff_scope", "max_files_touched": 3}),
        ]
    }

    #[test]
    fn assertion_weight_round_trips_on_the_four_pass_fail_types() {
        for authored in pass_fail_assertions() {
            let unweighted: Assertion = serde_json::from_value(authored.clone()).unwrap();
            assert_eq!(unweighted.weight(), None);
            assert!(
                serde_json::to_value(&unweighted)
                    .unwrap()
                    .get("weight")
                    .is_none()
            );

            let mut weighted = authored.clone();
            weighted["weight"] = json!(0.1);
            let parsed: Assertion = serde_json::from_value(weighted.clone()).unwrap();
            assert_eq!(parsed.weight(), Some(0.1), "{authored}");
            assert_eq!(serde_json::to_value(&parsed).unwrap(), weighted);
        }
    }

    #[test]
    fn command_check_timeout_and_unverifiable_exit_code_round_trip_and_stay_absent_when_unset() {
        let plain: Assertion = serde_json::from_value(
            json!({"id": "c", "type": "command_check", "command": "cargo test"}),
        )
        .unwrap();
        let Assertion::CommandCheck(plain_check) = &plain else {
            panic!("expected a command_check");
        };
        assert_eq!(plain_check.timeout_seconds, None);
        assert_eq!(plain_check.unverifiable_exit_code, None);
        let value = serde_json::to_value(&plain).unwrap();
        assert!(value.get("timeout_seconds").is_none(), "{value}");
        assert!(value.get("unverifiable_exit_code").is_none(), "{value}");

        let authored = json!({
            "id": "c", "type": "command_check", "command": "cargo test",
            "timeout_seconds": 600, "unverifiable_exit_code": 125
        });
        let parsed: Assertion = serde_json::from_value(authored.clone()).unwrap();
        let Assertion::CommandCheck(check) = &parsed else {
            panic!("expected a command_check");
        };
        assert_eq!(check.timeout_seconds, Some(600));
        assert_eq!(check.unverifiable_exit_code, Some(125));
        assert_eq!(serde_json::to_value(&parsed).unwrap(), authored);
    }

    #[test]
    fn a_rubric_judge_has_no_weight() {
        let parsed: Assertion = serde_json::from_value(json!({
            "id": "quality", "type": "rubric_judge", "question": "Is it tested?",
            "levels": [
                {"points": 0, "criteria": "No tests."},
                {"points": 1, "criteria": "Tests."}
            ]
        }))
        .unwrap();
        assert_eq!(parsed.weight(), None);
    }

    #[test]
    fn counts_toward_pass_rate_follows_the_authored_weight() {
        let counts = |value: Value| {
            let parsed: Assertion = serde_json::from_value(value).unwrap();
            parsed.counts_toward_pass_rate()
        };
        let check = |weight: Option<Value>| {
            let mut value = json!({"id": "a", "type": "transcript_check", "check": "ran tests"});
            if let Some(weight) = weight {
                value["weight"] = weight;
            }
            value
        };
        assert!(
            counts(check(None)),
            "an unset weight defaults to 1 and counts"
        );
        assert!(counts(check(Some(json!(0.5)))));
        assert!(
            !counts(check(Some(json!(0)))),
            "weight 0 records without counting"
        );
        let rubric = json!({
            "id": "quality", "type": "rubric_judge", "question": "Is it tested?",
            "levels": [{"points": 0, "criteria": "No tests."}, {"points": 1, "criteria": "Tests."}]
        });
        assert!(
            !counts(rubric),
            "a rubric_judge is scored on its own endpoint"
        );
    }

    #[test]
    fn eval_omits_absent_optionals() {
        let eval = Eval {
            id: "e1".into(),
            prompt: "p".into(),
            expected_output: "o".into(),
            files: None,
            files_root: None,
            assertions: None,
            skill_should_trigger: None,
            runs: None,
            turns: None,
            codebase: None,
            responder: None,
            guard: None,
            plan_mode: PlanMode::Off,
            plan_source: None,
            files_commit: None,
            baseline_check: None,
            setup: None,
            starting_state: None,
        };
        let out = serde_json::to_value(&eval).unwrap();
        assert!(out.get("baseline_check").is_none());
        assert!(out.get("setup").is_none());
        assert!(out.get("starting_state").is_none());
        assert!(out.get("files").is_none());
        assert!(out.get("files_root").is_none());
        assert!(out.get("files_commit").is_none());
        assert!(out.get("assertions").is_none());
        assert!(out.get("skill_should_trigger").is_none());
        assert!(out.get("runs").is_none());
        assert!(out.get("isolation").is_none());
        assert!(
            out.get("plan_mode").is_none(),
            "an eval outside plan mode serializes exactly as before the field existed"
        );
    }

    fn eval_from(value: Value) -> Eval {
        let mut base = json!({"id": "e1", "prompt": "p", "expected_output": "o"});
        base.as_object_mut()
            .unwrap()
            .extend(value.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    fn config_with(baseline_check: Option<Value>, evals: Vec<Eval>) -> EvalsConfig {
        let mut config = json!({"skill_name": "s", "evals": evals});
        if let Some(check) = baseline_check {
            config["baseline_check"] = check;
        }
        serde_json::from_value(config).unwrap()
    }

    #[test]
    fn baseline_check_for_prefers_the_eval_over_the_config_default() {
        let eval = eval_from(json!({"baseline_check": {"command": "own"}}));
        let config = config_with(Some(json!({"command": "default"})), vec![eval.clone()]);

        assert_eq!(config.baseline_check_for(&eval).unwrap().command, "own");
    }

    #[test]
    fn baseline_check_for_falls_back_to_the_config_default() {
        let eval = eval_from(json!({}));
        let config = config_with(Some(json!({"command": "default"})), vec![eval.clone()]);

        assert_eq!(config.baseline_check_for(&eval).unwrap().command, "default");
        let bare = config_with(None, vec![eval.clone()]);
        assert!(bare.baseline_check_for(&eval).is_none());
    }

    #[test]
    fn env_command_timeout_defaults_to_600_seconds_and_honors_timeout_seconds() {
        let default: EnvCommand = serde_json::from_value(json!({"command": "true"})).unwrap();
        assert_eq!(default.timeout(), std::time::Duration::from_secs(600));
        let custom: EnvCommand =
            serde_json::from_value(json!({"command": "true", "timeout_seconds": 7})).unwrap();
        assert_eq!(custom.timeout(), std::time::Duration::from_secs(7));
        assert_eq!(
            serde_json::to_value(&default).unwrap(),
            json!({"command": "true"}),
            "an absent timeout stays absent"
        );
    }

    fn files_commit_by(author: &str) -> FilesCommit {
        FilesCommit {
            message: "refactor(cart): extract discount calculation".into(),
            author: author.into(),
            date: "2026-03-02T16:40:00Z".into(),
        }
    }

    #[test]
    fn files_commit_identity_splits_name_and_email() {
        assert_eq!(
            files_commit_by("Priya Raman <priya@example.com>").identity(),
            Some(("Priya Raman", "priya@example.com"))
        );
        assert_eq!(
            files_commit_by("  Priya   <p@x.io>").identity(),
            Some(("Priya", "p@x.io"))
        );
    }

    #[test]
    fn files_commit_identity_rejects_what_is_not_name_and_email() {
        for author in [
            "Priya Raman",
            "<p@x.io>",
            "Priya <p>",
            "Priya <p@x.io> extra",
            "Priya <p @x.io>",
            "Priya\n <p@x.io>",
            "Priya <a<b@x.io>",
        ] {
            assert_eq!(files_commit_by(author).identity(), None, "{author:?}");
        }
    }

    /// A turn's provenance is one of two shapes: derived by a responder, or
    /// authored by the runner (the fixed plan approval). Untagged, so the
    /// responder shape serializes exactly as it did before the runner shape
    /// existed.
    #[test]
    fn turn_origin_round_trips_both_shapes() {
        let responder: TurnOrigin = serde_json::from_value(
            json!({ "responder": "llm", "rationale": "the simplest option" }),
        )
        .unwrap();
        assert_eq!(
            responder,
            TurnOrigin::Responder {
                responder: ResponderKind::Llm,
                rationale: Some("the simplest option".into()),
            }
        );
        assert_eq!(
            serde_json::to_value(&responder).unwrap(),
            json!({ "responder": "llm", "rationale": "the simplest option" })
        );

        let runner: TurnOrigin =
            serde_json::from_value(json!({ "runner": "plan_approval" })).unwrap();
        assert_eq!(
            runner,
            TurnOrigin::Runner {
                runner: RunnerTurn::PlanApproval
            }
        );
        assert_eq!(
            serde_json::to_value(&runner).unwrap(),
            json!({ "runner": "plan_approval" })
        );
    }

    /// The plan-mode fields are appended and optional, so a record written for
    /// an eval outside plan mode serializes exactly as it did before.
    #[test]
    fn conversation_record_omits_plan_fields_outside_plan_mode() {
        let record = ConversationRecord {
            status: ConversationStatus::Completed,
            delivered_followups: 0,
            stop_reason: None,
            stopped_before_followup: None,
            timed_out_in_round: None,
            duration_ms: None,
            events: vec![ConversationEvent::UserMessage {
                ordinal: 0,
                round: 1,
                text: "p".into(),
                origin: None,
                mode: None,
            }],
            responder_outcome: None,
            plan: None,
        };
        let out = serde_json::to_value(&record).unwrap();
        assert!(out.get("plan").is_none());
        assert!(out["events"][0].get("mode").is_none());

        let plan = PlanRecord {
            presented_in_round: 1,
            approved_in_round: Some(2),
            signal: PlanSignal::PlanFile,
            artifact_path: Some("outputs/plan.md".into()),
        };
        assert_eq!(
            serde_json::to_value(&plan).unwrap(),
            json!({
                "presented_in_round": 1,
                "approved_in_round": 2,
                "signal": "plan_file",
                "artifact_path": "outputs/plan.md"
            })
        );
        // A plan-only run has no approval round, so the key is absent rather
        // than carrying a round that never happened.
        let plan_only = PlanRecord {
            presented_in_round: 1,
            approved_in_round: None,
            signal: PlanSignal::FinalMessage,
            artifact_path: Some("outputs/plan.md".into()),
        };
        assert_eq!(
            serde_json::to_value(&plan_only).unwrap(),
            json!({
                "presented_in_round": 1,
                "signal": "final_message",
                "artifact_path": "outputs/plan.md"
            })
        );
        assert_eq!(
            serde_json::to_value(ConversationStopReason::PlanNotPresented).unwrap(),
            json!("plan_not_presented")
        );
        assert_eq!(
            serde_json::to_value(SessionMode::Plan).unwrap(),
            json!("plan")
        );
    }

    #[test]
    fn dispatch_role_labels_are_lowercase_names() {
        for (role, name) in [
            (DispatchRole::Agent, "agent"),
            (DispatchRole::Judge, "judge"),
            (DispatchRole::Responder, "responder"),
        ] {
            assert_eq!(role.label(), name);
            assert_eq!(serde_json::to_string(&role).unwrap(), format!("\"{name}\""));
        }
    }

    /// `plan_mode` is tri-state on the wire but its two older spellings are
    /// unchanged: an eval that declares nothing serializes without the key, and
    /// one that declares `true` serializes back as `true`. Only `"plan_only"`
    /// is new, so no existing evals.json or dispatch.json shifts a byte.
    #[test]
    fn plan_mode_round_trips_every_spelling() {
        let cases = [
            (json!(true), PlanMode::PlanThenAct, Some(json!(true))),
            (
                json!("plan_then_act"),
                PlanMode::PlanThenAct,
                Some(json!(true)),
            ),
            (
                json!("plan_only"),
                PlanMode::PlanOnly,
                Some(json!("plan_only")),
            ),
            (json!(false), PlanMode::Off, None),
        ];
        for (declared, expected, serialized) in cases {
            let eval: Eval = serde_json::from_value(json!({
                "id": "e1",
                "prompt": "p",
                "expected_output": "o",
                "plan_mode": declared.clone()
            }))
            .unwrap_or_else(|error| panic!("{declared} should parse: {error}"));
            assert_eq!(eval.plan_mode, expected, "parsed {declared}");
            let out = serde_json::to_value(&eval).unwrap();
            assert_eq!(
                out.get("plan_mode"),
                serialized.as_ref(),
                "serialized {declared}"
            );
        }
    }

    /// An eval that declares no plan mode keeps serializing exactly as it did
    /// before the field was tri-state.
    #[test]
    fn plan_mode_absent_stays_absent() {
        let eval: Eval = serde_json::from_value(json!({
            "id": "e1",
            "prompt": "p",
            "expected_output": "o"
        }))
        .unwrap();
        assert_eq!(eval.plan_mode, PlanMode::Off);
        assert!(
            serde_json::to_value(&eval)
                .unwrap()
                .get("plan_mode")
                .is_none()
        );
    }

    /// A misspelled shape is rejected at parse time, naming both spellings, so
    /// the author fixes it before a campaign is built rather than after.
    #[test]
    fn plan_mode_rejects_an_unknown_spelling() {
        let error = serde_json::from_value::<Eval>(json!({
            "id": "e1",
            "prompt": "p",
            "expected_output": "o",
            "plan_mode": "planning"
        }))
        .expect_err("an unknown plan_mode spelling is an error")
        .to_string();
        assert!(error.contains("plan_then_act"), "{error}");
        assert!(error.contains("plan_only"), "{error}");
    }

    /// The two questions the rest of the code asks: does this session open in
    /// plan mode, and does it go on to implement what it planned?
    #[test]
    fn plan_mode_answers_the_two_phase_questions() {
        assert!(!PlanMode::Off.starts_in_plan_mode());
        assert!(PlanMode::PlanThenAct.starts_in_plan_mode());
        assert!(PlanMode::PlanOnly.starts_in_plan_mode());

        assert!(!PlanMode::Off.implements_the_plan());
        assert!(PlanMode::PlanThenAct.implements_the_plan());
        assert!(!PlanMode::PlanOnly.implements_the_plan());
    }

    #[test]
    fn run_record_skill_path_null_emitted() {
        let rec = RunRecord {
            eval_id: "e".into(),
            condition: "with-skill".into(),
            skill_path: None,
            staged_skill_path: None,
            skills: None,
            prompt: "p".into(),
            files: vec![],
            final_message: "done".into(),
            tool_invocations: vec![],
            total_tokens: None,
            duration_ms: None,
            run_index: None,
            conversation: None,
            codebase: None,
            skill_source: None,
        };
        let out = serde_json::to_value(&rec).unwrap();
        // Required-but-nullable keys are present with a null value.
        assert_eq!(out.get("skill_path"), Some(&Value::Null));
        assert_eq!(out.get("total_tokens"), Some(&Value::Null));
        assert_eq!(out.get("duration_ms"), Some(&Value::Null));
        // Absent run_index is omitted, keeping single-run records byte-identical.
        assert!(out.get("run_index").is_none());
        assert!(out.get("conversation").is_none());
    }

    #[test]
    fn meta_summary_skill_invoked_null_emitted() {
        let ms = MetaSummary {
            passed: 0,
            failed: 0,
            total: 0,
            skill_invoked: None,
            unverifiable: 0,
        };
        let out = serde_json::to_value(ms).unwrap();
        assert_eq!(out.get("skill_invoked"), Some(&Value::Null));
    }

    #[test]
    fn staged_skill_slug_tri_state() {
        let base = |slug| ConditionEntry {
            name: "c".into(),
            blind_key: "c00000000".into(),
            skill_path: Some("/p".into()),
            staged_skill_slug: slug,
            skills: None,
        };
        // Absent → key omitted.
        let absent = serde_json::to_value(base(None)).unwrap();
        assert!(absent.get("staged_skill_slug").is_none());
        // Explicit null → key present, null.
        let null = serde_json::to_value(base(Some(None))).unwrap();
        assert_eq!(null.get("staged_skill_slug"), Some(&Value::Null));
        // String → key present, string.
        let some = serde_json::to_value(base(Some(Some("slug-1".into())))).unwrap();
        assert_eq!(
            some.get("staged_skill_slug"),
            Some(&Value::String("slug-1".into()))
        );
        // Deserialization preserves all three states (explicit null must stay
        // a present key, not collapse to absent).
        let back = |v| {
            serde_json::from_value::<ConditionEntry>(v)
                .unwrap()
                .staged_skill_slug
        };
        assert_eq!(back(absent), None);
        assert_eq!(back(null), Some(None));
        assert_eq!(back(some), Some(Some("slug-1".into())));
    }

    #[test]
    fn conditions_record_neutral_prompt_is_omitted_when_false() {
        let mut record: ConditionsRecord =
            serde_json::from_str(r#"{"mode":"new-skill","conditions":[],"timestamp":"t"}"#)
                .unwrap();
        assert!(!record.neutral_prompt);
        let framed = serde_json::to_value(&record).unwrap();
        assert!(framed.get("neutral_prompt").is_none());

        record.neutral_prompt = true;
        let neutral = serde_json::to_value(&record).unwrap();
        assert_eq!(neutral.get("neutral_prompt"), Some(&Value::Bool(true)));
    }

    #[test]
    fn conditions_record_mode_and_harness_render() {
        let rec = ConditionsRecord {
            mode: Mode::NewSkill,
            baseline: None,
            conditions: vec![],
            timestamp: "2026-06-08T00:00:00Z".into(),
            harness: Some(Harness::resolve("claude-code").unwrap()),
            run_nonce: None,
            runs: None,
            agent_model: None,
            agent_env: BTreeMap::new(),
            judge_model: None,
            judge_samples: None,
            responder_model: None,
            label: None,
            codebases: Vec::new(),
            skill_source: None,
            harness_file: None,
            harness_descriptor_digest: None,
            guard_armed: None,
            neutral_prompt: false,
            harness_descriptor_acknowledged: Vec::new(),
        };
        let out = serde_json::to_value(&rec).unwrap();
        assert_eq!(out.get("mode"), Some(&Value::String("new-skill".into())));
        assert_eq!(
            out.get("harness"),
            Some(&Value::String("claude-code".into()))
        );
        // Absent optionals omitted.
        assert!(out.get("baseline").is_none());
        assert!(out.get("run_nonce").is_none());
    }

    #[test]
    fn codebase_use_records_effective_skill_source_exclusion() {
        let value = serde_json::json!({
            "kind": "path",
            "source": "../project",
            "branch": "work",
            "exclude_skill_sources": true,
            "evals": ["e1"]
        });

        let record: CodebaseUse = serde_json::from_value(value).unwrap();
        let rendered = serde_json::to_value(record).unwrap();

        assert_eq!(rendered["exclude_skill_sources"], true);
    }
}

#[cfg(test)]
#[path = "types/artifact_tests.rs"]
mod artifact_tests;

#[cfg(test)]
#[path = "types/env_command_tests.rs"]
mod env_command_tests;

#[cfg(test)]
#[path = "types/mutation_check_tests.rs"]
mod mutation_check_tests;
