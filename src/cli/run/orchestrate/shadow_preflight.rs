//! Assemble the harness-neutral skill-shadow report across every comparison cell.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::adapters::skill_shadow::{
    PluginShadowArtifact, PluginShadowReport, ShadowAppearance, ShadowFindingClass,
    ShadowNamespace, ShadowPreflightState, ShadowRelation, ShadowResolution, ShadowRoot,
    ShadowRootScope, ShadowSource, format_isolated_shadow_notice,
    format_shadow_banner_with_verification,
};
use crate::adapters::{HarnessAdapter, adapter_for};
use crate::core::fs::artifact_path;
use crate::core::{Harness, RunContext};
use crate::pipeline::shadow_verification::write_verified;

use super::envs::EnvTarget;
use super::{Resolved, RunOptions, Staged};
use crate::cli::run::RunError;

/// Inventory evaluated skill names from every project root the selected harness
/// discovers. This runs immediately after codebase provisioning, before opt-in
/// exclusion or eval staging can remove/replace a source.
pub(super) fn scan_codebase_skill_sources(
    repo_root: &Path,
    harness: Harness,
    evaluated_names: &[&str],
) -> Vec<ShadowSource> {
    let adapter = adapter_for(harness);
    let native = adapter.skills_dir(repo_root);
    let evaluated = evaluated_names.iter().copied().collect::<BTreeSet<_>>();
    let mut sources = Vec::new();
    for root in adapter.project_skill_dirs(repo_root) {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || !path.join("SKILL.md").is_file() {
                continue;
            }
            let folder_name = entry.file_name().to_string_lossy().into_owned();
            let frontmatter_name = frontmatter_name(&path.join("SKILL.md"));
            let Some(skill_name) = frontmatter_name
                .filter(|name| evaluated.contains(name.as_str()))
                .or_else(|| {
                    evaluated
                        .contains(folder_name.as_str())
                        .then_some(folder_name)
                })
            else {
                continue;
            };
            let namespace = project_namespace(&root);
            sources.push(ShadowSource::live_skill(
                skill_name,
                &path,
                ShadowRoot {
                    scope: ShadowRootScope::Project,
                    namespace,
                    plugin: None,
                    path: artifact_path(&root),
                    relation: if native.as_ref() == Some(&root) {
                        ShadowRelation::Native
                    } else {
                        ShadowRelation::CrossHarness
                    },
                },
                format!(
                    "Set `codebase.exclude_skill_sources = true` for this eval, or move or rename '{}'.",
                    path.display()
                ),
            ));
        }
    }
    sources.sort_by(|a, b| {
        (&a.skill_name, &a.discovery_path).cmp(&(&b.skill_name, &b.discovery_path))
    });
    sources
}

