//! Phase 2 — create the iteration dir, (re)stage the condition skills + their
//! siblings, and resolve the shared dispatch-prompt inputs.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::adapters::adapter_for;
use crate::core::fs::copy_entry_materialized;
use crate::core::{RunContext, layout};
use crate::pipeline::CALIBRATION_FIXTURES_DIR;
use crate::sandbox::guard_profiles::{detect_profiles, expand_policy};
use crate::sandbox::teardown_guard;

use super::super::RunError;
use super::super::dispatch::get_skill_description;
use super::super::overlays::copy_overlay_files;
use super::super::staging::{
    StageSiblingOpts, StageSkillOpts, cleanup_staged_skills, exclude_codebase_skill_sources,
    sibling_links_into_subject, stage_sibling_skills, stage_sibling_skills_excluding,
    stage_skill_for_harness, validate_entry_name,
};
use super::envs::{EnvLayoutInput, env_targets};
use super::storage::{Budget, PendingCopies};
use super::{Resolved, RunOptions, Staged, StagedTreatmentSkill, skills_copy_root};

pub(super) struct StagingPlan {
    a: Vec<StagedTreatmentSkill>,
    b: Vec<StagedTreatmentSkill>,
}

/// Resolve once before the dry-run boundary. Duplicate destinations would
/// otherwise look like re-staging the same entry and overwrite the first copy.
pub(super) fn plan(
    ctx: &RunContext,
    opts: &RunOptions,
    r: &Resolved,
) -> Result<StagingPlan, RunError> {
    if opts.stage_name.is_some() && r.skill.multi {
        return Err(RunError::msg(
            "--stage-name is only supported for a single skill under test",
        ));
    }

    if opts.stage_name.is_some()
        && !opts.no_stage
        && r.skill_path_a.is_some()
        && r.skill_path_b.is_some()
    {
        return Err(RunError::msg(
            "--stage-name is only supported when exactly one condition stages the skill (e.g. --mode new-skill); both conditions stage here.",
        ));
    }

    let adapter = adapter_for(ctx.harness);
    let resolve = |condition: &str, paths: &[(String, String)]| {
        let mut destinations = HashMap::new();
        if !opts.no_stage {
            for sibling in &r.skill.siblings {
                validate_entry_name(sibling)?;
                destinations.insert(sibling.clone(), sibling.clone());
            }
        }
        let key = layout::blind_key(&r.iteration_dir, condition);
        let mut roster = Vec::with_capacity(paths.len());
        for (name, _) in paths {
            let slug = if opts.no_stage {
                None
            } else {
                let slug = if let Some(explicit) = opts.stage_name {
                    explicit.to_string()
                } else if opts.neutral_prompt {
                    name.clone()
                } else {
                    adapter.staged_slug(layout::STAGED_SKILL_PREFIX, r.iteration, &key, name)
                };
                validate_entry_name(&slug)?;
                adapter.validate_stage_name(&slug).map_err(RunError::msg)?;
                if let Some(other) = destinations.insert(slug.clone(), name.clone()) {
                    return Err(RunError::msg(format!(
                        "skills '{other}' and '{name}' both stage as '{slug}'"
                    )));
                }
                Some(slug)
            };
            roster.push(StagedTreatmentSkill {
                name: name.clone(),
                slug,
            });
        }
        Ok(roster)
    };
    Ok(StagingPlan {
        a: resolve(r.cond_a, &r.skill_paths_a)?,
        b: resolve(r.cond_b, &r.skill_paths_b)?,
    })
}

