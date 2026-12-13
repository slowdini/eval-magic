//! Workspace lifecycle command handlers: `snapshot`, `promote-baseline`, and the
//! end-of-run `teardown`.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use crate::adapters::adapter_for;
use crate::cli::args::{PromoteBaselineArgs, SnapshotArgs, TeardownArgs};
use crate::cli::{
    command_target_args, iteration_dir, resolve_iteration, run_context_from, staged_env_roots,
};
use crate::core::SkillNames;
use crate::sandbox;
use crate::workspace;

/// Snapshot the skill (`SKILL.md` + sibling assets, excluding `evals/`) into
/// `<workspace>/<skill>/snapshots/<label>/`, from the working tree or — with
/// `--ref` — a git ref.
pub(crate) fn run_snapshot(args: SnapshotArgs) -> anyhow::Result<()> {
    let ctx = run_context_from(&args.common)?;
    let label = args.label.unwrap_or_else(|| "baseline".to_string());
    let reference = args.reference.as_deref();

    let evals_path = ctx.evals_dir.join("evals.json");
    let (skill_names, multi_skill) =
        if evals_path.exists() {
            let value: serde_json::Value = serde_json::from_str(&fs::read_to_string(&evals_path)?)?;
            let authored: SkillNames =
                serde_json::from_value(value.get("skill_name").cloned().ok_or_else(|| {
                    anyhow::anyhow!("{}: missing skill_name", evals_path.display())
                })?)?;
            match authored {
                SkillNames::Many(names) => {
                    let mut unique = HashSet::new();
                    if names.is_empty() || names.iter().any(|name| !unique.insert(name)) {
                        anyhow::bail!("skill_name list must be non-empty and contain unique names");
                    }
                    if ctx.suite_name.is_none() && !names.contains(&ctx.skill_name) {
                        anyhow::bail!(
                            "eval owner '{}' must be listed in skill_name",
                            ctx.skill_name
                        );
                    }
                    (names, true)
                }
                // A standalone suite has no selected skill: its one name is the treatment.
                SkillNames::One(name) if ctx.suite_name.is_some() => (vec![name], false),
                SkillNames::One(_) => (vec![ctx.skill_name.clone()], false),
            }
        } else if ctx.suite_name.is_some() {
            anyhow::bail!("evals.json not found: {}", evals_path.display());
        } else {
            (vec![ctx.skill_name.clone()], false)
        };

    let dest = if multi_skill {
        workspace::snapshot_set(
            &ctx.workspace_root,
            &ctx.skill_name,
            &ctx.skill_dir,
            &skill_names,
            &label,
            reference,
        )?
    } else {
        // The skill to snapshot: the selected one, or a standalone suite's only member.
        let skill_subdir = match ctx.suite_name {
            Some(_) => ctx.skill_dir.join(&skill_names[0]),
            None => ctx.skill_subdir.clone(),
        };
        workspace::snapshot(
            &ctx.workspace_root,
            &ctx.skill_name,
            &skill_subdir,
            &label,
            reference,
        )?
    };

    match reference {
        Some(reference) => println!(
            "Snapshotted {} at {reference} → {}",
            ctx.suite_label(),
            dest.display()
        ),
        None => println!("Snapshotted {} → {}", ctx.suite_label(), dest.display()),
    }
    Ok(())
}

