//! A per-invocation Codex guard. Both the Git profile and app-server client
//! use these checks, but only the profile grants additional Git permissions.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{fs, io};

use anyhow::{Context, ensure};
use serde_json::Value;

use super::BUILTIN;
use crate::adapters::cli_command::shell_quote_arg;
use crate::core::{GuardPolicyConfig, STOP_GRACE, fs::checked_path};
use crate::sandbox::{self, GUARD_MARKER};

const SKILLS: &str = ".agents/skills";

fn marker_path(root: &Path) -> PathBuf {
    root.join(SKILLS).join(GUARD_MARKER)
}

fn denial_log(root: &Path) -> PathBuf {
    root.join(sandbox::GUARD_DENIALS_DIR)
        .join(sandbox::GUARD_DENIALS_LOG)
}

/// The runner overwrites both files when arming, then the hook appends denials.
/// Never let either operation write through a link outside the task.
fn checked_file(root: &Path, path: &Path) -> io::Result<bool> {
    let exists = checked_path(root, path, false)?;
    if exists && fs::symlink_metadata(path)?.nlink() != 1 {
        return Err(io::Error::other(format!(
            "shared Codex guard file {}",
            path.display()
        )));
    }
    Ok(exists)
}

/// Stage just the marker and its log. A second hook in .codex/hooks.json
/// would double-log denials when Codex trusts the project.
pub(crate) fn stage_marker(
    root: &Path,
    ttl: Option<Duration>,
    policy: &GuardPolicyConfig,
) -> io::Result<()> {
    checked_file(root, &marker_path(root))?;
    checked_file(root, &denial_log(root))?;
    fs::create_dir_all(root.join(SKILLS))?;
    sandbox::install::write_marker(&marker_path(root), root, ttl, policy, &[])
}

/// Reserve the entire [`STOP_GRACE`] for process-group shutdown before expiry.
fn capped_deadline(deadline: Option<Instant>, expiry: Instant) -> Instant {
    let last_stop = expiry.checked_sub(STOP_GRACE).unwrap_or(expiry);
    deadline.map_or(last_stop, |end| end.min(last_stop))
}

/// Revalidate on every invocation, including resumed turns. Refuse to launch
/// once only the shutdown grace period remains.
pub(crate) fn turn_deadline(
    root: &Path,
    policy: &GuardPolicyConfig,
    deadline: Option<Instant>,
) -> anyhow::Result<Instant> {
    let marker_path = marker_path(root);
    let log = denial_log(root);
    ensure!(
        checked_file(root, &marker_path)? && checked_file(root, &log)?,
        "missing Codex guard marker or denial log"
    );
    let marker = sandbox::read_marker(&marker_path).context("invalid Codex guard marker")?;
    let expires = marker
        .expires_at
        .as_deref()
        .context("missing guard expiry")?;
    let expiry_ms = chrono::DateTime::parse_from_rfc3339(expires)
        .map_err(|e| anyhow::anyhow!("invalid guard expiry: {e}"))?
        .timestamp_millis();
    let now = Instant::now();
    let remaining_ms = expiry_ms - sandbox::now_ms();
    ensure!(
        marker.active == Some(true)
            && remaining_ms > STOP_GRACE.as_millis() as i64
            && marker.allowed_roots.as_deref() == Some(&[root.to_string_lossy().into_owned()][..])
            && marker.guard_policy.as_ref() == Some(policy)
            && marker.denial_log_path.as_deref().map(Path::new) == Some(&log),
        "Codex guard is inactive, expired or inconsistent with the prepared task. Prepare a fresh iteration"
    );
    let expiry = now
        .checked_add(Duration::from_millis(remaining_ms as u64))
        .context("invalid guard expiry")?;
    Ok(capped_deadline(deadline, expiry))
}

pub(crate) fn hook_entry(root: &Path, exe: &Path) -> anyhow::Result<Value> {
    // Build the command from runner paths. Never import commands from
    // project-local hook files into trusted per-invocation configuration.
    let marker = marker_path(root);
    let guard = &BUILTIN["guard"];
    let mut entry: Value = serde_json::from_str(guard["hook_entry"].as_str().unwrap())?;
    entry["matcher"] = guard["matcher"].clone();
    entry["hooks"][0]["command"] = format!(
        "{} guard-codex {}",
        shell_quote_arg(exe.to_str().context("non-UTF-8 runner path")?),
        shell_quote_arg(marker.to_str().context("non-UTF-8 guard path")?)
    )
    .into();
    Ok(entry)
}

pub(crate) fn hook_setting(entry: &Value) -> anyhow::Result<String> {
    Ok(format!(
        "hooks.PreToolUse={}",
        toml::Value::try_from([entry])?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_refuses_shared_marker_or_denial_log_before_writing() {
        for name in [
            ".agents/skills/.write-guard.json",
            ".eval-magic-outputs/guard-denials.jsonl",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("task");
            let target = root.join(name);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            let other = tmp.path().join("other");
            fs::write(&other, "keep").unwrap();
            if let Err(err) = fs::hard_link(&other, &target) {
                crate::core::runtime::report_skip(
                    "staging_refuses_shared_marker_or_denial_log_before_writing",
                    &err.to_string(),
                );
                return;
            }
            assert!(stage_marker(&root, None, &GuardPolicyConfig::default()).is_err());
            assert_eq!(fs::read_to_string(&other).unwrap(), "keep");
        }
    }

    #[test]
    fn staged_guard_declines_a_turn_inside_shutdown_grace() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let policy = GuardPolicyConfig::default();
        stage_marker(root, Some(STOP_GRACE), &policy).unwrap();
        assert!(turn_deadline(root, &policy, None).is_err());
    }

    #[test]
    fn marker_only_staging_leaves_project_hooks_untouched_and_rechecks_policy() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let policy = GuardPolicyConfig::default();
        let project = root.join(".codex/hooks.json");
        fs::create_dir_all(project.parent().unwrap()).unwrap();
        fs::write(&project, "original").unwrap();
        stage_marker(root, None, &policy).unwrap();
        assert_eq!(fs::read_to_string(project).unwrap(), "original");
        assert!(turn_deadline(root, &policy, None).unwrap() > Instant::now());
        let changed = GuardPolicyConfig {
            allow_tools: vec!["other".into()],
            ..policy
        };
        assert!(turn_deadline(root, &changed, None).is_err());
    }

    #[test]
    fn refuses_an_inactive_or_inconsistent_marker_even_on_resume() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let policy = GuardPolicyConfig::default();
        stage_marker(root, None, &policy).unwrap();
        let path = marker_path(root);
        let original: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for (field, wrong) in [
            ("active", Value::Bool(false)),
            ("allowedRoots", serde_json::json!([root, "/other"])),
            ("denialLogPath", "/other".into()),
            ("expiresAt", "2000-01-01T00:00:00Z".into()),
            ("expiresAt", "bad".into()),
            ("guardPolicy", Value::Null),
        ] {
            let mut changed = original.clone();
            changed[field] = wrong;
            crate::core::fs::write_json(&path, &changed).unwrap();
            assert!(turn_deadline(root, &policy, None).is_err(), "{field}");
        }
    }

    #[test]
    fn codex_turn_is_over_by_guard_expiry_even_without_a_timeout() {
        let now = std::time::Instant::now();
        let expiry = now + Duration::from_secs(10);
        let last_stop = expiry - STOP_GRACE;
        assert_eq!(capped_deadline(None, expiry), last_stop);
        assert_eq!(capped_deadline(Some(now), expiry), now);
        assert_eq!(capped_deadline(Some(expiry), expiry), last_stop);
    }
}
