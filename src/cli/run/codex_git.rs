//! Opt-in local Git writes for guarded Codex agents. The ordinary Codex
//! templates also serve judges and responders, which keep the ordinary sandbox.

mod checkout;

use std::path::Path;
use std::time::Instant;

use anyhow::{Context, ensure};
use serde_json::Value;

use super::{RunError, dispatch::DispatchTask, drive::DispatchEnvelope};
use crate::adapters::codex::{BUILTIN, guard};
use crate::adapters::{cli_command::shell_quote_arg, registry};
use crate::core::Harness;

pub(super) use checkout::{Checkout, PrivateDir, prepare};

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
    let layout = plan.tasks.first().and_then(|t| t.codex_git_dir.as_ref());
    ensure!(
        plan.codex_git_writes
            && plan.guard
            && desc["label"] == "codex"
            && plan.tasks.iter().all(|t| matches!(
                (layout, &t.codex_git_dir),
                (Some(Checkout::V1 { .. }), Some(Checkout::V1 { .. }))
                    | (Some(Checkout::Legacy(_)), Some(Checkout::Legacy(_)))
            ))
            && LAUNCH_FIELDS
                .iter()
                .all(|field| desc.pointer(field) == expected.pointer(field)),
        "incomplete --codex-git-writes plan. Prepare a fresh iteration"
    );
    Ok(())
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
    let deadline = guard::turn_deadline(root, &task.guard_policy, deadline)?;
    let args = profile_args(root, &std::env::current_exe()?)?;
    Ok((command.replacen(SLOT, &args, 1), Some(deadline)))
}

fn profile_args(root: &Path, exe: &Path) -> anyhow::Result<String> {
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
        guard::hook_setting(&guard::hook_entry(root, exe)?)?,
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
