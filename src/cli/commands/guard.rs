//! Write-guard command handlers: the hidden PreToolUse hook entry points and
//! the user-facing `teardown-guard`.
//!
//! The `guard` / `guard-codex` subcommand names are a **stable on-disk
//! contract**: armed hooks staged into harness config reference them by name,
//! so renaming either would break every already-armed guard. Both are aliases
//! of the generic `guard-hook` entry point, which future guard-capable
//! harnesses use directly (`eval-magic guard-hook --harness <name>`).

use std::io;
use std::path::PathBuf;

use crate::adapters::{HarnessAdapter, adapter_for};
use crate::cli::args::CommonArgs;
use crate::cli::{
    EnvsInReach, envs_in_reach, iteration_dir, resolve_iteration, run_context_from,
    staged_env_roots,
};
use crate::core::Harness;
use crate::sandbox;

/// The hidden Claude Code PreToolUse hook entry point — a frozen alias for
/// `guard-hook --harness claude-code`.
///
/// `check` is the dry-run mode behind `guard --check`; see [`run_guard_hook`].
pub(crate) fn run_guard(marker: Option<String>, check: bool) -> anyhow::Result<()> {
    run_guard_hook("claude-code", marker, check)
}

/// The hidden Codex PreToolUse hook entry point — a frozen alias for
/// `guard-hook --harness codex`.
pub(crate) fn run_guard_codex(marker: Option<String>) -> anyhow::Result<()> {
    run_guard_hook("codex", marker, false)
}

/// The generic PreToolUse hook entry point. Reads the hook payload from stdin
/// and the marker path from argv, resolves the harness's guard from the
/// embedded descriptors (hook invocations skip layered discovery — see
/// `cli::run`'s `embedded_descriptors_only` gate), and prints a deny verdict for
/// out-of-bounds calls. It **fails open** — an unknown harness, a guard-less
/// descriptor, or any error path allows the call and exits 0, so the guard can
/// never brick a session.
///
/// With `check`, the marker's denial log path is cleared before the adapter
/// computes the verdict, so the verdict and exit code are those of a live call
/// while nothing is recorded.
pub(crate) fn run_guard_hook(
    harness_name: &str,
    marker: Option<String>,
    check: bool,
) -> anyhow::Result<()> {
    // Drain stdin before any early return so the harness writing the payload
    // never sees a broken pipe, whatever the verdict.
    let payload = io::read_to_string(io::stdin()).unwrap_or_default();
    let Ok(harness) = Harness::resolve(harness_name) else {
        return Ok(());
    };
    let adapter = adapter_for(harness);
    let Some(marker_path) = marker
        .map(PathBuf::from)
        .or_else(|| default_marker_path(adapter))
    else {
        return Ok(());
    };
    let mut marker = sandbox::read_marker(&marker_path);
    if check && let Some(marker) = marker.as_mut() {
        marker.denial_log_path = None;
    }
    if let Some(verdict) = adapter.guard_verdict(&payload, marker) {
        print!("{verdict}");
    }
    Ok(())
}

