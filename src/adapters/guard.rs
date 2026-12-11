//! The write-guard engine: install + verdict rendered from a descriptor's
//! `[guard]` data block, with the install side selected by the block's
//! `engine` discriminator.
//!
//! `json-hooks` (Claude Code, Codex) merges one PreToolUse hook entry (the
//! descriptor's `hook_entry` JSON template) into the harness's hook-config
//! file (`hooks_file`). `opencode-plugin` stages an embedded JS project
//! plugin whole at `plugin_file` — OpenCode auto-loads project plugins by
//! directory convention, and the plugin blocks a tool call by throwing the
//! deny verdict's reason. `cline-plugin` stages the embedded plugin as a
//! directory's `index.js` under `.cline/plugins/` — Cline auto-loads project
//! plugin directories, and the plugin's `beforeTool` hook blocks by returning
//! the verdict's reason as `{skip: true, reason}`. All arms stage the
//! marker/manifest via [`crate::sandbox::install`]. The verdict side is
//! shared: it feeds a hook payload through the shared arbiter
//! ([`crate::sandbox::decide`]) and serializes the descriptor's
//! `verdict_template` on deny. Template key order
//! is authored in the descriptor and serialized verbatim (`serde_json` keeps
//! insertion order), so verdict bytes and hook-file shape are pinned by data,
//! not code.
//!
//! Guard blocks exist only in embedded built-in descriptors — the guard fails
//! open, so [`super::descriptor::layers::check_user_layer_restrictions`] bars
//! user layers from declaring one.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::core::fs::write_json;
use crate::sandbox::decide::{GuardMarker, decide_with_cwd};
use crate::sandbox::install::{
    GUARD_MANIFEST, GUARD_MARKER, iso_millis, write_manifest, write_marker,
};
use crate::sandbox::{
    GuardDenialRecord, bounded_command, command_arg, is_shell_tool, now_ms, parse_tool_call,
};

use super::descriptor::{GuardEngine, GuardSection, subst};

/// Arm the write guard: marker + manifest under `skills_dir` (absolute,
/// resolved by the caller), then the engine-specific hook surface. Returns
/// the staged marker path. `extra_allowed_roots` are allowed beside the env
/// itself — the plan file a harness writes in plan mode, when it declares one.
///
/// Template parse failures panic (`expect`): descriptor validation proved the
/// templates at load time, and arming runs in the orchestrator where a loud
/// failure beats a silently unarmed guard.
pub(crate) fn install_guard(
    guard: &GuardSection,
    skills_dir: &Path,
    stage_root: &Path,
    guard_exe: &Path,
    ttl: Option<Duration>,
    guard_policy: &crate::core::GuardPolicyConfig,
    extra_allowed_roots: &[PathBuf],
) -> io::Result<PathBuf> {
    fs::create_dir_all(skills_dir)?;

    let marker_path = skills_dir.join(GUARD_MARKER);
    write_marker(
        &marker_path,
        stage_root,
        ttl,
        guard_policy,
        extra_allowed_roots,
    )?;

    match guard.engine {
        GuardEngine::JsonHooks => {
            install_json_hooks(guard, skills_dir, stage_root, guard_exe, &marker_path)
        }
        GuardEngine::OpencodePlugin => {
            install_opencode_plugin(guard, skills_dir, stage_root, guard_exe, &marker_path)
        }
        GuardEngine::ClinePlugin => {
            install_cline_plugin(guard, skills_dir, stage_root, guard_exe, &marker_path)
        }
    }
}

/// The embedded OpenCode project plugin. The `{exe}`/`{marker}` placeholders
/// substitute as JSON string literals (a JSON string is a valid JS string
/// literal), so any exe/marker path characters survive without hand-escaping.
/// The file's exact bytes are pinned in this module's tests — the staged
/// plugin is an on-disk contract.
const OPENCODE_GUARD_PLUGIN_TEMPLATE: &str =
    include_str!("../../harnesses/opencode-guard-plugin.js");

