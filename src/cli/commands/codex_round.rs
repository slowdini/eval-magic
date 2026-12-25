//! Private entry point for a single turn. Dispatch owns stdout and stderr.

use std::path::Path;

use anyhow::Context;

use crate::adapters::codex::app_server;

pub(crate) fn run_codex_round(config: &Path) -> anyhow::Result<()> {
    let bytes = std::fs::read(config).context("reading Codex round config")?;
    let round = serde_json::from_slice(&bytes).context("decoding Codex round config")?;
    match app_server::run(&round, std::io::stdout().lock())? {
        app_server::RoundEnd::Completed => Ok(()),
        // The driver flushed every record and reaped its child before returning.
        app_server::RoundEnd::TimedOut => std::process::exit(app_server::TIMEOUT_EXIT),
    }
}