/// Promote an iteration's benchmark, gradings, and bounded judge evidence into
/// the skill's committed `evals/baseline/`, dropping a `.promoted.json` marker.
pub(crate) fn run_promote_baseline(args: PromoteBaselineArgs) -> anyhow::Result<()> {
    let ctx = run_context_from(&args.common)?;
    let iteration = resolve_iteration(&ctx, args.common.iteration)?;

    // The library does not read the environment: promotion is handed the home directory it
    // should keep out of the files it writes.
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let result = workspace::promote_baseline(&workspace::PromoteOptions {
        workspace_root: &ctx.workspace_root,
        skill_name: &ctx.skill_name,
        skill_subdir: &ctx.skill_subdir,
        evals_dir: &ctx.evals_dir,
        iteration,
        harness: ctx.harness,
        label: args.label.as_deref(),
        agent_model: args.agent_model.as_deref(),
        judge_model: args.judge_model.as_deref(),
        responder_model: args.responder_model.as_deref(),
        home: home.as_deref(),
    })?;

    let n = result.gradings_copied;
    let evidence = result.evidence_copied;
    println!(
        "Promoted baseline for {} → {} (benchmark.json + {n} grading file{} + {evidence} evidence bundle{} + BASELINE.md)",
        ctx.suite_label(),
        result.baseline_dir.display(),
        if n == 1 { "" } else { "s" },
        if evidence == 1 { "" } else { "s" }
    );
    if result.missing_gradings > 0 {
        let m = result.missing_gradings;
        eprintln!(
            "⚠ {m} run cell{} missing grading.json — omitted from the baseline. \
             Run grade/aggregate to complete the iteration before promoting.",
            if m == 1 { "" } else { "s" }
        );
    }
    if result.missing_evidence > 0 {
        let m = result.missing_evidence;
        eprintln!(
            "⚠ {m} run cell{} missing judge-evidence.md — retained gradings have no bounded evidence bundle. Re-grade the iteration to create it before promoting again.",
            if m == 1 { "" } else { "s" }
        );
    }
    match result.notes {
        workspace::NotesStatus::StubWritten => {
            println!("+ NOTES.md stub — fill in observations for this iteration.");
        }
        workspace::NotesStatus::RetainedFromPrior => {
            eprintln!(
                "⚠ NOTES.md retained from prior baseline — update {} for this iteration.",
                result.baseline_dir.join("NOTES.md").display()
            );
        }
    }
    Ok(())
}

/// End-of-run teardown: disarm the write guard, remove the staged skill set (and
/// prune a `.claude` the runner emptied), then reclaim the workspace, preserving
/// any iteration with uncommitted results. With `--discard`, the iteration named
/// by `--iteration` is deleted too, results and all.
pub(crate) fn run_teardown(args: TeardownArgs) -> anyhow::Result<()> {
    let ctx = run_context_from(&args.common)?;
    // `--discard` deletes for good, so a typo in `--iteration` must fail before anything is
    // disarmed or removed.
    if args.discard {
        iteration_dir(&ctx, args.common.iteration)?;
    }
    // Disarm the guard at the invocation cwd, then walk each per-(group, condition)
    // env marker (the human runs teardown from the iteration dir) before
    // `cleanup_workspace` reclaims the tree. Best-effort: a missing iteration just
    // skips the walk; `teardown_guard` is a no-op without a marker.
    let mut torn = sandbox::teardown_guard(&std::env::current_dir()?);
    if let Ok(dir) = iteration_dir(&ctx, args.common.iteration) {
        for env in staged_env_roots(&dir) {
            torn |= sandbox::teardown_guard(&env);
            if adapter_for(ctx.harness).skills_dir(&env).is_some() {
                crate::cli::run::staging::cleanup_staged_skills(&env, ctx.harness)?;
            }
        }
    }
    let discard = if args.discard {
        args.common.iteration
    } else {
        None
    };
    let ws = workspace::cleanup_workspace(&ctx.workspace_root, &ctx.skill_name, discard);

    println!(
        "🧹 Eval teardown complete: staged skill set removed{}.",
        if torn {
            " and write guard disarmed"
        } else {
            ""
        }
    );
    let reclaimed = ws.removed_iterations.len() + ws.removed_snapshots.len();
    if reclaimed > 0 {
        println!(
            "   Reclaimed {} workspace iteration(s) and {} reproducible snapshot(s).",
            ws.removed_iterations.len(),
            ws.removed_snapshots.len()
        );
    }
    for name in &ws.discarded_iterations {
        println!("🗑 Discarded {name} (held results that were never promoted).");
    }
    if !ws.kept_iterations.is_empty() {
        let target_args = command_target_args(&ctx);
        let lines = ws
            .kept_iterations
            .iter()
            .map(|k| format!("     - {} ({})", k.iteration, k.reason))
            .collect::<Vec<_>>()
            .join("\n");
        eprintln!(
            "⚠ Kept {} workspace iteration(s) with results not yet committed:\n{lines}\n   Commit them, e.g.:\n     eval-magic promote-baseline{target_args} --iteration <N>\n   or throw one away:\n     eval-magic teardown{target_args} --iteration <N> --discard",
            ws.kept_iterations.len(),
        );
    }
    Ok(())
}