pub(super) fn stage_conditions(
    ctx: &RunContext,
    opts: &RunOptions,
    r: &Resolved,
    plan: StagingPlan,
) -> Result<Staged, RunError> {
    let mut pending = PendingCopies::default();
    if opts.codex_git_writes {
        pending.start_iteration(&r.iteration_dir)?;
    } else {
        fs::create_dir_all(&r.iteration_dir)?;
    }
    // Before anything reads a skill: the copy every condition stages from. Made
    // even under `--no-stage`, where the dispatch prompt inlines the skill body
    // by reading the same path.
    let skills = materialize_skills(ctx, r)?;
    let frozen_evals_dir = materialize_suite(ctx, r)?;
    if !r.skill.multi {
        let subject = r.skill.subject().expect("a scalar treatment has a subject");
        fs::copy(
            skills.join(subject).join("SKILL.md"),
            r.iteration_dir.join("skill-snapshot.md"),
        )?;
    }

    let bootstrap_content = match &ctx.bootstrap_path {
        Some(path) => Some(fs::read_to_string(path)?),
        None => None,
    };

    // Sibling skill `(name, description)`, env-independent. `build` resolves each
    // path per env. Empty when --no-stage.
    let sibling_meta: Vec<(String, String)> = if opts.no_stage {
        Vec::new()
    } else {
        r.skill
            .siblings
            .iter()
            .map(|name| {
                (
                    name.clone(),
                    get_skill_description(&skills.join(name).join("SKILL.md")),
                )
            })
            .collect()
    };

    // Scanned once from the materialized copy every environment stages siblings
    // from (`r.skill.siblings` is empty under --no-stage or without --skill-dir).
    let sibling_sources: Vec<(String, PathBuf)> = r
        .skill
        .siblings
        .iter()
        .map(|name| (name.clone(), skills.join(name)))
        .collect();
    let warnings: Vec<String> = r
        .skill
        .treatments
        .iter()
        .flat_map(|skill| sibling_links_into_subject(&skills.join(&skill.name), &sibling_sources))
        .collect();

    // The environments to stage: one per (group, condition), each with only its
    // condition's skill and its eval's overlay files.
    let targets = env_targets(&EnvLayoutInput {
        iteration_dir: &r.iteration_dir,
        groups: &r.groups,
        cond_a: r.cond_a,
        cond_b: r.cond_b,
        skill_path_a: r.skill_path_a.as_deref(),
        skill_path_b: r.skill_path_b.as_deref(),
    });

    let subject_slug = |roster: &[StagedTreatmentSkill]| {
        roster
            .iter()
            .find(|skill| Some(skill.name.as_str()) == r.skill.subject())
            .and_then(|skill| skill.slug.clone())
    };
    let StagingPlan {
        a: cond_a_skills,
        b: cond_b_skills,
    } = plan;
    let cond_a_slug = subject_slug(&cond_a_skills);
    let cond_b_slug = subject_slug(&cond_b_skills);
    // Private copies need the combined budget for all selected sources
    // before the first task. Other runs still materialize on first use.
    let mut materialized: HashMap<String, PathBuf> = HashMap::new();
    let mut budget = if opts.codex_git_writes {
        for codebase in &r.codebases {
            materialize_codebase(
                &r.iteration_dir,
                codebase,
                &mut materialized,
                Some(&mut pending),
            )?;
        }
        let plan = Budget::plan(r, Some(&materialized))
            .map_err(|err| RunError::msg(format!("cannot budget private Git storage: {err:#}")))?;
        Some(plan)
    } else {
        None
    };
    let mut guard_policies = HashMap::new();
    let mut private_git = HashMap::new();
    let mut codebase_shadow_sources = HashMap::new();
    let evaluated_names = r
        .skill
        .treatments
        .iter()
        .map(|skill| skill.name.as_str())
        .chain(r.skill.siblings.iter().map(String::as_str))
        .chain(
            cond_a_skills
                .iter()
                .chain(&cond_b_skills)
                .filter_map(|skill| skill.slug.as_deref()),
        )
        .collect::<Vec<_>>();

    for target in &targets {
        let codebase = r.codebase_for(&target.eval_ids)?;
        if let Some(budget) = &mut budget {
            budget
                .before_copy(&codebase.key)
                .map_err(|err| RunError::msg(format!("{err:#}")))?;
        }
        // Disarm a prior run's guard before re-staging, so a crashed run can't leave
        // the write-blocking hook armed across runs. Created unconditionally — even
        // under --no-stage, each env's overlays still land here.
        teardown_guard(&target.root);

        if target.root.exists() && adapter_for(ctx.harness).skills_dir(&target.root).is_some() {
            // Undo only runner-owned staging/exclusion from the reused environment
            // before it is reused or replaced. Never run this legacy cleanup
            // against a freshly provisioned codebase: it may legitimately own
            // a directory whose name uses the historical staging prefix.
            cleanup_staged_skills(&target.root, ctx.harness)?;
        }
        if target.root.exists() {
            // An explicit `--iteration N` rebuild would otherwise lay a fresh
            // codebase over the last run's tree, including whatever the previous
            // agent left behind. Start from nothing instead.
            fs::remove_dir_all(&target.root)?;
        }
        // The codebase goes down first: staged skills and the `files` overlay are
        // both applied *on top* of it. Every environment is provisioned from the
        // iteration's single cached materialization. Only agents with write
        // access to Git metadata need private copies of hard-linked objects.
        let source_tree = if opts.codex_git_writes {
            pending.track(&target.root);
            materialized[&codebase.key].clone()
        } else {
            materialize_codebase(&r.iteration_dir, codebase, &mut materialized, None)?
        };
        crate::source::provision_env(&codebase.source, &source_tree, &target.root)
            .map_err(|error| RunError::msg(error.to_string()))?;
        if opts.codex_git_writes {
            private_git.insert(
                target.root.clone(),
                super::super::codex_git::prepare(&target.root)?,
            );
        }
        // The guard's denial message and the dispatch prompt both send the agent
        // here for temporary files, so it has to exist whether or not the run is
        // guarded. The directory is already git-excluded.
        fs::create_dir_all(target.root.join(crate::sandbox::TASK_SCRATCH_DIR))?;

        let inventoried = super::shadow_preflight::scan_codebase_skill_sources(
            &target.root,
            ctx.harness,
            &evaluated_names,
        );
        if codebase.declared.exclude_skill_sources() {
            exclude_codebase_skill_sources(&target.root, ctx.harness)?;
        } else if !inventoried.is_empty() {
            codebase_shadow_sources.insert(target.root.clone(), inventoried);
        }

        if !opts.no_stage && ctx.stage_siblings {
            let treatment_names = r
                .skill
                .treatments
                .iter()
                .map(|skill| skill.name.clone())
                .collect::<Vec<_>>();
            let sibling_opts = StageSiblingOpts {
                skill_under_test: &treatment_names[0],
                skills_source_dir: &skills,
                repo_root: &target.root,
                harness: ctx.harness,
            };
            if treatment_names.len() == 1 {
                stage_sibling_skills(&sibling_opts)?;
            } else {
                stage_sibling_skills_excluding(&sibling_opts, &treatment_names)?;
            }
        }

        for (condition, _) in &target.conditions {
            let (paths, roster) = if *condition == r.cond_a {
                (&r.skill_paths_a, &cond_a_skills)
            } else {
                (&r.skill_paths_b, &cond_b_skills)
            };
            for ((_, path), skill) in paths.iter().zip(roster) {
                let Some(slug) = skill.slug.as_deref() else {
                    continue;
                };
                stage_skill_for_harness(&StageSkillOpts {
                    content: &fs::read_to_string(path)?,
                    slug,
                    repo_root: &target.root,
                    assets_dir: Path::new(path).parent(),
                    refuse_overwrite: opts.stage_name.is_some(),
                    harness: ctx.harness,
                })?;
            }
        }

        // Apply this eval's authored files on top of the staged codebase.
        for eval_id in &target.eval_ids {
            if let Some(ev) = r.selected_evals.iter().find(|e| &e.id == eval_id) {
                copy_overlay_files(ev, &frozen_evals_dir, &target.root)?;
            }
        }

        let eval = target
            .eval_ids
            .first()
            .and_then(|eval_id| r.selected_evals.iter().find(|eval| &eval.id == eval_id))
            .expect("canonical task environments contain one selected eval");
        let policy = match eval.guard.as_ref() {
            Some(policy) => expand_policy(policy),
            None => {
                let profiles = detect_profiles(&target.root)?;
                expand_policy(&crate::core::GuardPolicyConfig {
                    profiles,
                    ..crate::core::GuardPolicyConfig::default()
                })
            }
        }
        .map_err(|message| RunError::msg(format!("eval '{}': {message}", eval.id)))?;
        guard_policies.insert(target.root.clone(), policy);
    }

    if let Some(budget) = budget {
        budget
            .check_remaining()
            .map_err(|err| RunError::msg(format!("{err:#}")))?;
    }
    pending.keep();
    Ok(Staged {
        cond_a_slug,
        cond_b_slug,
        cond_a_skills,
        cond_b_skills,
        sibling_meta,
        warnings,
        bootstrap_content,
        guard_policies,
        private_git,
        codebase_shadow_sources,
    })
}

