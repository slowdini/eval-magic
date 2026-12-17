//! Workspace lifecycle command handlers: `snapshot`, `promote-baseline`, and the
//! end-of-run `teardown`.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::Deserialize;

use crate::adapters::{
    adapter_for,
    cli_command::shell_quote_arg,
    registry::{descriptor_digest, descriptor_value_for},
};
use crate::cli::args::{PromoteBaselineArgs, SnapshotArgs, TeardownArgs};
use crate::cli::run::staging::{STAGED_SIBLING_MANIFEST, cleanup_staged_skills};
use crate::cli::{command_namespace_args, iteration_dir, resolve_iteration, run_context_from};
use crate::core::fs::{artifact_path, checked_path, fnv1a_hex};
use crate::core::{Harness, RunContext, SkillNames, layout};
use crate::sandbox;
use crate::workspace;
use crate::workspace::teardown::{
    TeardownScope, cleanup_workspace_for_teardown, teardown_iterations,
};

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

pub(crate) fn run_teardown(args: TeardownArgs) -> anyhow::Result<()> {
    let ctx = run_context_from(&args.common)?;
    let iterations = teardown_iterations(&ctx.workspace_root, &ctx.skill_name)?;
    let explicit = args.common.iteration;
    let selected = explicit.or_else(|| iterations.last().map(|(n, _)| *n));
    let now = sandbox::now_ms();
    let mut incomplete = false;
    if let Some(n) = selected {
        let n = resolve_iteration(&ctx, Some(n))?;
        let dir = ctx
            .workspace_root
            .join(&ctx.skill_name)
            .join(format!("iteration-{n}"));
        if !checked_path(&ctx.workspace_root, &dir, true)? {
            bail!("not found: {}", dir.display());
        }
        let dir = iteration_dir(&ctx, Some(n))?;
        let (disarmed, errors) = cleanup_selected(&ctx, &dir, args.common.harness.is_some(), now);
        incomplete = !errors.is_empty();
        let status = match (incomplete, disarmed) {
            (true, _) => "write guard cleanup incomplete.".to_owned(),
            (false, 0) => "no write guard found in checked task envs.".to_owned(),
            (false, n) => format!("write guard disarmed in {n} task envs."),
        };
        println!("🧹 Teardown for iteration-{n}: {status}");
        for error in errors {
            eprintln!(
                "⚠ Could not fully check or clean the write guard for iteration-{n}: {error}."
            );
        }
    } else {
        println!("🧹 Teardown found no iteration to disarm.");
    }

    let (ws, deferred) = cleanup_workspace_for_teardown(
        &ctx.workspace_root,
        &ctx.skill_name,
        TeardownScope {
            selected,
            sweep_siblings: explicit.is_none(),
            discard_selected: args.discard,
            selected_inspection_incomplete: incomplete,
        },
    );
    if !ws.removed_iterations.is_empty() || !ws.removed_snapshots.is_empty() {
        println!(
            "   Reclaimed {} workspace iteration(s) and {} reproducible snapshot(s).",
            ws.removed_iterations.len(),
            ws.removed_snapshots.len()
        );
    }
    for name in &ws.discarded_iterations {
        println!("🗑 Discarded {name} (held results that were never promoted).");
    }
    let selectors = command_namespace_args(&ctx);
    for entry in deferred.iter().filter(|entry| !entry.reason.is_empty()) {
        eprintln!("⚠ Could not reclaim {}: {}.", entry.iteration, entry.reason);
    }
    if !ws.kept_iterations.is_empty() {
        eprintln!(
            "⚠ Kept {} workspace iteration(s) with results not yet committed:",
            ws.kept_iterations.len()
        );
        for (n, dir) in &iterations {
            if ws
                .kept_iterations
                .iter()
                .any(|entry| entry.iteration == format!("iteration-{n}"))
            {
                report_retained(&ctx, dir, *n, true, now, &selectors);
            }
        }
        eprintln!(
            "   Commit them, e.g.:\n     eval-magic promote-baseline{selectors} --iteration <N>\n   or throw one away:\n     eval-magic teardown{selectors} --iteration <N> --discard\n   Retained task repos may still contain generated dependencies. See eval-magic docs codebase."
        );
    }
    let mut printed_deferred = false;
    for (n, dir) in &iterations {
        let name = format!("iteration-{n}");
        if deferred.iter().any(|entry| entry.iteration == name)
            && !ws
                .kept_iterations
                .iter()
                .any(|entry| entry.iteration == name)
        {
            if !printed_deferred {
                eprintln!("⚠ Deferred workspace cleanup:");
                printed_deferred = true;
            }
            report_retained(&ctx, dir, *n, false, now, &selectors);
        }
    }
    Ok(())
}

