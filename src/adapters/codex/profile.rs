//! The app-server subject replaces the two stock agent launches. Judges and
//! responders retain the descriptor's own commands and CLI transcript layout.

use crate::adapters::capabilities::{InteractionHost, TranscriptParser};
use crate::adapters::descriptor::HarnessDescriptor;
use crate::adapters::descriptor_adapter::DescriptorAdapter;

impl HarnessDescriptor {
    pub(crate) fn codex_interactive(&self) -> bool {
        self.interaction
            .as_ref()
            .is_some_and(|i| i.host == InteractionHost::CodexAppServer)
    }

    /// Select only for a task whose frozen launch uses this host. Ordinary tasks
    /// in the same iteration may still produce CLI events.
    pub(crate) fn app_reader(&self) -> Self {
        let mut descriptor = self.clone();
        if let Some(transcript) = descriptor.transcript.as_mut() {
            transcript.parser = Some(TranscriptParser::CodexAppServer);
            transcript.extract = None;
            transcript.observation_reader = None;
            transcript.permission_denials_parser = None;
        }
        descriptor
    }

    pub(crate) fn app_adapter(&self) -> DescriptorAdapter {
        DescriptorAdapter::from_descriptor(self.app_reader())
    }
}

/// The only template variation with an exact app-server counterpart is the
/// documented plugin opt-out. Never silently discard a custom agent command.
pub(crate) fn check(
    descriptor: &HarnessDescriptor,
    base: &HarnessDescriptor,
) -> Result<bool, String> {
    let actual = serde_json::to_value(descriptor).expect("serializable descriptor");
    let expected = serde_json::to_value(base).expect("serializable descriptor");
    let disabled = descriptor
        .dispatch
        .exec_template
        .as_deref()
        .is_some_and(|s| s.contains("codex --disable plugins "));
    for key in [
        "/dispatch/exec_template",
        "/conversation/resume_exec_template",
    ] {
        let expected = expected.pointer(key).and_then(|v| v.as_str()).unwrap();
        let wanted = if disabled {
            expected.replacen("codex ", "codex --disable plugins ", 1)
        } else {
            expected.into()
        };
        if actual.pointer(key).and_then(|v| v.as_str()) != Some(wanted.as_str()) {
            return Err(format!(
                "interactive Codex requires the built-in {key} in both rounds (optionally with --disable plugins)"
            ));
        }
    }
    for field in [
        "/label",
        "/skills_dir",
        "/dispatch/initial_subject",
        "/model",
        "/guard",
        "/dispatch/guard_args",
        "/transcript",
        "/tools",
        "/conversation/token_usage_aggregation",
        "/plan_mode",
    ] {
        if actual.pointer(field) != expected.pointer(field) {
            return Err(format!("interactive Codex requires the built-in {field}"));
        }
    }
    Ok(disabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::capture_capabilities::codex_interaction_support;

    #[test]
    fn only_matching_stock_templates_and_the_paired_plugin_opt_out_are_supported() {
        let mut descriptor: HarnessDescriptor =
            toml::from_str(include_str!("../../../harnesses/codex.toml")).unwrap();
        assert!(!codex_interaction_support(&descriptor).unwrap());
        let disable = |s: &str| s.replacen("codex ", "codex --disable plugins ", 1);
        descriptor.dispatch.exec_template =
            descriptor.dispatch.exec_template.as_deref().map(disable);
        assert!(codex_interaction_support(&descriptor).is_err());
        let resume = &mut descriptor
            .conversation
            .as_mut()
            .unwrap()
            .resume_exec_template;
        *resume = disable(resume);
        assert!(codex_interaction_support(&descriptor).unwrap());
        descriptor.dispatch.exec_template = Some("another command".into());
        assert!(codex_interaction_support(&descriptor).is_err());
    }
}
