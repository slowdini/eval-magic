//! `command_run` — the top-level orchestrator that builds an iteration's
//! workspace: validate the request, stage the skill(s), generate every
//! `(eval, condition, run)` dispatch task, write `dispatch.json` /
//! `dispatch-manifest.md` / `conditions.json`, optionally arm the write guard,
//! and preflight plugin shadows.
//!
//! [`command_run`] is a thin coordinator over four
//! phases, each in its own submodule: [`resolve`] (validate + resolve),
//! [`stage`] (stage the skills), [`build`] (`write_dispatch` + `post_build`),
//! and [`report`] (the two print steps). The staging and dispatch mechanics live in the
//! sibling [`super::staging`] / [`super::dispatch`] modules, and the small
//! stateless helpers in [`super::util`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::adapters::adapter_for;
use crate::adapters::skill_shadow::ShadowSource;
use crate::core::fs::artifact_path;
use crate::core::{
    BootstrapScope, CodebaseRecord, CodebaseSource, CodebaseUse, Eval, GuardPolicyConfig, Mode,
    RunContext, SessionMode, SourceKind, SourceRecord,
};
use crate::source::ResolvedSource;

use super::RunError;

mod build;
mod env_prep;
mod envs;
mod git;
mod planning_preflight;
mod report;
mod resolve;
mod shadow_preflight;
mod shell;
mod skill;
mod stage;
mod start_state;
mod storage;

use report::{print_dry_run_summary, print_next_steps, print_run_plan};
use skill::{RunSkill, TreatmentSkill};

/// Run options parsed from the `run` subcommand flags (everything beyond the
/// shared skill/workspace/harness context, which lives in [`RunContext`]).
#[derive(Debug, Clone, Default)]
pub struct RunOptions<'a> {
    pub mode: Option<&'a str>,
    pub baseline: Option<&'a str>,
    pub only: Option<&'a [String]>,
    pub skip: Option<&'a [String]>,
    pub iteration: Option<u32>,
    /// `--dry-run`: print the plan and return before any directory, file or environment is
    /// created.
    pub dry_run: bool,
    pub no_stage: bool,
    pub codex_git_writes: bool,
    /// Tri-state write guard: `None` = auto (the preflight resolves it to
    /// `Some` — armed when the harness declares a guard and staging is
    /// active), `Some` = explicit `--guard` / `--no-guard`.
    pub guard: Option<bool>,
    pub stage_name: Option<&'a str>,
    /// `--neutral-prompt`: omit the eval framing, overlay list and staged-identifier sentences from
    /// every dispatch prompt, and stage every skill under test under its real name.
    pub neutral_prompt: bool,
    /// `--bootstrap-scope`: which conditions receive the `--bootstrap` file. Meaningful only with
    /// one; `RunContext::bootstrap_path` says whether there is.
    pub bootstrap_scope: BootstrapScope,
    /// Runs per condition cell; per-eval `runs` overrides take precedence.
    pub runs: u32,
    /// Operator-declared models + label, persisted into `conditions.json` for
    /// provenance (the runner cannot observe them itself).
    pub agent_model: Option<&'a str>,
    /// Resolved descriptor defaults plus run-level agent environment overrides.
    pub agent_env: BTreeMap<String, String>,
    pub judge_model: Option<&'a str>,
    /// Non-default judge sample count. Absence means one and keeps legacy
    /// manifests byte-compatible.
    pub judge_samples: Option<u32>,
    pub responder_model: Option<&'a str>,
    pub label: Option<&'a str>,
}

impl RunOptions<'_> {
    /// Whether the preflight-resolved guard is armed. (`None` only occurs
    /// before the preflight runs; it reads as unarmed.)
    pub(crate) fn guard_armed(&self) -> bool {
        self.guard == Some(true)
    }
}

/// Everything [`resolve::resolve_request`] works out before any filesystem
/// mutation: the comparison mode, the selected evals, the iteration coordinates,
/// and each condition's name + skill path.
struct Resolved {
    mode: Mode,
    baseline: Option<String>,
    /// Distinct codebases backing the selection, already resolved.
    codebases: Vec<RunCodebase>,
    /// The skill under test, resolved but not yet copied.
    skill: RunSkill,
    iteration: u32,
    iteration_dir: PathBuf,
    run_nonce: String,
    run_tag: String,
    cond_a: &'static str,
    cond_b: &'static str,
    skill_path_a: Option<String>,
    skill_path_b: Option<String>,
    skill_paths_a: Vec<(String, String)>,
    skill_paths_b: Vec<(String, String)>,
    selected_evals: Vec<Eval>,
    total_evals: usize,
    /// Task-scoped groups computed from the selected evals in config order.
    /// Always at least one group (`g1`) for a non-empty selection.
    groups: Vec<super::grouping::Group>,
}

