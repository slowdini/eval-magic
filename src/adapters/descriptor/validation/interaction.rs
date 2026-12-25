use super::super::HarnessDescriptor;
use super::super::interaction::{CONFIG_PLACEHOLDER, SLOT};

/// The `{interaction_args}` slot needs `[interaction]` to fill it, or it would reach the shell as
/// written. The reverse is allowed: an overlay that replaces a template without the slot still
/// runs every eval that is not interactive.
pub(super) fn validate(d: &HarnessDescriptor) -> Result<(), String> {
    let dispatch = &d.dispatch;
    for (field, template) in [
        ("judge_exec_template", &dispatch.judge_exec_template),
        ("responder_exec_template", &dispatch.responder_exec_template),
    ] {
        if template.as_deref().is_some_and(|t| t.contains(SLOT)) {
            return Err(format!(
                "dispatch.{field} references {SLOT}, but only the agent under test asks the user; \
                 remove the slot"
            ));
        }
    }
    let Some(interaction) = &d.interaction else {
        let initial = dispatch.initial_subject.as_ref();
        for (field, template) in [
            ("dispatch.exec_template", dispatch.exec_template.as_ref()),
            (
                "dispatch.initial_subject.exec_template",
                initial.map(|initial| &initial.exec_template),
            ),
            (
                "conversation.resume_exec_template",
                d.conversation.as_ref().map(|c| &c.resume_exec_template),
            ),
        ] {
            if template.is_some_and(|template| template.contains(SLOT)) {
                return Err(format!(
                    "{field} references {SLOT} but no [interaction] table fills it"
                ));
            }
        }
        return Ok(());
    };
    if interaction.host == crate::adapters::capabilities::InteractionHost::CodexAppServer {
        if d.label != "codex" || !interaction.launch_args.is_empty() {
            return Err(
                "codex-app-server requires the Codex harness and takes no interaction.launch_args"
                    .into(),
            );
        }
        return Ok(());
    }
    // `--mcp-config` takes every value up to the next flag, and what follows the slot is often
    // the prompt.
    let followed_by_a_flag = interaction
        .launch_args
        .split_once(CONFIG_PLACEHOLDER)
        .is_some_and(|(_, rest)| rest.trim_start().starts_with("--"));
    if !followed_by_a_flag {
        return Err(format!(
            "interaction.launch_args must reference {CONFIG_PLACEHOLDER} and follow it with \
             another flag, or Claude Code reads the next argument as a second config file"
        ));
    }
    Ok(())
}
