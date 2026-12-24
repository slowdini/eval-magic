//! `[interaction]`: how a harness lets the agent ask questions and present plans mid-session.

use serde::{Deserialize, Serialize};

use super::HarnessDescriptor;
use crate::adapters::capabilities::InteractionHost;

/// The slot `launch_args` fills in a round of an interactive eval. Every other command renders it
/// empty.
pub(crate) const SLOT: &str = "{interaction_args}";
/// Stands for the round's generated configuration file inside `launch_args`.
pub(crate) const CONFIG_PLACEHOLDER: &str = "<interaction_config>";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct InteractionSection {
    /// What answers the agent's requests, and so which files each round needs.
    pub host: InteractionHost,
    /// Arguments spliced at `{interaction_args}` for the agent's rounds, leading space included.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub launch_args: String,
}

/// What a descriptor that can run interactive evals offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InteractionSupport<'a> {
    pub(crate) host: InteractionHost,
    /// The permission mode an approved plan continues in: the one act-mode rounds start with.
    pub(crate) act_mode: &'a str,
}

impl HarnessDescriptor {
    /// Whether this harness can run an interactive eval, or why it cannot. A gap is not a load
    /// error, because the descriptor still runs every other eval.
    pub(crate) fn interaction_support(&self) -> Result<InteractionSupport<'_>, String> {
        let Some(interaction) = &self.interaction else {
            return Err("its descriptor declares no [interaction] table".into());
        };
        if interaction.host == InteractionHost::CodexAppServer {
            crate::adapters::capture_capabilities::codex_interaction_support(self)?;
            return Ok(InteractionSupport {
                host: interaction.host,
                act_mode: "default",
            });
        }
        let (initial_field, initial) = match &self.dispatch.initial_subject {
            Some(initial) => (
                "dispatch.initial_subject.exec_template",
                Some(initial.exec_template.as_str()),
            ),
            None => (
                "dispatch.exec_template",
                self.dispatch.exec_template.as_deref(),
            ),
        };
        let resume = self
            .conversation
            .as_ref()
            .map(|conversation| conversation.resume_exec_template.as_str());
        for (field, template) in [
            (initial_field, initial),
            ("conversation.resume_exec_template", resume),
        ] {
            if !template.is_some_and(|template| template.contains(SLOT)) {
                return Err(format!("its {field} has no {SLOT} slot"));
            }
        }
        let act_mode = self
            .plan_mode
            .as_ref()
            .and_then(|plan_mode| permission_mode(&plan_mode.act_args))
            .ok_or(
                "its plan_mode.act_args names no --permission-mode for an approved plan to \
                 continue in",
            )?;
        Ok(InteractionSupport {
            host: interaction.host,
            act_mode,
        })
    }
}

/// The permission mode Claude Code arguments select.
fn permission_mode(args: &str) -> Option<&str> {
    let mut words = args.split_whitespace();
    while let Some(word) = words.next() {
        if word == "--permission-mode" {
            return words.next();
        }
        if let Some(mode) = word.strip_prefix("--permission-mode=") {
            return Some(mode);
        }
        if word == "--dangerously-skip-permissions" {
            return Some("bypassPermissions");
        }
    }
    None
}
