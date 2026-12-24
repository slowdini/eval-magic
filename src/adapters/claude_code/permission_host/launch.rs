//! The files Claude Code starts the host from.
//!
//! ```text
//! <cell>/interaction/decisions.jsonl       the log of the whole task
//! <cell>/interaction/turn-<n>/policy.json  what the host answers from in round n
//! <cell>/interaction/turn-<n>/mcp.json     how Claude Code starts it in round n
//! ```
//!
//! They stay outside the agent's environment, so it can neither read its answers nor find a
//! change it did not make.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;

use super::SERVER;
use super::policy::HostPolicy;
use crate::adapters::interaction::CONSULT_TIMEOUT;
use crate::core::fs::write_json;

/// How long Claude Code waits for a scripted decision. The host needs milliseconds, so a longer
/// wait means that it hangs.
const SCRIPTED_TIMEOUT: Duration = Duration::from_secs(30);
/// What a consultation may take on top of its own limit: stopping the responder, and starting it on
/// a busy machine.
const CONSULT_MARGIN: Duration = Duration::from_secs(35);

const DIR: &str = "interaction";

/// The decision log of the task in `cell`.
pub(super) fn log_path(cell: &Path) -> PathBuf {
    cell.join(DIR).join("decisions.jsonl")
}

/// The host files of one task.
#[derive(Debug)]
pub(crate) struct HostFiles {
    dir: PathBuf,
    log: PathBuf,
}

impl HostFiles {
    /// Start over in `cell`. An earlier attempt's log would use up answers this one needs.
    pub(crate) fn start(cell: &Path) -> io::Result<Self> {
        let dir = cell.join(DIR);
        match fs::remove_dir_all(&dir) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            log: log_path(cell),
        })
    }

    pub(crate) fn log(&self) -> &Path {
        &self.log
    }

    /// Write what `policy.round` needs and return the MCP configuration's path. `program` is the
    /// `eval-magic` binary to run as the host.
    pub(crate) fn write_round(&self, policy: &HostPolicy, program: &Path) -> io::Result<PathBuf> {
        let dir = self.dir.join(format!("turn-{}", policy.round));
        fs::create_dir_all(&dir)?;
        let policy_path = dir.join("policy.json");
        write_json(&policy_path, policy)?;
        // Claude Code gives up on a call after this time and tells the agent. Nothing else ends a
        // round whose host hangs when `dispatch` runs without `--timeout`.
        let timeout = match policy.responder {
            Some(_) => CONSULT_TIMEOUT + CONSULT_MARGIN,
            None => SCRIPTED_TIMEOUT,
        };
        let config = dir.join("mcp.json");
        write_json(
            &config,
            &json!({"mcpServers": {SERVER: {
                "command": program,
                "args": ["permission-host", "--policy", policy_path, "--log", self.log()],
                "timeout": timeout.as_millis() as u64,
            }}}),
        )?;
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use tempfile::TempDir;

    use super::super::TOOL;
    use super::*;
    use crate::adapters::registry::descriptor_value_for;
    use crate::core::Harness;

    fn policy(responder: Value) -> HostPolicy {
        let mut policy = json!({
            "interaction": {}, "act_mode": "bypassPermissions", "round": 2
        });
        if !responder.is_null() {
            policy["responder"] = responder;
        }
        serde_json::from_value(policy).unwrap()
    }

    #[test]
    fn a_round_is_configured_from_its_own_policy_and_the_tasks_log() {
        let cell = TempDir::new().unwrap();
        let files = HostFiles::start(cell.path()).unwrap();
        let scripted = policy(Value::Null);

        let config = files
            .write_round(&scripted, Path::new("/bin/eval-magic"))
            .unwrap();

        let dir = cell.path().join("interaction");
        assert_eq!(config, dir.join("turn-2/mcp.json"));
        assert_eq!(
            HostPolicy::load(&dir.join("turn-2/policy.json")).unwrap(),
            scripted
        );
        let read: Value = serde_json::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(
            read,
            json!({"mcpServers": {"eval-magic": {
                "command": "/bin/eval-magic",
                "args": ["permission-host", "--policy", dir.join("turn-2/policy.json"),
                    "--log", dir.join("decisions.jsonl")],
                "timeout": 30_000,
            }}})
        );
    }

    /// Claude Code must not give up on a consultation the responder is still allowed to finish.
    #[test]
    fn a_host_that_may_consult_the_responder_gets_longer_than_the_consultation() {
        let cell = TempDir::new().unwrap();
        let files = HostFiles::start(cell.path()).unwrap();
        let consulting = policy(json!({
            "command": "respond", "iteration_dir": "/i", "capture_dir": "/c",
            "task_prompt": "Greet.", "prior_replies": [], "claude_env": []
        }));

        let config = files
            .write_round(&consulting, Path::new("/bin/eval-magic"))
            .unwrap();

        let read: Value = serde_json::from_str(&fs::read_to_string(config).unwrap()).unwrap();
        assert_eq!(read["mcpServers"]["eval-magic"]["timeout"], 335_000);
    }

    #[test]
    fn starting_again_forgets_the_earlier_attempt() {
        let cell = TempDir::new().unwrap();
        let files = HostFiles::start(cell.path()).unwrap();
        fs::write(files.log(), "{}\n").unwrap();

        assert!(!HostFiles::start(cell.path()).unwrap().log().exists());
    }

    /// The descriptor spells out the server and tool that this module and the server name.
    #[test]
    fn the_claude_code_descriptor_points_the_permission_prompt_at_this_host() {
        let harness = Harness::resolve("claude-code").unwrap();
        let launch_args = descriptor_value_for(harness)["interaction"]["launch_args"]
            .as_str()
            .unwrap();
        assert!(
            launch_args.contains(&format!("--permission-prompt-tool mcp__{SERVER}__{TOOL} ")),
            "{launch_args}"
        );
    }
}