/// One resolved codebase and the evals built from it.
struct RunCodebase {
    /// The declaration as written, which is what deduplication compares.
    declared: CodebaseSource,
    source: ResolvedSource,
    /// Directory name under `iteration-N/.codebase/` this materializes into.
    key: String,
    eval_ids: Vec<String>,
}

/// Where an iteration keeps its copies of the skills under test.
///
/// A sibling of `.codebase/`, and scaffolding in the same sense: it holds inputs
/// the runner placed, above every environment root, so an agent reaching it is
/// already a stray write.
pub(super) fn skills_copy_root(iteration_dir: &Path) -> PathBuf {
    iteration_dir.join(".skills")
}

impl RunCodebase {
    /// The artifact form, shared by every provenance surface so a reader never
    /// has to reconcile two spellings of the same resolution.
    fn record(&self) -> CodebaseRecord {
        CodebaseRecord {
            source: SourceRecord {
                kind: match self.declared {
                    CodebaseSource::Git { .. } => SourceKind::Git,
                    CodebaseSource::Path { .. } => SourceKind::Path,
                },
                source: self.source.source.clone(),
                resolved_path: self
                    .source
                    .resolved_path
                    .as_deref()
                    .map(|path| artifact_path(Path::new(path))),
                reference: self.source.reference.clone(),
                revision: self.source.revision.clone(),
                origin_url: self.source.origin_url.clone(),
                branch: self.source.branch.clone(),
                host_local: self.source.host_local,
                // Materialization checks out a commit, so the environment never
                // carries uncommitted work however the source directory looked.
                dirty: false,
            },
            exclude_skill_sources: self.declared.exclude_skill_sources(),
        }
    }

    fn usage(&self) -> CodebaseUse {
        CodebaseUse {
            codebase: self.record(),
            evals: self.eval_ids.clone(),
        }
    }
}

impl Resolved {
    /// The codebase backing a private eval environment.
    fn codebase_for(&self, eval_ids: &[String]) -> Result<&RunCodebase, RunError> {
        let [eval_id] = eval_ids else {
            return Err(RunError::msg(format!(
                "private task environment must contain exactly one eval, found: {}",
                eval_ids.join(", ")
            )));
        };
        self.codebases
            .iter()
            .find(|candidate| candidate.eval_ids.contains(eval_id))
            .ok_or_else(|| RunError::msg(format!("eval '{eval_id}' has no resolved codebase")))
    }
}

/// The product of [`stage::stage_conditions`]: the staged slugs plus the
/// dispatch-prompt inputs shared across every task.
struct Staged {
    cond_a_slug: Option<String>,
    cond_b_slug: Option<String>,
    cond_a_skills: Vec<StagedTreatmentSkill>,
    cond_b_skills: Vec<StagedTreatmentSkill>,
    /// Sibling skills' `(name, description)` — env-independent. `build` resolves
    /// the on-disk path for each private task environment.
    sibling_meta: Vec<(String, String)>,
    /// Staging warnings for the handler to print (never printed by the library layer).
    warnings: Vec<String>,
    bootstrap_content: Option<String>,
    guard_policies: std::collections::HashMap<PathBuf, GuardPolicyConfig>,
    /// Captured at provisioning, before overlays and any suite commands.
    private_git: std::collections::HashMap<PathBuf, super::codex_git::PrivateDir>,
    /// Matching project skill sources inventoried from each sourced codebase
    /// before exclusion or staging changes its discovery roots.
    codebase_shadow_sources: std::collections::HashMap<PathBuf, Vec<ShadowSource>>,
}

impl Staged {
    fn check_private_git(&self, root: &Path) -> Result<(), RunError> {
        if let Some(private) = self.private_git.get(root) {
            private.check(root).map_err(|err| {
                RunError::msg(format!(
                    "invalid private Git checkout at {}: {err:#}",
                    root.display()
                ))
            })?;
        }
        Ok(())
    }
}

#[derive(Clone)]
struct StagedTreatmentSkill {
    name: String,
    slug: Option<String>,
}