/// The opencode-plugin arm: the embedded JS template with `{exe}`/`{marker}`
/// substituted, staged whole at the descriptor's `plugin_file`. No merge —
/// OpenCode auto-loads project plugins by directory convention, and the
/// plugin blocks by throwing, so the file *is* the hook surface.
fn install_opencode_plugin(
    guard: &GuardSection,
    skills_dir: &Path,
    stage_root: &Path,
    guard_exe: &Path,
    marker_path: &Path,
) -> io::Result<PathBuf> {
    let plugin_path = resolve_rel(
        stage_root,
        guard
            .plugin_file
            .as_deref()
            .expect("guard.plugin_file is declared (proven at descriptor load)"),
    );
    if let Some(parent) = plugin_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let plugin_existed = plugin_path.exists();
    let backup = if plugin_existed {
        Some(fs::read_to_string(&plugin_path)?)
    } else {
        None
    };

    let exe = serde_json::to_string(&guard_exe.display().to_string())
        .expect("a path string serializes as JSON");
    let marker = serde_json::to_string(&marker_path.display().to_string())
        .expect("a path string serializes as JSON");
    let plugin = subst(
        OPENCODE_GUARD_PLUGIN_TEMPLATE,
        &[("exe", &exe), ("marker", &marker)],
    );
    fs::write(&plugin_path, plugin)?;

    write_manifest(
        &skills_dir.join(GUARD_MANIFEST),
        &plugin_path,
        plugin_existed,
        backup,
        marker_path,
    )?;

    Ok(marker_path.to_path_buf())
}

/// The embedded Cline project plugin. The `{exe}`/`{marker}` placeholders
/// substitute as JSON string literals (a JSON string is a valid JS string
/// literal), so any exe/marker path characters survive without hand-escaping.
/// The file's exact bytes are pinned in this module's tests — the staged
/// plugin is an on-disk contract.
const CLINE_GUARD_PLUGIN_TEMPLATE: &str = include_str!("../../harnesses/cline-guard-plugin.js");

/// The cline-plugin arm: the embedded JS template with `{exe}`/`{marker}`
/// substituted, staged whole at the descriptor's `plugin_file`. Cline
/// auto-loads project plugin *directories* from `.cline/plugins/` (a bare
/// `index.js` is discovered without a package.json; loose files at the
/// plugins root are ignored — 3.0.53 spike-verified), and the plugin's
/// `beforeTool` hook blocks by returning `{skip: true, reason}`, so the file
/// *is* the hook surface.
fn install_cline_plugin(
    guard: &GuardSection,
    skills_dir: &Path,
    stage_root: &Path,
    guard_exe: &Path,
    marker_path: &Path,
) -> io::Result<PathBuf> {
    let plugin_path = resolve_rel(
        stage_root,
        guard
            .plugin_file
            .as_deref()
            .expect("guard.plugin_file is declared (proven at descriptor load)"),
    );
    if let Some(parent) = plugin_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let plugin_existed = plugin_path.exists();
    let backup = if plugin_existed {
        Some(fs::read_to_string(&plugin_path)?)
    } else {
        None
    };

    let exe = serde_json::to_string(&guard_exe.display().to_string())
        .expect("a path string serializes as JSON");
    let marker = serde_json::to_string(&marker_path.display().to_string())
        .expect("a path string serializes as JSON");
    let plugin = subst(
        CLINE_GUARD_PLUGIN_TEMPLATE,
        &[("exe", &exe), ("marker", &marker)],
    );
    fs::write(&plugin_path, plugin)?;

    write_manifest(
        &skills_dir.join(GUARD_MANIFEST),
        &plugin_path,
        plugin_existed,
        backup,
        marker_path,
    )?;

    Ok(marker_path.to_path_buf())
}

