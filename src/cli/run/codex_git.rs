//! Opt-in local Git writes for guarded Codex agents. The ordinary Codex
//! templates also serve judges and responders, which keep the ordinary sandbox.

mod checkout;

use std::fs;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use serde_json::Value;

use super::{RunError, dispatch::DispatchTask, drive::DispatchEnvelope};
use crate::adapters::{cli_command::shell_quote_arg, registry};
use crate::core::{GuardPolicyConfig, Harness, STOP_GRACE, fs::checked_path};
use crate::sandbox::{self, GUARD_MARKER};

pub(super) use checkout::{Identity, identity, privatize_objects};

const SKILLS: &str = ".agents/skills";

const SLOT: &str = "{codex_git_args}";
const LAUNCH_FIELDS: [&str; 5] = [
    "/skills_dir",
    "/dispatch/exec_template",
    "/dispatch/guard_args",
    "/dispatch/initial_subject",
    "/conversation/resume_exec_template",
];

static BUILTIN: LazyLock<Value> = LazyLock::new(|| {
    toml::from_str(include_str!("../../../harnesses/codex.toml"))
        .expect("built-in Codex descriptor")
});

pub(super) fn check_support(harness: Harness, guarded: bool) -> Result<(), RunError> {
    if harness.name() != "codex" || !guarded {
        return Err(RunError::msg(
            "--codex-git-writes requires a staged, guarded Codex run",
        ));
    }
    let actual = registry::descriptor_value_for(harness);
    for field in LAUNCH_FIELDS {
        if actual.pointer(field) != BUILTIN.pointer(field) {
            return Err(RunError::msg(format!(
                "--codex-git-writes requires the built-in Codex {field}. Remove the launch override or prepare without the flag."
            )));
        }
    }
    Ok(())
}

/// Freeze the role-specific templates at preparation. Codex treats --sandbox
/// and permission profiles as mutually exclusive. Resume takes the profile
/// options on its parent `exec` command.
pub(super) fn configure_agents(descriptor: &mut Value) {
    let dispatch = &mut descriptor["dispatch"];
    let initial = dispatch["exec_template"].as_str().unwrap().to_owned();
    for other in ["judge_exec_template", "responder_exec_template"] {
        if dispatch[other].is_null() {
            dispatch[other] = initial.replace("{guard_args}", "").into();
        }
    }
    dispatch["exec_template"] = initial.replace("--sandbox workspace-write", SLOT).into();
    let resume = &mut descriptor["conversation"]["resume_exec_template"];
    *resume = resume
        .as_str()
        .unwrap()
        .replace("exec resume", "exec {codex_git_args} resume")
        .into();
}

pub(super) fn check_plan(plan: &DispatchEnvelope) -> anyhow::Result<()> {
    let desc = &plan.harness_descriptor;
    let mut expected = BUILTIN.clone();
    configure_agents(&mut expected);
    ensure!(
        plan.codex_git_writes
            && plan.guard
            && desc["label"] == "codex"
            && plan.tasks.iter().all(|t| t.codex_git_dir.is_some())
            && LAUNCH_FIELDS
                .iter()
                .all(|field| desc.pointer(field) == expected.pointer(field)),
        "incomplete --codex-git-writes plan. Prepare a fresh iteration"
    );
    Ok(())
}

/// Only the marker lives in the task. A second hook in .codex/hooks.json
/// would double-log denials when Codex trusts the project.
pub(super) fn stage_marker(
    root: &Path,
    ttl: Option<Duration>,
    policy: &GuardPolicyConfig,
) -> Result<(), RunError> {
    let skills = root.join(SKILLS);
    fs::create_dir_all(&skills)?;
    sandbox::install::write_marker(&skills.join(GUARD_MARKER), root, ttl, policy, &[])?;
    Ok(())
}

/// When to stop a turn so that the agent never runs without a live guard: a harness can take
/// [`STOP_GRACE`] to exit, so the turn has to end that long before the guard expires.
fn turn_deadline(deadline: Option<Instant>, expiry: Instant) -> Option<Instant> {
    let last_stop = expiry.checked_sub(STOP_GRACE).unwrap_or(expiry);
    Some(deadline.map_or(last_stop, |end| end.min(last_stop)))
}

