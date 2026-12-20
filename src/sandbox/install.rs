//! Shared write-guard arm/disarm machinery.
//!
//! The descriptor-driven engine in `crate::adapters::guard` installs each
//! harness's native hook surface using the marker/manifest helpers here. The
//! marker lists the allowed roots; arming also initializes a privacy-safe raw
//! denial log under the guarded task env, and disarming preserves that evidence.
//! The original hook or plugin surface is backed up verbatim in a manifest so
//! [`teardown_guard`] restores it exactly.
//!
//! The hook command points at the running binary (`std::env::current_exe`), so
//! there is no separate hook script to ship and no interpreter to select.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::adapters::adapter_for;
use crate::core::fs::{checked_path, write_json};
use chrono::{DateTime, SecondsFormat};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::core::{GuardPolicyConfig, Harness};

use super::now_ms;
use super::{GuardMarker, guard::read_marker, marker_is_armed};

/// Marker file (under the staged skills dir) that arms the guard.
pub const GUARD_MARKER: &str = ".write-guard.json";
/// Manifest recording what install changed, so teardown can restore it.
pub const GUARD_MANIFEST: &str = ".write-guard-manifest.json";
// Restoration only. New installs take their destinations from the descriptors.
pub(crate) const LEGACY_CLINE_PLUGIN: &str = ".cline/plugins/slow-powers-eval-guard/index.js";
pub(crate) const LEGACY_OPENCODE_PLUGIN: &str = ".opencode/plugins/slow-powers-eval-guard.js";

/// Per-task raw denial log directory, relative to the guarded eval root.
pub(crate) const GUARD_DENIALS_DIR: &str = ".eval-magic-outputs";
/// Per-task raw denial log filename.
pub(crate) const GUARD_DENIALS_LOG: &str = "guard-denials.jsonl";

/// Default lifetime of an armed guard. Bounds how long a crashed run's hook can
/// linger before it is treated as expired (see `super::decide`).
pub(crate) const GUARD_TTL: Duration = Duration::from_secs(6 * 60 * 60); // 6h

/// Restoration record written beside the marker. The field names are the
/// on-disk manifest format — keep them stable so older manifests stay readable.
#[derive(Debug, Serialize, Deserialize)]
struct GuardManifest {
    created_at: String,
    settings_path: String,
    settings_existed: bool,
    settings_backup: Option<String>,
    marker_path: String,
}