/// Disarm the write guard: at the invocation cwd, and in every
/// per-`(group, condition)` env of one iteration.
///
/// The cwd sweep needs no flags, so disarming from inside a task env still works
/// bare. The iteration is the one the shared target flags resolve. When the
/// invocation names no run (none of `--skill-dir`, `--skill`, `--workspace-dir`,
/// `--iteration`) and those defaults resolve none, the iteration is the one the
/// cwd stands in: a task env or the scope directory that holds it, or an
/// iteration directory (marked by its `dispatch.json`), or anything below either.
/// An invocation that did name a run is never redirected by the cwd.
///
/// The env walk is best-effort, because the guard is only *usually* reachable
/// from where the operator stands: a cwd outside any run, or a skill with no such
/// iteration, leaves those guards armed. That case reports what it could not
/// check rather than the all-clear it never established — this command exists for
/// mid-run hand-editing, which is exactly when a false "nothing to remove" costs
/// the most (#298).
///
/// Guard-only by design: the staged skill set and the workspace are what full
/// `teardown` additionally removes.
pub(crate) fn run_teardown_guard(args: CommonArgs) -> anyhow::Result<()> {
    let cwd = std::env::current_dir()?;
    // Cwd first. When the cwd *is* a task env, its guard is already gone by the
    // time the walk below reaches it, so no guard is counted in both scopes.
    let cwd_torn = sandbox::teardown_guard(&cwd);

    // Discovery is only the fallback for an invocation that named no run; a flagged one that
    // fails to resolve is never redirected to whichever iteration the cwd sits in.
    let named_a_run = args.skill_dir.is_some()
        || args.skill.is_some()
        || args.workspace_dir.is_some()
        || args.iteration.is_some();
    let resolved = run_context_from(&args).and_then(|ctx| {
        let iteration = resolve_iteration(&ctx, args.iteration)?;
        let dir = iteration_dir(&ctx, Some(iteration))?;
        Ok(EnvsInReach {
            iteration,
            envs: staged_env_roots(&dir),
        })
    });
    let reached = match resolved {
        Err(error) if !named_a_run => envs_in_reach(&cwd).ok_or(error),
        other => other,
    };

    let mut envs_torn = 0usize;
    let mut checked: Option<(u32, usize)> = None;
    let mut unchecked: Option<String> = None;
    match reached {
        Ok(EnvsInReach { iteration, envs }) => {
            for env in &envs {
                if sandbox::teardown_guard(env) {
                    envs_torn += 1;
                }
            }
            checked = Some((iteration, envs.len()));
        }
        Err(error) if named_a_run => unchecked = Some(error.to_string()),
        Err(error) => {
            unchecked = Some(format!(
                "this directory is not inside a run's task envs or iteration directory, and no \
                 run could be resolved from it: {error}"
            ));
        }
    }

    // Takes the iteration rather than reading `checked`: naming a count of envs
    // without the iteration they belong to is meaningless, and there is no such
    // thing as a sensible default for it.
    let envs_phrase = |iteration: u32, count: usize| {
        format!(
            "{count} task env{} in iteration {iteration}",
            if count == 1 { "" } else { "s" }
        )
    };
    let mut removed = Vec::new();
    if cwd_torn {
        removed.push("the invocation cwd".to_string());
    }
    if let Some((iteration, _)) = checked
        && envs_torn > 0
    {
        removed.push(envs_phrase(iteration, envs_torn));
    }
    if removed.is_empty() {
        let mut scopes = vec!["the invocation cwd".to_string()];
        if let Some((iteration, count)) = checked {
            scopes.push(envs_phrase(iteration, count));
        }
        println!(
            "No write guard was installed — nothing to remove (checked {}).",
            scopes.join(" and ")
        );
    } else {
        println!("🛡 Write guard removed: {}.", removed.join(", "));
    }
    if let Some(reason) = unchecked {
        // The resolution error already names the flags that would have resolved
        // a run, so this adds only what it cannot know: that guards may survive,
        // and what else reaches them.
        let remedy = if named_a_run {
            "Add the run's target flags, or run `eval-magic teardown`."
        } else {
            "Run it from inside a task env or its iteration directory, pass the run's target \
             flags, or run `eval-magic teardown`."
        };
        eprintln!(
            "⚠ Task env guards were not checked, so any that were armed still are: \
             {reason}.\n   {remedy}"
        );
    }
    Ok(())
}

/// The marker path a guard hook reads when argv carries none: the harness's
/// skills dir under the cwd, e.g. `<cwd>/.claude/skills/.write-guard.json`.
/// `None` (fail open) for a harness that declares no skills dir.
fn default_marker_path(adapter: &dyn HarnessAdapter) -> Option<PathBuf> {
    Some(
        adapter
            .skills_dir(&std::env::current_dir().unwrap_or_default())?
            .join(sandbox::GUARD_MARKER),
    )
}