/// Apply permissions last so neither template rendering nor prompt substitution
/// can interpret paths or hook text inside the permission arguments.
pub(super) fn launch(
    iteration: &Path,
    task: &DispatchTask,
    command: String,
    deadline: Option<Instant>,
) -> anyhow::Result<(String, Option<Instant>)> {
    let Some(expected) = &task.codex_git_dir else {
        return Ok((command, deadline));
    };
    ensure!(
        command.matches(SLOT).count() == 1,
        "missing or ambiguous Codex Git permission placeholder"
    );
    let root = Path::new(
        task.eval_root
            .as_deref()
            .context("missing Codex task root")?,
    );
    checkout::verify(iteration, task, root, expected).context("cannot grant Codex Git writes")?;
    let marker_path = root.join(SKILLS).join(GUARD_MARKER);
    let log = root
        .join(sandbox::GUARD_DENIALS_DIR)
        .join(sandbox::GUARD_DENIALS_LOG);
    ensure!(
        checked_path(root, &marker_path, false)? && checked_path(root, &log, false)?,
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
            && remaining_ms > 0
            && marker.allowed_roots.as_deref() == Some(&[root.to_string_lossy().into_owned()][..])
            && marker.guard_policy.as_ref() == Some(&task.guard_policy)
            && marker.denial_log_path.as_deref().map(Path::new) == Some(&log),
        "Codex guard is inactive, expired or inconsistent with the prepared task. Prepare a fresh iteration"
    );
    let expiry = now
        .checked_add(Duration::from_millis(remaining_ms as u64))
        .context("invalid guard expiry")?;
    let args = profile_args(root, &marker_path, &std::env::current_exe()?)?;
    Ok((
        command.replacen(SLOT, &args, 1),
        turn_deadline(deadline, expiry),
    ))
}

fn profile_args(root: &Path, marker: &Path, exe: &Path) -> anyhow::Result<String> {
    // Keep runner configuration and measurement refs read-only inside the
    // writable Git directory. All names are literal absolute task paths.
    let git = root.join(".git");
    let mut files = toml::Table::new();
    let mut rule = |path: &Path, access: &str| -> anyhow::Result<()> {
        let name = path
            .to_str()
            .context("Codex permissions require UTF-8 paths")?;
        ensure!(
            !name.contains(['*', '?', '[', ']']),
            "Codex Git permission paths cannot contain glob characters"
        );
        files.insert(name.to_string(), access.into());
        Ok(())
    };
    rule(&git, "write")?;
    for path in [
        "config",
        "config.worktree",
        "commondir",
        "hooks",
        "eval-magic-disabled-hooks",
        "objects/info",
        "refs/eval-magic",
        "packed-refs",
        "info",
    ] {
        rule(&git.join(path), "read")?;
    }
    for path in [".agents", ".codex", ".aws"] {
        rule(&root.join(path), "read")?;
    }

    // Build the command from runner paths. Never import commands from
    // project-local hook files into trusted per-invocation configuration.
    let guard = &BUILTIN["guard"];
    let mut entry: Value = serde_json::from_str(guard["hook_entry"].as_str().unwrap())?;
    entry["matcher"] = guard["matcher"].clone();
    entry["hooks"][0]["command"] = format!(
        "{} guard-codex {}",
        shell_quote_arg(exe.to_str().context("non-UTF-8 runner path")?),
        shell_quote_arg(marker.to_str().context("non-UTF-8 guard path")?)
    )
    .into();
    let hook = toml::Value::try_from(vec![entry])?;
    let mut args = String::from("--strict-config");
    for setting in [
        r#"approval_policy="never""#.to_owned(),
        r#"default_permissions="eval-magic-git""#.to_owned(),
        r#"permissions.eval-magic-git.extends=":workspace""#.to_owned(),
        "permissions.eval-magic-git.network.enabled=false".to_owned(),
        format!(
            "permissions.eval-magic-git.filesystem={}",
            toml::Value::Table(files)
        ),
        format!("hooks.PreToolUse={hook}"),
    ] {
        args.push_str(" -c ");
        args.push_str(&shell_quote_arg(&setting));
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_git_profile_adds_one_writable_path_and_keeps_network_off() {
        let root = Path::new("/tmp/agent repo");
        let args = profile_args(
            root,
            &root.join(".agents/skills/.write-guard.json"),
            Path::new("/bin/eval-magic"),
        )
        .unwrap();
        assert_eq!(args.matches("\"write\"").count(), 1, "{args}");
        assert!(
            args.contains("\"/tmp/agent repo/.git\" = \"write\""),
            "{args}"
        );
        for protected in [
            ".agents",
            ".codex",
            ".git/config",
            ".git/hooks",
            ".git/refs/eval-magic",
            ".git/objects/info",
        ] {
            assert!(
                args.contains(&format!("\"/tmp/agent repo/{protected}\" = \"read\"")),
                "{args}"
            );
        }
        assert!(args.contains("guard-codex") && args.contains("hooks.PreToolUse"));
        assert!(args.contains("permissions.eval-magic-git.network.enabled=false"));
    }

    #[test]
    fn codex_git_turn_is_over_by_guard_expiry_even_without_a_timeout() {
        let now = std::time::Instant::now();
        let expiry = now + Duration::from_secs(10);
        let last_stop = expiry - STOP_GRACE;
        assert_eq!(turn_deadline(None, expiry), Some(last_stop));
        assert_eq!(turn_deadline(Some(now), expiry), Some(now));
        assert_eq!(turn_deadline(Some(expiry), expiry), Some(last_stop));
    }

    #[test]
    fn codex_git_profile_refuses_patterns_in_task_paths() {
        assert!(
            profile_args(
                Path::new("/tmp/env*"),
                Path::new("/marker"),
                Path::new("/exe")
            )
            .is_err()
        );
    }
}
