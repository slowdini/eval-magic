//! Codex harness support.
//!
//! The declarative half of this harness lives in `harnesses/codex.toml`
//! (including the write-guard data rendered by the generic engine in
//! [`crate::adapters::guard`]). This module owns the private turn driver ([`app_server`]),
//! its filtered transcript reader ([`app_capture`]), CLI transcript and stderr denial
//! parsing ([`transcript`]), and live-skill shadow detection ([`skill_shadow`]).

use std::sync::LazyLock;

use serde_json::Value;

pub(crate) mod app_capture;
pub(crate) mod app_server;
pub(crate) mod checkout;
pub(crate) mod git_profile;
pub(crate) mod guard;
pub(crate) mod observations;
pub(crate) mod profile;
pub(crate) mod questions;
pub mod skill_shadow;
pub mod transcript;

pub(crate) static BUILTIN: LazyLock<Value> = LazyLock::new(|| {
    toml::from_str(include_str!("../../../harnesses/codex.toml"))
        .expect("built-in Codex descriptor")
});

#[cfg(test)]
mod tests {
    use crate::adapters::adapter_for;
    use crate::core::Harness;

    #[test]
    fn codex_parse_cli_events_delegates_to_events_parser() {
        use serde_json::json;
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("codex-events.jsonl");
        let line = json!({"type": "item.completed", "item": {"id": "i1", "type": "command_execution", "command": "bun test", "aggregated_output": "ok"}});
        std::fs::write(&path, format!("{line}\n")).unwrap();

        let inv = adapter_for(Harness::resolve("codex").unwrap())
            .parse_cli_events(&path)
            .unwrap();
        assert_eq!(inv.len(), 1);
        assert_eq!(inv[0].name, "command_execution");
    }
}