/// The json-hooks arm: one hook entry merged into the descriptor's
/// `hooks_file`.
fn install_json_hooks(
    guard: &GuardSection,
    skills_dir: &Path,
    stage_root: &Path,
    guard_exe: &Path,
    marker_path: &Path,
) -> io::Result<PathBuf> {
    let hooks_path = resolve_rel(
        stage_root,
        guard
            .hooks_file
            .as_deref()
            .expect("guard.hooks_file is declared (proven at descriptor load)"),
    );
    if let Some(parent) = hooks_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let hooks_existed = hooks_path.exists();
    let backup = if hooks_existed {
        Some(fs::read_to_string(&hooks_path)?)
    } else {
        None
    };

    // Start from the existing hook config (or an empty object), preserving key
    // order, then append the rendered hook entry.
    let mut config: Value = backup
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_else(|| json!({}));
    let exe = guard_exe.display().to_string();
    let marker = marker_path.display().to_string();
    let command = subst(
        guard
            .command_template
            .as_deref()
            .expect("guard.command_template is declared (proven at descriptor load)"),
        &[("exe", &exe), ("marker", &marker)],
    );
    let mut entry: Value = serde_json::from_str(
        guard
            .hook_entry
            .as_deref()
            .expect("guard.hook_entry is declared (proven at descriptor load)"),
    )
    .expect("guard.hook_entry parses as JSON (proven at descriptor load)");
    substitute_strings(
        &mut entry,
        &[
            (
                "matcher",
                guard
                    .matcher
                    .as_deref()
                    .expect("guard.matcher is declared (proven at descriptor load)"),
            ),
            ("command", &command),
        ],
    );

    let hooks_key = guard.hooks_key.as_deref().unwrap_or("hooks");
    let hooks = config
        .as_object_mut()
        .expect("hook config root is a JSON object")
        .entry(hooks_key)
        .or_insert_with(|| json!({}));
    let pre = hooks
        .as_object_mut()
        .expect("hooks is a JSON object")
        .entry("PreToolUse")
        .or_insert_with(|| json!([]));
    pre.as_array_mut()
        .expect("PreToolUse is an array")
        .push(entry);
    write_json(&hooks_path, &config)?;

    write_manifest(
        &skills_dir.join(GUARD_MANIFEST),
        &hooks_path,
        hooks_existed,
        backup,
        marker_path,
    )?;

    Ok(marker_path.to_path_buf())
}

/// Evaluate a PreToolUse hook `payload` against `marker`. Returns the deny
/// verdict to print on stdout (the descriptor's `verdict_template` with
/// `{reason}` filled), or `None` to allow (print nothing). Every error path —
/// empty/malformed payload, unrenderable template — fails open: the hook must
/// never brick a session.
pub(crate) fn guard_verdict(
    guard: &GuardSection,
    harness: &str,
    payload: &str,
    marker: Option<GuardMarker>,
) -> Option<String> {
    let call = parse_tool_call(payload)?;
    let process_cwd = std::env::current_dir().unwrap_or_default();
    let timestamp_ms = now_ms();
    let evaluation = decide_with_cwd(
        &call.tool_name,
        &call.tool_input,
        marker.as_ref(),
        timestamp_ms,
        call.cwd.as_deref().unwrap_or(&process_cwd),
    );
    if evaluation.decision.allow {
        return None;
    }
    let reason = evaluation.decision.reason.unwrap_or_default();
    if let Some(log_path) = marker.as_ref().and_then(|m| m.denial_log_path.as_deref()) {
        let mut input_keys = call
            .tool_input
            .as_object()
            .map(|input| input.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        input_keys.sort();
        let command = is_shell_tool(&call.tool_name)
            .then(|| command_arg(&call.tool_input))
            .flatten()
            .map(bounded_command);
        let record = GuardDenialRecord {
            timestamp: iso_millis(timestamp_ms),
            harness: harness.to_string(),
            tool: call.tool_name,
            reason: reason.clone(),
            resolved_targets: evaluation.resolved_targets,
            input_keys,
            command,
        };
        // Observability must never weaken enforcement: a missing/unwritable log
        // still returns the original block verdict.
        let _ = append_guard_denial(Path::new(log_path), &record);
    }
    let mut verdict: Value = serde_json::from_str(&guard.verdict_template).ok()?;
    substitute_strings(&mut verdict, &[("reason", &reason)]);
    serde_json::to_string(&verdict).ok()
}

fn append_guard_denial(path: &Path, record: &GuardDenialRecord) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    let mut line = serde_json::to_vec(record)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    line.push(b'\n');
    file.write_all(&line)
}

