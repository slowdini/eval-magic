//! A mixed Codex iteration can use both project hooks and per-session hooks.
//! Stage each task's guard once, before Git records its baseline.

use crate::adapters::{adapter_for, codex::guard::stage_marker};
use crate::core::RunContext;

use super::super::{env_prep, envs::EnvTarget};
use super::{Resolved, RunError, RunOptions, Staged};

pub(super) fn stage(
    ctx: &RunContext,
    opts: &RunOptions,
    r: &Resolved,
    staged: &Staged,
    targets: &[EnvTarget],
) -> Result<(), RunError> {
    let adapter = adapter_for(ctx.harness);
    let exe = std::env::current_exe()?;
    // Include preparation time now. Extending a tracked marker after the
    // baseline commit would count as an agent edit.
    let ttl = env_prep::guard_ttl(r, targets);
    let mut inline = 0;
    for target in targets {
        let policy = staged
            .guard_policies
            .get(&target.root)
            .expect("every staged task environment has a guard policy");
        if opts.codex_git_writes
            || (ctx.harness.name() == "codex"
                && env_prep::eval_for(r, target)?.interaction.is_some())
        {
            stage_marker(&target.root, ttl, policy)?;
            inline += 1;
        } else {
            adapter.install_guard(&target.root, &exe, ttl, policy)?;
        }
    }

    if opts.codex_git_writes {
        println!(
            "Codex guard markers staged. Dispatch checks the app-server profile and session hook before each prompt."
        );
    } else if inline > 0 {
        println!(
            "Guard markers staged for interactive Codex tasks. Dispatch checks the session hook before each turn."
        );
    }
    if inline < targets.len()
        && let Some(msg) = adapter.guard_armed_message()
    {
        println!("{msg}");
    }
    Ok(())
}
