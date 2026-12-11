//! Live-skill shadow detector and resolution for Google Antigravity (`agy`).
//!
//! Workspace customizations are discovered by walking up from the staged env
//! root to the containing `.git` root across `.agents`, `.agent`, `_agents`,
//! and `_agent` (`skills/` and `plugins/`). Personal customizations live under
//! `~/.gemini/config/skills`, `~/.gemini/config/plugins` (gated by
//! `~/.gemini/antigravity-cli/config.json` `plugins.<name>.enabled`), and
//! `~/.agents/skills`, all suppressed when
//! `userSettings.enablePersonalCustomizations` is `false`. On name collisions,
//! workspace (`Project`) sources override personal (`Global`) ones.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::adapters::skill_shadow::{
    PluginShadowReport, ShadowNamespace, ShadowRelation, ShadowRoot, ShadowRootScope, ShadowSource,
    resolve_by_scope_rank,
};

const WORKSPACE_DIRS: [&str; 4] = [".agents", ".agent", "_agents", "_agent"];

fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::home_dir().unwrap_or_default())
}

fn unquote(value: &str) -> &str {
    let value = value.trim();
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        value[1..value.len() - 1].trim()
    } else {
        value
    }
}

fn skill_name_from_dir(skill_dir: &Path) -> Option<String> {
    let skill_md = skill_dir.join("SKILL.md");
    if !skill_md.is_file() {
        return None;
    }
    if let Ok(raw) = fs::read_to_string(&skill_md) {
        let mut lines = raw.lines();
        if lines.next().is_some_and(|l| l.trim() == "---") {
            for line in lines {
                if line.trim() == "---" {
                    break;
                }
                if line.starts_with(' ') || line.starts_with('\t') {
                    continue;
                }
                if let Some((key, value)) = line.split_once(':')
                    && key.trim() == "name"
                {
                    let name = unquote(value);
                    if !name.is_empty() {
                        return Some(name.to_string());
                    }
                }
            }
        }
    }
    skill_dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
}

fn remediation_for(path: &Path, namespace: ShadowNamespace) -> String {
    match namespace {
        ShadowNamespace::Agents => format!(
            "Move or rename the conflicting shared skill directory '{}'.",
            path.display()
        ),
        _ => format!(
            "Disable or move the conflicting customization at '{}'.",
            path.display()
        ),
    }
}

fn scan_skill_root(
    root_dir: &Path,
    scope: ShadowRootScope,
    namespace: ShadowNamespace,
    relation: ShadowRelation,
) -> Vec<ShadowSource> {
    let Ok(entries) = fs::read_dir(root_dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let skill_name = skill_name_from_dir(&path)?;
            Some(ShadowSource::live_skill(
                skill_name,
                &path,
                ShadowRoot {
                    scope,
                    namespace,
                    plugin: None,
                    path: root_dir.to_string_lossy().into_owned(),
                    relation,
                },
                remediation_for(&path, namespace),
            ))
        })
        .collect()
}