/// Copy the skill under test and its recorded sibling roster into the iteration.
///
/// The resolver is not asked to materialize this: it would hand back a Git
/// repository, and what a skill needs is the working tree as it sits — the
/// uncommitted edit is usually the thing under test. The roster comes from the
/// resolution rather than a fresh scan, so what the artifacts claim and what the
/// environments hold cannot drift apart.
fn materialize_skills(ctx: &RunContext, r: &Resolved) -> Result<PathBuf, RunError> {
    let root = skills_copy_root(&r.iteration_dir);
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(&root)?;
    for name in r
        .skill
        .treatments
        .iter()
        .map(|skill| &skill.name)
        .chain(r.skill.siblings.iter())
    {
        copy_skill_dir(&ctx.skill_dir.join(name), &root.join(name), &root)?;
    }
    Ok(root)
}

/// The suite every environment's overlays come from: the iteration's frozen copy.
///
/// A skill's own suite is already frozen inside the skill copy ([`materialize_skills`]). A
/// standalone suite (`--evals-dir`) is copied to [`layout::suite_copy_dir`] the same way, minus
/// its `.git`, its calibration fixtures and whatever holds the iteration (see
/// [`copy_skill_dir`]).
fn materialize_suite(ctx: &RunContext, r: &Resolved) -> Result<PathBuf, RunError> {
    if ctx.suite_name.is_none() {
        return Ok(skills_copy_root(&r.iteration_dir)
            .join(&ctx.skill_name)
            .join("evals"));
    }
    let dest = layout::suite_copy_dir(&r.iteration_dir);
    if dest.exists() {
        fs::remove_dir_all(&dest)?;
    }
    fs::create_dir_all(&dest)?;
    for entry in fs::read_dir(&ctx.evals_dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        if name == ".git" || name == CALIBRATION_FIXTURES_DIR || r.iteration_dir.starts_with(&path)
        {
            continue;
        }
        copy_entry_materialized(&path, &dest.join(name))?;
    }
    Ok(dest)
}