/// Format epoch milliseconds as `2026-06-08T12:00:00.000Z` — RFC 3339 with
/// millisecond precision, the timestamp format every artifact uses.
pub(crate) fn iso_millis(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Lexically absolutize a path (no disk access, no symlink resolution) for the
/// allowed-roots list.
fn absolutize(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// The guard's allowed write roots: the isolated env (`stage_root`, the
/// agent-under-test's cwd) first, then any `extra_roots` the harness declares.
/// The staged skills dir and the per-task outputs dir both live *inside*
/// `stage_root`, so that root covers every legitimate agent write into the
/// task. Scoping to the env — not the parent `.eval-magic/` or the host temp
/// directory — keeps the guard boundary identical to the isolation boundary:
/// the agent can't write to a sibling env or the iteration's meta tree.
/// eval-magic's own above-env writes (e.g. `benchmark.json`) are not gated
/// here: they run as non-mutating `eval-magic` subprocesses the guard's Bash
/// classifier passes. An extra root is a harness's own bookkeeping outside the
/// env — the plan file Claude Code writes in plan mode — which a denial would
/// distort rather than protect.
fn marker_allowed_roots(stage_root: &Path, extra_roots: &[PathBuf]) -> Vec<String> {
    std::iter::once(stage_root)
        .chain(extra_roots.iter().map(PathBuf::as_path))
        .map(|root| absolutize(root).display().to_string())
        .collect()
}

/// Write the guard marker that arms the hook for `stage_root`. The guard is a
/// no-op until this marker exists and is unexpired, so the hook is inert
/// outside an active run. `ttl` overrides the default 6h lifetime.
pub(crate) fn write_marker(
    marker_path: &Path,
    stage_root: &Path,
    ttl: Option<Duration>,
    guard_policy: &GuardPolicyConfig,
    extra_allowed_roots: &[PathBuf],
) -> io::Result<()> {
    let expires_ms = now_ms() + ttl.unwrap_or(GUARD_TTL).as_millis() as i64;
    let denial_log_path = absolutize(&stage_root.join(GUARD_DENIALS_DIR).join(GUARD_DENIALS_LOG));
    if let Some(parent) = denial_log_path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Re-arming starts a fresh observation window for this task. Teardown
    // intentionally leaves this evidence file in place.
    fs::write(&denial_log_path, "")?;
    write_json(
        marker_path,
        &json!({
            "active": true,
            "allowedRoots": marker_allowed_roots(stage_root, extra_allowed_roots),
            "expiresAt": iso_millis(expires_ms),
            "denialLogPath": denial_log_path,
            "guardPolicy": guard_policy,
        }),
    )
}

/// Write the restoration manifest recording what install changed.
pub(crate) fn write_manifest(
    manifest_path: &Path,
    settings_path: &Path,
    settings_existed: bool,
    settings_backup: Option<String>,
    marker_path: &Path,
) -> io::Result<()> {
    let manifest = GuardManifest {
        created_at: iso_millis(now_ms()),
        settings_path: settings_path.display().to_string(),
        settings_existed,
        settings_backup,
        marker_path: marker_path.display().to_string(),
    };
    write_json(manifest_path, &manifest)
}

/// Disarm the guard: restore the original harness hook file (or delete it if we
/// created it) and remove the marker + manifest, for every harness's skills
/// dir. Safe to call when no guard is installed. Returns true if a guard was
/// found and torn down.
pub fn teardown_guard(stage_root: &Path) -> bool {
    let mut torn = false;
    for harness in Harness::known() {
        let adapter = crate::adapters::adapter_for(harness);
        // A harness without a skills dir cannot host a guard (descriptor
        // validation rejects the combination), so there is nothing to sweep.
        if let Some(skills_dir) = adapter.skills_dir(stage_root) {
            torn |= teardown_guard_from_skills_dir(stage_root, &skills_dir, false).unwrap_or(false);
        }
        if let Some(hook_dir) = adapter.guard_hook_cleanup_dir(stage_root) {
            let _ = prune_if_empty(&hook_dir);
        }
    }
    torn
}

/// True when any harness has a live guard marker under `stage_root`.
pub(crate) fn guard_is_armed(stage_root: &Path) -> bool {
    let now = now_ms();
    Harness::known().any(|harness| {
        crate::adapters::adapter_for(harness)
            .skills_dir(stage_root)
            .is_some_and(|skills_dir| {
                let marker_path = skills_dir.join(GUARD_MARKER);
                marker_is_armed(read_marker(&marker_path).as_ref(), now)
            })
    })
}

#[derive(Default)]
pub(crate) struct GuardDiskState {
    pub active: usize,
    pub expired: usize,
    pub present: usize,
    pub unknown: usize,
    pub has_manifest: bool,
    pub checked: usize,
}

impl GuardDiskState {
    pub(crate) fn include(&mut self, other: Self) {
        self.active += other.active;
        self.expired += other.expired;
        self.present += other.present;
        self.unknown += other.unknown;
        self.has_manifest |= other.has_manifest;
        self.checked += other.checked;
    }
}

pub(crate) fn guard_disk_state(stage_root: &Path, now_ms: i64) -> GuardDiskState {
    scan_guard(stage_root, now_ms, None).0
}

fn guard_skills_dirs(root: &Path) -> BTreeSet<PathBuf> {
    Harness::known()
        .filter_map(|h| adapter_for(h).skills_dir(root))
        .collect()
}

fn scan_guard(
    root: &Path,
    now_ms: i64,
    plugin_file: Option<&str>,
) -> (GuardDiskState, Vec<String>) {
    let mut state = GuardDiskState::default();
    let mut unsafe_paths = Vec::new();
    for dir in guard_skills_dirs(root) {
        let marker = dir.join(GUARD_MARKER);
        let manifest = dir.join(GUARD_MANIFEST);
        match checked_path(root, &dir, true) {
            Ok(false) => {
                state.checked += 1;
                continue;
            }
            Ok(true) => {}
            Err(e) => {
                state.unknown += 1;
                unsafe_paths.push(e.to_string());
                continue;
            }
        }
        match checked_path(root, &marker, false) {
            Ok(true) => {
                state.present += 1;
                match fs::read(&marker) {
                    Ok(bytes) => match serde_json::from_slice::<GuardMarker>(&bytes) {
                        Ok(parsed) => {
                            state.checked += 1;
                            if parsed.active == Some(true) {
                                state.active += 1;
                                state.expired +=
                                    usize::from(!marker_is_armed(Some(&parsed), now_ms));
                            }
                        }
                        Err(_) => state.unknown += 1,
                    },
                    Err(e) => {
                        state.unknown += 1;
                        unsafe_paths.push(format!("{}: {e}", marker.display()));
                    }
                }
            }
            Ok(false) => state.checked += 1,
            Err(e) => {
                state.unknown += 1;
                unsafe_paths.push(e.to_string());
            }
        }
        match checked_path(root, &manifest, false) {
            Ok(false) => {}
            Ok(true) => {
                state.has_manifest = true;
                let parsed = (|| -> anyhow::Result<()> {
                    let record: GuardManifest = serde_json::from_slice(&fs::read(&manifest)?)?;
                    let settings = Path::new(&record.settings_path);
                    if let Some(plugin) = plugin_file
                        && settings != root.join(plugin)
                    {
                        anyhow::bail!("guard plugin path differs from the prepared descriptor");
                    }
                    if Path::new(&record.marker_path) != marker
                        || settings == marker
                        || settings == manifest
                        || (record.settings_existed && record.settings_backup.is_none())
                    {
                        anyhow::bail!("unexpected restoration paths or missing settings backup");
                    }
                    if !checked_path(root, settings, false)?
                        && record.settings_existed
                        && !checked_path(root, settings.parent().unwrap_or(root), true)?
                    {
                        anyhow::bail!("settings parent is missing");
                    }
                    Ok(())
                })();
                if let Err(e) = parsed {
                    state.unknown += 1;
                    unsafe_paths.push(format!("{}: {e}", manifest.display()));
                }
            }
            Err(e) => {
                state.unknown += 1;
                unsafe_paths.push(e.to_string());
            }
        }
    }
    (state, unsafe_paths)
}

pub(crate) fn teardown_guard_checked(
    root: &Path,
    now_ms: i64,
    plugin_file: Option<&str>,
) -> anyhow::Result<bool> {
    let (before, unsafe_paths) = scan_guard(root, now_ms, plugin_file);
    if !unsafe_paths.is_empty() {
        anyhow::bail!("{}", unsafe_paths.join(", "));
    }
    if before.present == 0 && !before.has_manifest {
        return Ok(false);
    }
    let hook_dirs: Vec<_> = Harness::known()
        .filter_map(|h| adapter_for(h).guard_hook_cleanup_dir(root))
        .collect();
    for dir in &hook_dirs {
        checked_path(root, dir, true)?;
    }
    for dir in guard_skills_dirs(root) {
        teardown_guard_from_skills_dir(root, &dir, true)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", dir.display())))?;
    }
    for dir in hook_dirs {
        prune_if_empty(&dir)?;
    }
    let after = guard_disk_state(root, now_ms);
    if after.present != 0 || after.has_manifest || after.unknown != 0 {
        anyhow::bail!(
            "marker or restoration manifest remains in {}",
            root.display()
        );
    }
    Ok(true)
}

fn teardown_guard_from_skills_dir(
    root: &Path,
    skills_dir: &Path,
    checked: bool,
) -> io::Result<bool> {
    let manifest_path = skills_dir.join(GUARD_MANIFEST);
    let marker_path = skills_dir.join(GUARD_MARKER);
    let manifest_text = match fs::read_to_string(&manifest_path) {
        Ok(text) => text,
        Err(e) if checked && e.kind() != io::ErrorKind::NotFound => return Err(e),
        Err(_) => {
            if checked {
                return remove_guard_file(&marker_path);
            }
            let existed = marker_path.exists();
            if existed {
                let _ = fs::remove_file(&marker_path);
            }
            return Ok(existed);
        }
    };
    let manifest = match serde_json::from_str::<GuardManifest>(&manifest_text) {
        Ok(manifest) => manifest,
        Err(e) if checked => return Err(e.into()),
        Err(_) => {
            let _ = fs::remove_file(&manifest_path);
            let _ = fs::remove_file(&marker_path);
            return Ok(true);
        }
    };
    let settings = Path::new(&manifest.settings_path);
    if !checked
        && [LEGACY_OPENCODE_PLUGIN, LEGACY_CLINE_PLUGIN]
            .iter()
            .any(|file| settings.ends_with(file))
    {
        if settings != root.join(LEGACY_CLINE_PLUGIN)
            && settings != root.join(LEGACY_OPENCODE_PLUGIN)
        {
            return Err(io::Error::other("unexpected legacy guard plugin path"));
        }
        checked_path(root, settings, false)?;
    }
    let restored = match (manifest.settings_existed, &manifest.settings_backup) {
        (true, Some(backup)) => fs::write(&manifest.settings_path, backup),
        _ => remove_guard_file(Path::new(&manifest.settings_path)).map(|_| ()),
    };
    // Cline plugins own a directory per plugin. The descriptor now points
    // to a different directory, so ordinary hook pruning misses this one.
    if restored.is_ok()
        && !manifest.settings_existed
        && settings == root.join(LEGACY_CLINE_PLUGIN)
        && let Some(parent) = settings.parent()
    {
        prune_if_empty(parent)?;
    }
    if checked {
        restored?;
        remove_guard_file(Path::new(&manifest.marker_path))?;
        remove_guard_file(&manifest_path)?;
    } else {
        let _ = restored;
        let _ = fs::remove_file(&manifest.marker_path);
        let _ = fs::remove_file(&manifest_path);
    }
    Ok(true)
}

fn remove_guard_file(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn prune_if_empty(dir: &Path) -> io::Result<()> {
    if dir.exists() && fs::read_dir(dir)?.next().is_none() {
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    struct Case {
        _tmp: TempDir,
        stage_root: PathBuf,
    }

    /// The marker path as it appears *inside* a JSON string value. Serializing
    /// it keeps the expectation valid JSON even when the path contains bytes
    /// that need escaping.
    fn json_string_body(path: &Path) -> String {
        let quoted = serde_json::to_string(&path.to_string_lossy()).unwrap();
        quoted[1..quoted.len() - 1].to_string()
    }

    fn setup() -> Case {
        let tmp = TempDir::new().unwrap();
        let stage_root = tmp.path().join("stage");
        fs::create_dir_all(&stage_root).unwrap();
        Case {
            _tmp: tmp,
            stage_root,
        }
    }

    #[test]
    fn teardown_is_a_safe_no_op_when_nothing_is_installed() {
        let c = setup();
        assert!(!teardown_guard(&c.stage_root));
    }

    #[test]
    fn teardown_sweeps_stray_marker_without_manifest() {
        let c = setup();
        // A stray marker (no manifest) in any harness's skills dir must still
        // be swept so the guard can't stay armed.
        for skills_dir in [
            c.stage_root.join(".claude").join("skills"),
            c.stage_root.join(".opencode").join("skills"),
        ] {
            fs::create_dir_all(&skills_dir).unwrap();
            let marker = skills_dir.join(GUARD_MARKER);
            fs::write(&marker, "{}").unwrap();
            assert!(teardown_guard(&c.stage_root));
            assert!(!marker.exists(), "stray marker at {marker:?} was not swept");
        }
    }

    /// Byte-pin of a fresh Claude hook file: armed envs and their backups are an
    /// on-disk compatibility surface, so the merged settings must keep this exact
    /// 2-space-pretty shape, key order, and trailing newline.
    #[test]
    fn claude_install_writes_this_exact_hook_file() {
        let c = setup();
        let adapter = crate::adapters::adapter_for(Harness::resolve("claude-code").unwrap());
        let marker = adapter
            .install_guard(
                &c.stage_root,
                Path::new("/g/eval-magic"),
                None,
                &Default::default(),
            )
            .unwrap();

        let settings =
            fs::read_to_string(c.stage_root.join(".claude").join("settings.local.json")).unwrap();
        let expected = format!(
            r#"{{
  "hooks": {{
    "PreToolUse": [
      {{
        "matcher": "^Write$|^Edit$|^MultiEdit$|^NotebookEdit$|^Bash$|^EnterWorktree$|^mcp__",
        "hooks": [
          {{
            "type": "command",
            "command": "\"/g/eval-magic\" guard \"{marker}\""
          }}
        ]
      }}
    ]
  }}
}}
"#,
            marker = json_string_body(&marker)
        );
        assert_eq!(settings, expected);
    }

    /// Byte-pin of a fresh Codex hook file — same compatibility contract as the
    /// Claude pin, plus the Codex-only `timeout`/`statusMessage` keys.
    #[test]
    fn codex_install_writes_this_exact_hook_file() {
        let c = setup();
        let adapter = crate::adapters::adapter_for(Harness::resolve("codex").unwrap());
        let marker = adapter
            .install_guard(
                &c.stage_root,
                Path::new("/g/eval-magic"),
                None,
                &Default::default(),
            )
            .unwrap();

        let hooks = fs::read_to_string(c.stage_root.join(".codex").join("hooks.json")).unwrap();
        let expected = format!(
            r#"{{
  "hooks": {{
    "PreToolUse": [
      {{
        "matcher": "^Bash$|^apply_patch$|^Edit$|^Write$",
        "hooks": [
          {{
            "type": "command",
            "command": "\"/g/eval-magic\" guard-codex \"{marker}\"",
            "timeout": 30,
            "statusMessage": "Checking eval write boundary"
          }}
        ]
      }}
    ]
  }}
}}
"#,
            marker = json_string_body(&marker)
        );
        assert_eq!(hooks, expected);
    }

    #[test]
    fn guard_is_armed_detects_claude_or_codex_marker() {
        let c = setup();
        let exe = Path::new("/g/eval-magic");
        let claude = crate::adapters::adapter_for(Harness::resolve("claude-code").unwrap());
        claude
            .install_guard(&c.stage_root, exe, None, &Default::default())
            .unwrap();
        assert!(guard_is_armed(&c.stage_root));
        teardown_guard(&c.stage_root);
        assert!(!guard_is_armed(&c.stage_root));

        let codex = crate::adapters::adapter_for(Harness::resolve("codex").unwrap());
        codex
            .install_guard(&c.stage_root, exe, None, &Default::default())
            .unwrap();
        assert!(guard_is_armed(&c.stage_root));
        teardown_guard(&c.stage_root);
        assert!(!guard_is_armed(&c.stage_root));

        let antigravity = crate::adapters::adapter_for(Harness::resolve("antigravity").unwrap());
        antigravity
            .install_guard(&c.stage_root, exe, None, &Default::default())
            .unwrap();
        assert!(guard_is_armed(&c.stage_root));
        teardown_guard(&c.stage_root);
        assert!(!guard_is_armed(&c.stage_root));
    }

    /// Byte-pin of a fresh Antigravity hook file plus non-destructive teardown
    /// alongside existing workspace keys in `.agents/hooks.json`.
    #[test]
    fn antigravity_install_writes_this_exact_hook_file() {
        let c = setup();
        let agents_dir = c.stage_root.join(".agents");
        fs::create_dir_all(&agents_dir).unwrap();
        fs::write(
            agents_dir.join("hooks.json"),
            r#"{"custom":{"PreToolUse":[]}}"#,
        )
        .unwrap();

        let adapter = crate::adapters::adapter_for(Harness::resolve("antigravity").unwrap());
        let marker = adapter
            .install_guard(
                &c.stage_root,
                Path::new("/g/eval-magic"),
                None,
                &Default::default(),
            )
            .unwrap();

        let hooks = fs::read_to_string(agents_dir.join("hooks.json")).unwrap();
        let expected = format!(
            r#"{{
  "custom": {{
    "PreToolUse": []
  }},
  "write-guard": {{
    "PreToolUse": [
      {{
        "matcher": "edit_file|multi_replace_file_content|notebook_edit|replace_file_content|run_command|write_file|write_to_file",
        "hooks": [
          {{
            "type": "command",
            "command": "\"/g/eval-magic\" guard-hook --harness antigravity \"{marker}\"",
            "timeout": 30
          }}
        ]
      }}
    ]
  }}
}}
"#,
            marker = json_string_body(&marker)
        );
        assert_eq!(hooks, expected);

        teardown_guard(&c.stage_root);
        let restored = fs::read_to_string(agents_dir.join("hooks.json")).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&restored).unwrap(),
            serde_json::json!({"custom": {"PreToolUse": []}})
        );
    }
}