fn read_json_file(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn read_plugin_manifest(plugin_dir: &Path) -> Option<Value> {
    read_json_file(&plugin_dir.join(".antigravity-plugin/plugin.json"))
        .or_else(|| read_json_file(&plugin_dir.join("plugin.json")))
}

fn plugin_skill_paths(manifest: &Value) -> Vec<String> {
    match manifest.get("skills") {
        Some(Value::String(path)) if !path.trim().is_empty() => vec![path.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .collect(),
        Some(_) => Vec::new(),
        None => vec!["skills".to_string()],
    }
}

fn push_plugin_skill(
    out: &mut Vec<ShadowSource>,
    plugin_name: &str,
    plugin_dir: &Path,
    skill_dir: &Path,
    scope: ShadowRootScope,
    namespace: ShadowNamespace,
    relation: ShadowRelation,
) {
    let Some(skill_name) = skill_name_from_dir(skill_dir) else {
        return;
    };
    out.push(ShadowSource::live_plugin(
        plugin_name,
        skill_name.clone(),
        skill_name,
        skill_dir,
        ShadowRoot {
            scope,
            namespace,
            plugin: Some(plugin_name.to_string()),
            path: plugin_dir.to_string_lossy().into_owned(),
            relation,
        },
        format!(
            "Disable plugin '{}' or remove skill '{}' inside '{}'.",
            plugin_name,
            skill_dir.display(),
            plugin_dir.display()
        ),
    ));
}

fn scan_plugins_root(
    plugins_dir: &Path,
    scope: ShadowRootScope,
    namespace: ShadowNamespace,
    relation: ShadowRelation,
    cli_config: Option<&Value>,
) -> Vec<ShadowSource> {
    let Ok(entries) = fs::read_dir(plugins_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let plugin_dir = entry.path();
        if !plugin_dir.is_dir() {
            continue;
        }
        let Some(dir_name) = plugin_dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(cfg) = cli_config
            && cfg
                .get("plugins")
                .and_then(|p| p.get(dir_name))
                .and_then(|entry| entry.get("enabled"))
                .and_then(Value::as_bool)
                == Some(false)
        {
            continue;
        }
        let Some(manifest) = read_plugin_manifest(&plugin_dir) else {
            continue;
        };
        let plugin_name = manifest
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(dir_name);
        for rel in plugin_skill_paths(&manifest) {
            let candidate = plugin_dir.join(rel);
            if candidate.join("SKILL.md").is_file() {
                push_plugin_skill(
                    &mut out,
                    plugin_name,
                    &plugin_dir,
                    &candidate,
                    scope,
                    namespace,
                    relation,
                );
                continue;
            }
            if let Ok(skill_entries) = fs::read_dir(&candidate) {
                for skill_entry in skill_entries.flatten() {
                    let skill_dir = skill_entry.path();
                    if skill_dir.is_dir() {
                        push_plugin_skill(
                            &mut out,
                            plugin_name,
                            &plugin_dir,
                            &skill_dir,
                            scope,
                            namespace,
                            relation,
                        );
                    }
                }
            }
        }
    }
    out
}

fn project_ancestors(scan_root: &Path) -> Vec<PathBuf> {
    let Some(repo_root) = scan_root
        .ancestors()
        .find(|path| path.join(".git").exists())
    else {
        return vec![scan_root.to_path_buf()];
    };
    let mut dirs = Vec::new();
    let mut cursor = Some(scan_root);
    while let Some(path) = cursor {
        dirs.push(path.to_path_buf());
        if path == repo_root {
            break;
        }
        cursor = path.parent();
    }
    dirs
}

/// Detect logical eval skill names that Antigravity can also load from live
/// workspace or personal customization roots.
pub fn shadow_preflight(
    scan_root: &Path,
    staged_skill_names: &[&str],
) -> Option<PluginShadowReport> {
    detect_with_home(scan_root, staged_skill_names, &user_home())
}

/// Detect shadow sources using an explicit home directory (test seam).
pub(crate) fn detect_with_home(
    scan_root: &Path,
    staged_skill_names: &[&str],
    home: &Path,
) -> Option<PluginShadowReport> {
    let staged: HashSet<&str> = staged_skill_names.iter().copied().collect();
    let mut sources = Vec::new();

    for ancestor in project_ancestors(scan_root) {
        for base in WORKSPACE_DIRS {
            if !(ancestor == scan_root && base == ".agents") {
                sources.extend(scan_skill_root(
                    &ancestor.join(base).join("skills"),
                    ShadowRootScope::Project,
                    ShadowNamespace::Agents,
                    ShadowRelation::Native,
                ));
            }
            sources.extend(scan_plugins_root(
                &ancestor.join(base).join("plugins"),
                ShadowRootScope::Project,
                ShadowNamespace::Agents,
                ShadowRelation::Native,
                None,
            ));
        }
    }

    let cli_config = read_json_file(&home.join(".gemini/antigravity-cli/config.json"));
    let personal_enabled = cli_config
        .as_ref()
        .and_then(|c| c.get("userSettings"))
        .and_then(|u| u.get("enablePersonalCustomizations"))
        .and_then(Value::as_bool)
        != Some(false);
    if personal_enabled {
        sources.extend(scan_skill_root(
            &home.join(".gemini/config/skills"),
            ShadowRootScope::Global,
            ShadowNamespace::Antigravity,
            ShadowRelation::Native,
        ));
        sources.extend(scan_skill_root(
            &home.join(".agents/skills"),
            ShadowRootScope::Global,
            ShadowNamespace::Agents,
            ShadowRelation::CrossHarness,
        ));
        sources.extend(scan_plugins_root(
            &home.join(".gemini/config/plugins"),
            ShadowRootScope::Global,
            ShadowNamespace::Antigravity,
            ShadowRelation::Native,
            cli_config.as_ref(),
        ));
    }

    sources.retain(|source| staged.contains(source.skill_name()));
    sources.sort_by(|a, b| {
        (&a.plugin, &a.skill_name, &a.discovery_path).cmp(&(
            &b.plugin,
            &b.skill_name,
            &b.discovery_path,
        ))
    });
    sources.dedup();

    let report =
        PluginShadowReport::from_sources(home.join(".gemini/config").to_string_lossy(), sources);
    (!report.is_empty()).then_some(report)
}

/// Resolve duplicate runtime ids with Antigravity precedence
/// (`Project` workspace customizations override `Global` personal ones).
pub(crate) fn resolve_sources(sources: &mut [ShadowSource]) {
    resolve_by_scope_rank(sources, |scope| match scope {
        ShadowRootScope::Project => 0,
        ShadowRootScope::Global => 1,
        ShadowRootScope::Admin => 2,
        ShadowRootScope::Unknown => 3,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::skill_shadow::{
        ShadowAppearance, ShadowNamespace, ShadowRelation, ShadowResolution, ShadowRoot,
        ShadowRootScope, ShadowSourceKind,
    };
    use serde_json::json;
    use std::fs;
    use tempfile::TempDir;

    fn write_skill(dir: &Path, name_frontmatter: Option<&str>) {
        fs::create_dir_all(dir).unwrap();
        let body = match name_frontmatter {
            Some(name) => format!("---\nname: {name}\ndescription: test\n---\n# body\n"),
            None => "# no frontmatter\n".to_string(),
        };
        fs::write(dir.join("SKILL.md"), body).unwrap();
    }

    fn write_plugin(dir: &Path, manifest_rel: &str, manifest: serde_json::Value) {
        let path = dir.join(manifest_rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, manifest.to_string()).unwrap();
    }

    #[test]
    fn walks_project_ancestors_to_git_root_and_discovers_skills_and_plugins() {
        let outer = TempDir::new().unwrap();
        let above_repo = outer.path().join("above");
        write_skill(&above_repo.join(".agents/skills/target"), Some("target"));

        let repo = above_repo.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        write_skill(&repo.join(".agents/skills/target"), Some("target"));
        write_skill(&repo.join("_agent/skills/other"), None);

        let nested = repo.join("packages/app");
        // Intentionally staged inside scan_root/.agents/skills (skipped as staged dir)
        // vs non-canonical workspace skill & plugin dirs.
        write_skill(&nested.join(".agents/skills/target"), Some("target"));
        write_skill(&nested.join(".agent/skills/target"), Some("target"));

        let plugin_dir = repo.join("_agents/plugins/team-pack");
        write_plugin(
            &plugin_dir,
            ".antigravity-plugin/plugin.json",
            json!({ "name": "team-pack", "skills": ["custom-skills"] }),
        );
        write_skill(&plugin_dir.join("custom-skills/target"), Some("target"));

        let home = outer.path().join("home");
        let report = detect_with_home(&nested, &["target", "other"], &home)
            .expect("project ancestors should produce shadow findings");

        let sources: Vec<&ShadowSource> = report.sources().collect();
        let paths: Vec<&str> = sources.iter().map(|s| s.discovery_path.as_str()).collect();
        assert!(
            !paths.iter().any(|p| p.contains("/above/.agents/")),
            "walk must stop at .git root: {paths:?}"
        );
        assert!(
            !paths
                .iter()
                .any(|p| p == &nested.join(".agents/skills/target").to_string_lossy()),
            "staged scan_root/.agents/skills must be skipped: {paths:?}"
        );
        assert!(
            paths
                .iter()
                .any(|p| p == &repo.join(".agents/skills/target").to_string_lossy()),
            "missing repo .agents/skills/target: {paths:?}"
        );
        assert!(
            paths
                .iter()
                .any(|p| p == &nested.join(".agent/skills/target").to_string_lossy()),
            "missing scan_root .agent/skills/target: {paths:?}"
        );
        assert!(
            paths
                .iter()
                .any(|p| p == &repo.join("_agent/skills/other").to_string_lossy()),
            "missing fallback dir basename skill other: {paths:?}"
        );
        let plugin_source = sources
            .iter()
            .find(|s| s.kind == ShadowSourceKind::Plugin)
            .expect("project plugin skill");
        assert_eq!(plugin_source.plugin.as_deref(), Some("team-pack"));
        assert_eq!(plugin_source.skill_name, "target");
        assert_eq!(plugin_source.root.scope, ShadowRootScope::Project);
    }

    #[test]
    fn scans_global_skills_and_plugins_respecting_enabled_and_personal_flags() {
        let tmp = TempDir::new().unwrap();
        let scan_root = tmp.path().join("workspace");
        fs::create_dir_all(&scan_root).unwrap();
        let home = tmp.path().join("home");

        write_skill(&home.join(".gemini/config/skills/target"), Some("target"));
        write_skill(&home.join(".agents/skills/target"), Some("target"));

        let enabled_plugin = home.join(".gemini/config/plugins/enabled-plug");
        write_plugin(
            &enabled_plugin,
            "plugin.json",
            json!({ "name": "enabled-plug" }),
        );
        write_skill(&enabled_plugin.join("skills/target"), Some("target"));
        write_skill(&enabled_plugin.join("skills/unrelated"), Some("unrelated"));

        let disabled_plugin = home.join(".gemini/config/plugins/disabled-plug");
        write_plugin(
            &disabled_plugin,
            ".antigravity-plugin/plugin.json",
            json!({ "name": "disabled-plug" }),
        );
        write_skill(&disabled_plugin.join("skills/target"), Some("target"));

        let cli_cfg = home.join(".gemini/antigravity-cli/config.json");
        fs::create_dir_all(cli_cfg.parent().unwrap()).unwrap();
        fs::write(
            &cli_cfg,
            json!({
                "plugins": {
                    "disabled-plug": { "enabled": false }
                }
            })
            .to_string(),
        )
        .unwrap();

        let report =
            detect_with_home(&scan_root, &["target"], &home).expect("global shadows found");
        let sources: Vec<&ShadowSource> = report.sources().collect();
        assert_eq!(sources.len(), 3, "{sources:?}");
        assert!(
            sources
                .iter()
                .all(|s| s.skill_name == "target" && s.root.scope == ShadowRootScope::Global)
        );
        assert!(sources.iter().any(|s| {
            s.root.namespace == ShadowNamespace::Antigravity
                && s.root.relation == ShadowRelation::Native
                && s.kind == ShadowSourceKind::Skill
        }));
        assert!(sources.iter().any(|s| {
            s.root.namespace == ShadowNamespace::Agents
                && s.root.relation == ShadowRelation::CrossHarness
        }));
        assert!(sources.iter().any(|s| {
            s.kind == ShadowSourceKind::Plugin && s.plugin.as_deref() == Some("enabled-plug")
        }));

        // Disabling enablePersonalCustomizations suppresses all global roots.
        fs::write(
            &cli_cfg,
            json!({
                "userSettings": { "enablePersonalCustomizations": false }
            })
            .to_string(),
        )
        .unwrap();
        assert!(detect_with_home(&scan_root, &["target"], &home).is_none());
    }

    #[test]
    fn resolves_project_sources_ahead_of_global_sources() {
        let mut staged = ShadowSource::staged(
            "target",
            "target",
            Path::new("/work/.agents/skills/target"),
            ShadowRoot::staged(Path::new("/work/.agents/skills")),
        );
        staged.appearances.push(ShadowAppearance {
            group: "g".to_string(),
            condition: "with_skill".to_string(),
            eval_ids: vec!["e1".to_string()],
            resolution: ShadowResolution::Unknown,
            precedence_rank: None,
        });

        let mut global = ShadowSource::live_skill(
            "target",
            Path::new("/home/.gemini/config/skills/target"),
            ShadowRoot {
                scope: ShadowRootScope::Global,
                namespace: ShadowNamespace::Antigravity,
                plugin: None,
                path: "/home/.gemini/config/skills".to_string(),
                relation: ShadowRelation::Native,
            },
            "remove it",
        );
        global.appearances.push(ShadowAppearance {
            group: "g".to_string(),
            condition: "without_skill".to_string(),
            eval_ids: vec!["e1".to_string()],
            resolution: ShadowResolution::Unknown,
            precedence_rank: None,
        });

        let mut sources = vec![global, staged];
        resolve_sources(&mut sources);

        assert_eq!(
            sources[0].appearances[0].resolution,
            ShadowResolution::Shadowed
        );
        assert_eq!(sources[0].appearances[0].precedence_rank, Some(1));
        assert_eq!(
            sources[1].appearances[0].resolution,
            ShadowResolution::Selected
        );
        assert_eq!(sources[1].appearances[0].precedence_rank, Some(0));
    }
}