/// The env-relative file this guard engine stages: the merged hook config for
/// `json-hooks`, the project plugin for the plugin engines. One place decides
/// it, so a new engine cannot teach half the codebase where its file lives.
pub(crate) fn guard_staged_file(guard: &GuardSection) -> Option<&str> {
    match guard.engine {
        GuardEngine::JsonHooks => guard.hooks_file.as_deref(),
        GuardEngine::OpencodePlugin | GuardEngine::ClinePlugin => guard.plugin_file.as_deref(),
    }
}

/// The hook-surface dir the install created outside the skills dir, which
/// teardown prunes when restoring the original file leaves it empty. Derived
/// from the data: the engine's staged file's parent dir (`hooks_file` for
/// json-hooks, `plugin_file` for opencode-plugin), unless the file is at the
/// env root (nothing to prune) or the parent is the skills dir or an ancestor
/// of it (staging already owns that tree).
pub(crate) fn hook_cleanup_dir(
    guard: &GuardSection,
    skills_dir_rel: Option<&str>,
    stage_root: &Path,
) -> Option<PathBuf> {
    let hook_file = guard_staged_file(guard)?;
    let (parent, _) = hook_file.rsplit_once('/')?;
    if let Some(skills) = skills_dir_rel {
        // Component-wise ancestry: `.a` owns `.a/b/skills` but not `.ab/skills`.
        let is_ancestor = skills == parent
            || skills
                .strip_prefix(parent)
                .is_some_and(|rest| rest.starts_with('/'));
        if is_ancestor {
            return None;
        }
    }
    Some(resolve_rel(stage_root, parent))
}

/// True when any *string value* in `value` contains `token`. Descriptor
/// validation uses this to prove template placeholders sit where
/// [`substitute_strings`] will actually reach them (keys are never
/// substituted).
pub(crate) fn any_string_value_contains(value: &Value, token: &str) -> bool {
    match value {
        Value::String(s) => s.contains(token),
        Value::Array(items) => items.iter().any(|v| any_string_value_contains(v, token)),
        Value::Object(map) => map.values().any(|v| any_string_value_contains(v, token)),
        _ => false,
    }
}

/// Substitute `{token}` placeholders in every string value of `value`,
/// in place. Substituting after parsing (rather than into the template text)
/// lets values carry quotes without JSON-escaping concerns — the serializer
/// escapes them, exactly as `json!` used to.
fn substitute_strings(value: &mut Value, vars: &[(&str, &str)]) {
    match value {
        Value::String(s) if s.contains('{') => {
            *s = subst(s, vars);
        }
        Value::Array(items) => {
            for item in items {
                substitute_strings(item, vars);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                substitute_strings(item, vars);
            }
        }
        _ => {}
    }
}

/// Resolve a `/`-separated descriptor-relative path under `root` — the same
/// idiom as [`super::descriptor_adapter::DescriptorAdapter::skills_dir`].
fn resolve_rel(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .fold(root.to_path_buf(), |path, segment| path.join(segment))
}

#[cfg(test)]
mod cline_plugin_tests;

#[cfg(test)]
mod guard_denial_tests;
#[cfg(test)]
mod tests;