pub(super) fn teardown_envs(iteration_dir: &Path) -> io::Result<Vec<PathBuf>> {
    let scope = layout::envs_dir(iteration_dir);
    let root = iteration_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or(iteration_dir);
    if !checked_path(root, iteration_dir, true)? || !checked_path(root, &scope, true)? {
        return Ok(Vec::new());
    }
    let mut envs = Vec::new();
    for entry in fs::read_dir(&scope)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name != "env" && !name.starts_with("env-") {
            continue;
        }
        let path = entry.path();
        if checked_path(&scope, &path, true)? {
            envs.push(path);
        }
    }
    envs.sort();
    Ok(envs)
}

#[derive(Default, Deserialize)]
struct PrepHarness {
    harness: Option<String>,
    harness_file: Option<String>,
    harness_descriptor_digest: Option<String>,
}

impl PrepHarness {
    fn read(dir: &Path) -> anyhow::Result<Self> {
        let path = dir.join("conditions.json");
        if !checked_path(dir, &path, false)? {
            return Ok(Self::default());
        }
        serde_json::from_slice(&fs::read(&path)?)
            .with_context(|| format!("could not read {}", path.display()))
    }

    fn file(&self) -> anyhow::Result<Option<&str>> {
        let Some(file) = self.harness_file.as_deref() else {
            return Ok(None);
        };
        let path = Path::new(file);
        if !path.is_absolute() || !fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
            bail!("recorded harness descriptor unavailable: {file}");
        }
        Ok(Some(file))
    }

    fn resolve(&self, dir: &Path, default: Harness, explicit: bool) -> anyhow::Result<Harness> {
        let file = self.file()?;
        if file.is_some() && (self.harness.is_none() || self.harness_descriptor_digest.is_none()) {
            bail!("recorded harness descriptor has incomplete provenance");
        }
        let prepared = self.harness.as_deref().map(Harness::resolve).transpose()?;
        let harness = if explicit {
            default
        } else {
            prepared.unwrap_or(default)
        };
        if let Some(prepared) = prepared.filter(|prepared| *prepared != harness) {
            bail!("this iteration was prepared with {}", prepared.name());
        }
        if let Some(digest) = &self.harness_descriptor_digest
            && (prepared.is_none()
                || (digest != &descriptor_digest(harness)
                    && !same_cleanup_layout(dir, digest, harness)?))
        {
            bail!(
                "could not verify the prep-time harness descriptor for {}",
                harness.name()
            );
        }
        Ok(harness)
    }
}

fn same_cleanup_layout(dir: &Path, digest: &str, harness: Harness) -> anyhow::Result<bool> {
    #[derive(Deserialize)]
    struct DispatchLayout {
        harness_descriptor: serde_json::Value,
    }

    let path = dir.join("dispatch.json");
    if !checked_path(dir, &path, false)? {
        return Ok(false);
    }
    let DispatchLayout {
        harness_descriptor: frozen,
    } = serde_json::from_slice(&fs::read(path)?)?;
    let registered = descriptor_value_for(harness);
    // The prepared descriptor is data here. Only compare fields that locate files
    // touched by guard or staged-skill cleanup.
    Ok(digest == fnv1a_hex(&serde_json::to_vec(&frozen)?)
        && ["label", "skills_dir", "additional_project_skill_dirs"]
            .iter()
            .all(|field| frozen[*field] == registered[*field])
        && ["engine", "hooks_file", "plugin_file"]
            .iter()
            .all(|field| frozen["guard"][*field] == registered["guard"][*field]))
}

