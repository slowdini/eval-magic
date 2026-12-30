//! Opt-in local Git writes for guarded Codex agents. The ordinary Codex
//! templates also serve judges and responders, which keep the ordinary sandbox.

use std::path::Path;
use std::time::Instant;

use anyhow::{Context, ensure};
use serde_json::Value;

use super::{RunError, dispatch::DispatchTask, drive::DispatchEnvelope};
use crate::adapters::codex::{BUILTIN, git_profile, guard};
use crate::adapters::{cli_command::shell_quote_arg, registry};
use crate::core::{Harness, layout};

pub(super) use crate::adapters::codex::checkout::{Checkout, PrivateDir, prepare};

const SLOT: &str = "{codex_git_args}";
const LAUNCH_FIELDS: [&str; 5] = [
    "/skills_dir",
    "/dispatch/exec_template",
    "/dispatch/guard_args",
    "/dispatch/initial_subject",
    "/conversation/resume_exec_template",
];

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
    check_app_descriptor(actual).map_err(|err| RunError::msg(err.to_string()))?;
    Ok(())
}

// Like interactive Codex, this driver must never silently ignore a custom
// command, reader or model setting. Judges and responders keep their own overrides.
fn check_app_descriptor(desc: &Value) -> anyhow::Result<()> {
    for field in [
        "/interaction",
        "/model",
        "/guard",
        "/transcript",
        "/tools",
        "/conversation/token_usage_aggregation",
        "/plan_mode",
    ] {
        ensure!(
            desc.pointer(field) == BUILTIN.pointer(field),
            "--codex-git-writes requires the built-in Codex {field}"
        );
    }
    Ok(())
}

/// Freeze the two auxiliary roles as unguarded CLI commands. The stock
/// agent templates remain the reference for the app-server launch contract.
pub(super) fn configure_agents(descriptor: &mut Value) {
    let dispatch = &mut descriptor["dispatch"];
    let initial = dispatch["exec_template"].as_str().unwrap().to_owned();
    for other in ["judge_exec_template", "responder_exec_template"] {
        if dispatch[other].is_null() {
            dispatch[other] = initial.replace("{guard_args}", "").into();
        }
    }
}

// Only pre-pilot plans launch the agent through these command templates.
fn configure_exec(descriptor: &mut Value) {
    let dispatch = &mut descriptor["dispatch"];
    let initial = dispatch["exec_template"].as_str().unwrap().to_owned();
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
    let layout = plan.tasks.first().and_then(|t| t.codex_git_dir.as_ref());
    if matches!(layout, Some(Checkout::AppServer(_))) {
        check_app_descriptor(desc)?;
    } else {
        configure_exec(&mut expected);
    }
    ensure!(
        plan.codex_git_writes
            && plan.guard
            && desc["label"] == "codex"
            && plan.tasks.iter().all(|t| t.interaction.is_none()
                && t.plan_mode.is_off()
                && matches!(
                    (layout, &t.codex_git_dir),
                    (Some(Checkout::AppServer(_)), Some(Checkout::AppServer(_)))
                        | (Some(Checkout::V1(_)), Some(Checkout::V1(_)))
                        | (Some(Checkout::Legacy(_)), Some(Checkout::Legacy(_)))
                ))
            && LAUNCH_FIELDS
                .iter()
                .all(|field| desc.pointer(field) == expected.pointer(field)),
        "incomplete --codex-git-writes plan. Prepare a fresh iteration"
    );
    Ok(())
}

/// Verify both transports before launch. Only historical exec plans need
/// late substitution to keep profile paths and hooks out of template rendering.
pub(super) fn launch(
    iteration: &Path,
    task: &DispatchTask,
    command: String,
    deadline: Option<Instant>,
) -> anyhow::Result<(String, Option<Instant>)> {
    let Some(expected) = &task.codex_git_dir else {
        return Ok((command, deadline));
    };
    let root = Path::new(
        task.eval_root
            .as_deref()
            .context("missing Codex task root")?,
    );
    let group = task.group.as_deref().unwrap_or("g1");
    let planned = layout::env_dir(iteration, group, &task.condition, task.run_index);
    ensure!(
        group
            .strip_prefix('g')
            .is_some_and(|n| n.parse::<u32>().is_ok())
            && root == planned,
        "unexpected or redirected task root {}",
        root.display()
    );
    expected
        .verify(root)
        .context("cannot grant Codex Git writes")?;
    let deadline = guard::turn_deadline(root, &task.guard_policy, deadline)?;
    if expected.app_server().is_some() {
        return Ok((command, Some(deadline)));
    }
    ensure!(
        command.matches(SLOT).count() == 1,
        "missing or ambiguous Codex Git permission placeholder"
    );
    let args = profile_args(root, &std::env::current_exe()?)?;
    Ok((command.replacen(SLOT, &args, 1), Some(deadline)))
}

fn profile_args(root: &Path, exe: &Path) -> anyhow::Result<String> {
    let mut args = String::from("--strict-config");
    let mut settings = git_profile::settings(root)?;
    settings.push(guard::hook_setting(&guard::hook_entry(root, exe)?)?);
    for setting in settings {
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
        let args = profile_args(root, Path::new("/bin/eval-magic")).unwrap();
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
    fn codex_git_profile_refuses_patterns_in_task_paths() {
        assert!(profile_args(Path::new("/tmp/env*"), Path::new("/exe")).is_err());
    }
}