fn frontmatter_name(skill_md: &Path) -> Option<String> {
    let raw = fs::read_to_string(skill_md).ok()?;
    let mut lines = raw.lines();
    (lines.next()?.trim() == "---").then_some(())?;
    let mut found = None;
    for line in lines {
        if line.trim() == "---" {
            return found;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim() == "name" {
            let value = value.trim();
            let unquoted = if value.len() >= 2
                && ((value.starts_with('"') && value.ends_with('"'))
                    || (value.starts_with('\'') && value.ends_with('\'')))
            {
                value[1..value.len() - 1].trim()
            } else {
                value
            };
            found = (!unquoted.is_empty()).then(|| unquoted.to_string());
        }
    }
    None
}

fn project_namespace(skills_dir: &Path) -> ShadowNamespace {
    match skills_dir
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
    {
        Some(".claude") => ShadowNamespace::Claude,
        Some(".agents") => ShadowNamespace::Agents,
        Some(".opencode") => ShadowNamespace::Opencode,
        Some(".cline") => ShadowNamespace::Cline,
        Some(".codex") => ShadowNamespace::Codex,
        _ => ShadowNamespace::Unknown,
    }
}

pub(super) fn run(
    ctx: &RunContext,
    opts: &RunOptions,
    r: &Resolved,
    staged: &Staged,
    targets: &[EnvTarget],
) -> Result<(), RunError> {
    let mut names = r
        .skill
        .treatments
        .iter()
        .map(|skill| skill.name.as_str())
        .collect::<Vec<_>>();
    names.extend(r.skill.siblings.iter().map(String::as_str));
    // Scan both arms for a live copy matching a staged identifier. Group it
    // with the subject, retaining its actual runtime ID for transcript checks.
    let aliases: BTreeMap<_, _> = staged
        .cond_a_skills
        .iter()
        .chain(&staged.cond_b_skills)
        .filter_map(|skill| Some((skill.slug.as_deref()?, skill.name.as_str())))
        .filter(|(slug, _)| !names.contains(slug))
        .collect();
    names.extend(aliases.keys().copied());
    let attribute_alias = |source: &mut ShadowSource| {
        if let Some(name) = aliases.get(source.runtime_id.as_str()) {
            source.skill_name = (*name).to_owned();
        }
    };
    let adapter = adapter_for(ctx.harness);
    let expected_cells = targets
        .iter()
        .filter_map(|target| {
            target
                .conditions
                .first()
                .map(|(condition, _)| (target.group_id.clone(), (*condition).to_string()))
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let mut state = ShadowPreflightState::default();
    let mut config_dir = None;
    let mut operator_shadowed_names = BTreeSet::new();
    let mut operator_scans = Vec::with_capacity(targets.len());
    let mut codebase_shadowed_names = BTreeSet::new();
    let mut codebase_scans = Vec::with_capacity(targets.len());
    for target in targets {
        let Some((condition, _)) = target.conditions.first() else {
            continue;
        };
        let appearance = ShadowAppearance {
            group: target.group_id.clone(),
            condition: (*condition).to_string(),
            eval_ids: target.eval_ids.clone(),
            resolution: ShadowResolution::Unknown,
            precedence_rank: None,
        };
        let mut sources = adapter
            .detect_shadowed_skills_with_state(&target.root, &names, &mut state)
            .map(|report| {
                config_dir.get_or_insert(report.config_dir.clone());
                report.into_sources()
            })
            .unwrap_or_default();
        // A namespaced plugin matching only an alias cannot serve the bare ID.
        sources.retain(|source| {
            !aliases.contains_key(source.skill_name.as_str())
                || aliases.contains_key(source.runtime_id.as_str())
        });
        for source in &mut sources {
            attribute_alias(source);
            operator_shadowed_names.insert(source.skill_name.clone());
            source.add_appearance(appearance.clone());
        }
        operator_scans.push((target, appearance.clone(), sources));

        let mut codebase_sources = staged
            .codebase_shadow_sources
            .get(&target.root)
            .cloned()
            .unwrap_or_default();
        omit_sources_displaced_by_staging(ctx, opts, r, staged, target, &mut codebase_sources);
        for source in &mut codebase_sources {
            attribute_alias(source);
            codebase_shadowed_names.insert(source.skill_name.clone());
            source.add_appearance(appearance.clone());
        }
        codebase_scans.push((target, appearance, codebase_sources));
    }

    let status = state.codex_inventory.map(|inventory| inventory.status);
    let shadow_path = r.iteration_dir.join("plugin-shadow.json");
    if operator_shadowed_names.is_empty() && codebase_shadowed_names.is_empty() && status.is_none()
    {
        if opts.iteration.is_some() {
            match fs::remove_file(&shadow_path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        return Ok(());
    }

    let operator_sources = collect_observed_sources(
        ctx,
        opts,
        r,
        staged,
        adapter,
        operator_scans,
        &operator_shadowed_names,
    );
    let codebase_sources = collect_observed_sources(
        ctx,
        opts,
        r,
        staged,
        adapter,
        codebase_scans,
        &codebase_shadowed_names,
    );
    let subject_names = r
        .skill
        .treatments
        .iter()
        .map(|skill| skill.name.as_str())
        .collect::<Vec<_>>();
    let operator_report = if subject_names.len() == 1 {
        PluginShadowReport::from_observed_sources(
            config_dir.clone().unwrap_or_default(),
            operator_sources,
            subject_names[0],
            &expected_cells,
        )
    } else {
        PluginShadowReport::from_observed_sources_for_subjects_with_class(
            config_dir.clone().unwrap_or_default(),
            operator_sources,
            &subject_names,
            &expected_cells,
            ShadowFindingClass::OperatorEnvironment,
        )
    };
    let codebase_report = if subject_names.len() == 1 {
        PluginShadowReport::from_observed_sources_with_class(
            config_dir.clone().unwrap_or_default(),
            codebase_sources,
            subject_names[0],
            &expected_cells,
            ShadowFindingClass::CodebaseSourced,
        )
    } else {
        PluginShadowReport::from_observed_sources_for_subjects_with_class(
            config_dir.clone().unwrap_or_default(),
            codebase_sources,
            &subject_names,
            &expected_cells,
            ShadowFindingClass::CodebaseSourced,
        )
    };
    let mut findings = operator_report.findings.clone();
    findings.extend(codebase_report.findings.clone());
    findings.sort_by(|a, b| {
        let class_key = |class| match class {
            ShadowFindingClass::OperatorEnvironment => 0,
            ShadowFindingClass::CodebaseSourced => 1,
        };
        (class_key(a.class), &a.skill_name).cmp(&(class_key(b.class), &b.skill_name))
    });
    let mut artifact = PluginShadowArtifact::new(
        PluginShadowReport {
            config_dir: config_dir.unwrap_or_default(),
            findings,
        },
        adapter.isolates_live_sources(),
    );
    artifact.codex_plugin_inventory = status;
    let verifies = adapter.surfaces_session_surface();
    write_verified(&shadow_path, &artifact).map_err(|e| RunError::Message(e.to_string()))?;
    if let Some(warning) = status.and_then(|status| status.warning()) {
        eprintln!("⚠ {warning}");
    }
    if artifact.isolates_live_sources {
        if !operator_report.is_empty() {
            eprintln!(
                "{}",
                format_isolated_shadow_notice(&operator_report, verifies)
            );
        }
        if !codebase_report.is_empty() {
            eprintln!(
                "{}",
                format_shadow_banner_with_verification(&codebase_report, verifies)
            );
        }
    } else if !artifact.report.is_empty() {
        eprintln!(
            "{}",
            format_shadow_banner_with_verification(&artifact.report, verifies)
        );
    }
    Ok(())
}

type Scan<'a> = (&'a EnvTarget, ShadowAppearance, Vec<ShadowSource>);

fn collect_observed_sources(
    ctx: &RunContext,
    opts: &RunOptions,
    r: &Resolved,
    staged: &Staged,
    adapter: &dyn HarnessAdapter,
    scans: Vec<Scan<'_>>,
    shadowed_names: &BTreeSet<String>,
) -> Vec<ShadowSource> {
    let mut observed = Vec::new();
    for (target, appearance, mut sources) in scans {
        let Some(skills_dir) = adapter.skills_dir(&target.root) else {
            adapter.resolve_shadow_sources(&target.root, &mut sources);
            observed.extend(sources);
            continue;
        };
        if !opts.no_stage {
            let (condition, _condition_skill_path) = &target.conditions[0];
            for skill in condition_skills(r, staged, condition) {
                if !shadowed_names.contains(&skill.name) {
                    continue;
                }
                if let Some(slug) = &skill.slug {
                    let mut source = ShadowSource::staged(
                        &skill.name,
                        slug,
                        &skills_dir.join(slug),
                        ShadowRoot::staged(&skills_dir),
                    );
                    source.add_appearance(appearance.clone());
                    sources.push(source);
                }
            }
            if ctx.stage_siblings {
                for sibling in &r.skill.siblings {
                    if !shadowed_names.contains(sibling) {
                        continue;
                    }
                    let mut source = ShadowSource::staged(
                        sibling,
                        sibling,
                        &skills_dir.join(sibling),
                        ShadowRoot::staged(&skills_dir),
                    );
                    source.add_appearance(appearance.clone());
                    sources.push(source);
                }
            }
        }
        adapter.resolve_shadow_sources(&target.root, &mut sources);
        observed.extend(sources);
    }
    observed
}

fn condition_skills<'a>(
    r: &Resolved,
    staged: &'a Staged,
    condition: &str,
) -> &'a [super::StagedTreatmentSkill] {
    if condition == r.cond_a {
        &staged.cond_a_skills
    } else if condition == r.cond_b {
        &staged.cond_b_skills
    } else {
        &[]
    }
}

/// A source backed up because staging owns its exact discovery path cannot be
/// loaded during this run. Other project sources remain findings.
fn omit_sources_displaced_by_staging(
    ctx: &RunContext,
    opts: &RunOptions,
    r: &Resolved,
    staged: &Staged,
    target: &EnvTarget,
    sources: &mut Vec<ShadowSource>,
) {
    if opts.no_stage {
        return;
    }
    let adapter = adapter_for(ctx.harness);
    let Some(skills_dir) = adapter.skills_dir(&target.root) else {
        return;
    };
    let mut displaced = BTreeSet::new();
    let (condition, _condition_skill_path) = &target.conditions[0];
    for skill in condition_skills(r, staged, condition) {
        if let Some(slug) = &skill.slug {
            displaced.insert(artifact_path(&skills_dir.join(slug)));
        }
    }
    if ctx.stage_siblings {
        displaced.extend(
            r.skill
                .siblings
                .iter()
                .map(|name| artifact_path(&skills_dir.join(name))),
        );
    }
    sources.retain(|source| !displaced.contains(&source.discovery_path));
}
