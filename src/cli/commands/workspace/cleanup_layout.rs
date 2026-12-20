//! Verify which staging and guard paths an iteration used before teardown.

use std::fs;
use std::path::Path;

use anyhow::{Context, bail};
use serde::Deserialize;

use crate::adapters::registry::{descriptor_digest, descriptor_value_for};
use crate::core::Harness;
use crate::core::fs::{checked_path, fnv1a_hex};
use crate::sandbox;

#[derive(Default, Deserialize)]
pub(super) struct PrepHarness {
    pub(super) harness: Option<String>,
    harness_file: Option<String>,
    harness_descriptor_digest: Option<String>,
}

pub(super) struct CleanupLayout {
    pub(super) harness: Harness,
    pub(super) plugin_file: Option<&'static str>,
}

impl PrepHarness {
    pub(super) fn read(dir: &Path) -> anyhow::Result<Self> {
        let path = dir.join("conditions.json");
        if !checked_path(dir, &path, false)? {
            return Ok(Self::default());
        }
        serde_json::from_slice(&fs::read(&path)?)
            .with_context(|| format!("could not read {}", path.display()))
    }

    pub(super) fn file(&self) -> anyhow::Result<Option<&str>> {
        let Some(file) = self.harness_file.as_deref() else {
            return Ok(None);
        };
        let path = Path::new(file);
        if !path.is_absolute() || !fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
            bail!("recorded harness descriptor unavailable: {file}");
        }
        Ok(Some(file))
    }

    pub(super) fn resolve(
        &self,
        dir: &Path,
        default: Harness,
        explicit: bool,
    ) -> anyhow::Result<CleanupLayout> {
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
        let layout = CleanupLayout {
            harness,
            plugin_file: descriptor_value_for(harness)["guard"]["plugin_file"].as_str(),
        };
        let Some(digest) = &self.harness_descriptor_digest else {
            return Ok(layout);
        };
        if prepared.is_some() {
            if digest == &descriptor_digest(harness) {
                return Ok(layout);
            }
            if let Some(verified) = compatible_cleanup_layout(dir, digest, layout)? {
                return Ok(verified);
            }
        }
        bail!(
            "could not verify the prep-time harness descriptor for {}",
            harness.name()
        )
    }
}

fn compatible_cleanup_layout(
    dir: &Path,
    digest: &str,
    mut layout: CleanupLayout,
) -> anyhow::Result<Option<CleanupLayout>> {
    #[derive(Deserialize)]
    struct DispatchLayout {
        harness_descriptor: serde_json::Value,
    }

    let path = dir.join("dispatch.json");
    if !checked_path(dir, &path, false)? {
        return Ok(None);
    }
    let DispatchLayout {
        harness_descriptor: frozen,
    } = serde_json::from_slice(&fs::read(path)?)?;
    let registered = descriptor_value_for(layout.harness);
    if digest != fnv1a_hex(&serde_json::to_vec(&frozen)?)
        || ["label", "skills_dir", "additional_project_skill_dirs"]
            .iter()
            .any(|field| frozen[*field] != registered[*field])
        || ["engine", "hooks_file"]
            .iter()
            .any(|field| frozen["guard"][*field] != registered["guard"][*field])
    {
        return Ok(None);
    }

    // A saved descriptor can select only a known historical destination.
    // Never pass a path supplied by dispatch.json to the restoration code.
    if frozen["guard"]["plugin_file"] != registered["guard"]["plugin_file"] {
        let legacy = match (
            layout.harness.name(),
            registered["guard"]["engine"].as_str(),
            layout.plugin_file,
        ) {
            ("cline", Some("cline-plugin"), Some(".cline/plugins/write-guard/index.js")) => {
                sandbox::install::LEGACY_CLINE_PLUGIN
            }
            ("opencode", Some("opencode-plugin"), Some(".opencode/plugins/write-guard.js")) => {
                sandbox::install::LEGACY_OPENCODE_PLUGIN
            }
            _ => return Ok(None),
        };
        if frozen["guard"]["plugin_file"] != legacy {
            return Ok(None);
        }
        layout.plugin_file = Some(legacy);
    }
    Ok(Some(layout))
}