fn cleanup_selected(
    ctx: &RunContext,
    dir: &Path,
    explicit: bool,
    now: i64,
) -> (usize, Vec<String>) {
    let prepared = (|| {
        let envs = teardown_envs(dir)?;
        let harness = PrepHarness::read(dir)?.resolve(dir, ctx.harness, explicit)?;
        Ok::<_, anyhow::Error>((envs, harness))
    })();
    let (envs, harness) = match prepared {
        Ok(value) => value,
        Err(e) => return (0, vec![format!("{e:#}")]),
    };
    let mut disarmed = 0;
    let mut errors = Vec::new();
    for env in envs {
        let result = (|| -> anyhow::Result<()> {
            let adapter = adapter_for(harness);
            if let Some(dir) = adapter.skills_dir(&env) {
                checked_path(&env, &dir.join(STAGED_SIBLING_MANIFEST), false)?;
                for root in adapter.project_skill_dirs(&env) {
                    checked_path(&env, &root, true)?;
                }
            }
            disarmed += usize::from(sandbox::teardown_guard_checked(&env, now)?);
            if adapter.skills_dir(&env).is_some() {
                cleanup_staged_skills(&env, harness)?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            errors.push(format!("{}: {e:#}", env.display()));
        }
    }
    (disarmed, errors)
}

fn report_retained(ctx: &RunContext, dir: &Path, n: u32, kept: bool, now: i64, selectors: &str) {
    let name = format!("iteration-{n}");
    let runbook = dir.join("RUNBOOK.md");
    let mut state = sandbox::GuardDiskState::default();
    if let Ok(envs) = teardown_envs(dir) {
        for env in envs {
            state.include(sandbox::guard_disk_state(&env, now));
        }
    } else {
        state.unknown += 1;
    }
    let prep = matches!(checked_path(&ctx.workspace_root, dir, true), Ok(true))
        .then(|| PrepHarness::read(dir).ok())
        .flatten();
    if prep
        .as_ref()
        .is_none_or(|p| p.resolve(dir, ctx.harness, false).is_err())
    {
        state.unknown += 1;
    }
    let mut details = vec![if kept {
        "unpromoted results".to_owned()
    } else {
        "left untouched (prepared run or inspection incomplete)".to_owned()
    }];
    if state.active > 0 {
        details.push(format!(
            "{} markers with active=true, of which {} expired",
            state.active, state.expired
        ));
    } else if state.unknown == 0 || state.checked > 0 {
        details.push("no active guard markers found".to_owned());
    }
    if state.unknown > 0 {
        details.push(format!(
            "marker status unknown for {} path(s)",
            state.unknown
        ));
    }
    eprintln!("     - {name} ({})", details.join(", "));

    if state.active > 0 || state.has_manifest {
        let recover = prep.as_ref().and_then(|p| {
            let harness = p.harness.as_deref()?;
            let file = p.file().ok()?;
            if file.is_none() && p.resolve(dir, ctx.harness, false).is_err() {
                return None;
            }
            let file = file.map_or_else(String::new, |file| {
                format!(" --harness-file {}", shell_quote_arg(file))
            });
            Some(format!(
                "{selectors}{file} --iteration {n} --harness {}",
                shell_quote_arg(harness)
            ))
        });
        if let Some(target) = recover {
            let command = if kept {
                format!("eval-magic teardown{target}")
            } else {
                let dir = shell_quote_arg(&artifact_path(dir));
                format!("(cd {dir} && eval-magic teardown-guard{target})")
            };
            eprintln!("   After {name} has stopped, run:\n     {command}");
        } else {
            eprintln!(
                "   After {name} has stopped, check {} for the original harness descriptor and pass --iteration {n}.",
                runbook.display()
            );
        }
    } else if state.unknown > 0 {
        eprintln!(
            "   Inspect {name} using {} before cleanup.",
            runbook.display()
        );
    }
}