/// Build the iteration workspace and dispatch plan for a run. With `opts.dry_run` it prints the
/// plan and returns before anything is written.
pub fn command_run(ctx: &RunContext, opts: &RunOptions) -> Result<(), RunError> {
    // Git is a hard runtime dependency for task-repository isolation. Probe it
    // before resolution chooses or creates any iteration workspace.
    git::preflight_git(ctx)?;

    // The POSIX toolchain is a requirement of the *recipes* this run generates,
    // not of the run itself, so it warns and continues (issue #248). Printed up
    // front: an operator who has to install something should learn it before
    // reading a runbook full of commands their shell cannot parse.
    for warning in shell::preflight_posix_tooling() {
        eprintln!("⚠ {warning}");
    }

    // Resolve first (read-only): the preflight scopes its transcript warning
    // to the eval config actually selected for the run.
    let resolved = resolve::resolve_request(ctx, opts)?;

    // Both ways of driving a conversation need the same capability: without one
    // preserved session, a follow-up answers a fresh agent that never asked.
    // Reported here rather than at dispatch time, so the gap surfaces before a
    // workspace is built.
    if !adapter_for(ctx.harness).has_conversation_resume() {
        let label = adapter_for(ctx.harness).label();
        if resolved
            .selected_evals
            .iter()
            .any(|eval| eval.turns.as_ref().is_some_and(|turns| !turns.is_empty()))
        {
            return Err(RunError::msg(format!(
                "--harness {label} cannot run evals with scripted follow-up turns: its descriptor \
                 declares no [conversation] native resume capability"
            )));
        }
        if resolved
            .selected_evals
            .iter()
            .any(|eval| eval.responder.is_some())
        {
            return Err(RunError::msg(format!(
                "--harness {label} cannot run evals with a responder: its descriptor declares no \
                 [conversation] native resume capability"
            )));
        }
    }

    // The harness preflight enforces the runner-ready dispatch/transcript
    // contract, provides supported enhancements automatically (the write guard
    // auto-arms), and adjusts optional capabilities such as native staging.
    let preflight = super::util::harness_run_preflight(opts, ctx)?;
    for warning in &preflight.warnings {
        eprintln!("⚠ {warning}");
    }
    let opts = &preflight.opts;

    let interactive_evals: Vec<&str> = resolved
        .selected_evals
        .iter()
        .filter(|eval| eval.interaction.is_some())
        .map(|eval| eval.id.as_str())
        .collect();
    let capture =
        planning_preflight::PreparedCapture::resolve(ctx, opts, !interactive_evals.is_empty())?;
    if let Some(gap) = &capture.interaction_gap
        && !interactive_evals.is_empty()
    {
        return Err(RunError::msg(format!(
            "--harness {} cannot run interactive evals ({}): {gap}, so nothing could answer the \
             agent inside its session (`eval-magic harness list` names the harnesses with the \
             interaction capability)",
            ctx.harness.name(),
            interactive_evals.join(", ")
        )));
    }
    // Plan availability can differ between two tasks in the same iteration.
    // The Codex app server accepts Plan turns, while codex exec does not.
    let unsupported: Vec<_> = resolved
        .selected_evals
        .iter()
        .filter(|eval| {
            let scripted = eval.has_scripted_plan();
            (eval.plan_mode.starts_in_plan_mode() || scripted)
                && !capture
                    .capabilities
                    .for_task(eval.interaction.is_some())
                    .is_some_and(|launches| {
                        launches
                            .for_phase(scripted)
                            .runner_modes
                            .contains(&SessionMode::Plan)
                    })
        })
        .map(|eval| eval.id.as_str())
        .collect();
    if !unsupported.is_empty() {
        let label = ctx.harness.name();
        let hint = if label == "codex" {
            " Codex Plan turns require interaction on the built-in app-server profile."
        } else {
            ""
        };
        return Err(RunError::msg(format!(
            "--harness {label} cannot run plan-mode evals ({}): this launch has no native \
             [plan_mode] support (`eval-magic harness list` names the harnesses with the \
             plan-mode capability).{hint}",
            unsupported.join(", ")
        )));
    }
    for warning in planning_preflight::planning_preflight(
        &resolved.selected_evals,
        &capture,
        ctx.harness.name(),
    )? {
        eprintln!("⚠ {warning}");
    }

    let staging = stage::plan(ctx, opts, &resolved)?;
    print_run_plan(ctx, opts, &resolved);
    if opts.dry_run {
        if opts.codex_git_writes
            && let Err(err) = storage::Budget::plan(&resolved, None)
        {
            eprintln!("⚠ Private Git storage is unknown until checkout ({err:#}).");
        }
        print_dry_run_summary(opts, &resolved);
        return Ok(());
    }
    let staged = match stage::stage_conditions(ctx, opts, &resolved, staging) {
        Err(RunError::Io(err))
            if opts.codex_git_writes
                && matches!(err.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT)) =>
        {
            return Err(RunError::msg(format!(
                "storage allocation failed while staging private Git tasks ({err}). \
                 Leave room for skills and overlays, move the workspace or reduce the run count."
            )));
        }
        result => result?,
    };
    for warning in &staged.warnings {
        eprintln!("⚠ {warning}");
    }
    let num_tasks = build::write_dispatch(ctx, opts, &resolved, &staged, capture)?;
    print_next_steps(ctx, opts, &resolved, num_tasks);
    Ok(())
}