/// Copy one skill directory, minus its `.git`, its calibration fixtures and
/// whatever holds `root`.
///
/// The fixtures carry every `expected_points` a calibration judge is measured
/// against. A judge can read this copy and nothing reads the fixtures from it
/// (`calibrate` takes them from the live skill tree), so they stay out.
///
/// A skill can be a repository root of its own; carrying the object store would
/// copy a history nothing here reads and that staging would then have to filter
/// out of every environment.
///
/// The `root` exclusion is what keeps the copy from swallowing itself.
/// `--workspace-dir` may legitimately point inside the skill tree — at
/// `.eval-magic` from inside a skill, say — and copying the directory the copy
/// is being written into recurses until the path length gives out. Testing
/// containment rather than matching a name covers every spelling the operator
/// can choose.
fn copy_skill_dir(source: &Path, dest: &Path, root: &Path) -> Result<(), RunError> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_name() == ".git" || root.starts_with(&path) {
            continue;
        }
        copy_entry_materialized(&path, &dest.join(entry.file_name()))?;
    }
    let fixtures = dest.join("evals").join(CALIBRATION_FIXTURES_DIR);
    match fs::symlink_metadata(&fixtures) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(&fixtures)?,
        Ok(_) => fs::remove_file(&fixtures)?,
        Err(_) => {}
    }
    Ok(())
}

/// The materialized tree for `codebase`, creating it on first use.
///
/// One materialization per distinct codebase per iteration; every environment
/// is then provisioned from it ([`crate::source::provision_env`] — a local
/// clone while the host allows the hard link, a copy otherwise). Materializing
/// per environment instead would mean one network round trip per
/// `(group, condition, run)` cell.
fn materialize_codebase(
    iteration_dir: &Path,
    codebase: &super::RunCodebase,
    materialized: &mut HashMap<String, PathBuf>,
    pending: Option<&mut PendingCopies>,
) -> Result<PathBuf, RunError> {
    if let Some(existing) = materialized.get(&codebase.key) {
        return Ok(existing.clone());
    }
    let tree = iteration_dir.join(".codebase").join(&codebase.key);
    if tree.exists() {
        fs::remove_dir_all(&tree)?;
    }
    if let Some(copies) = pending {
        copies.track(&tree);
    }
    crate::source::materialize(&codebase.source, &tree)
        .map_err(|error| RunError::msg(error.to_string()))?;
    materialized.insert(codebase.key.clone(), tree.clone());
    Ok(tree)
}
