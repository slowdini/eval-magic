//! The hidden `permission-host` command: the MCP server Claude Code starts to have questions and
//! plan approvals answered.

use std::io;
use std::path::Path;

use crate::adapters::claude_code::permission_host::{DecisionLog, HostPolicy, serve};
use crate::cli::run::conversation::consult_in_session;

/// Serve on stdin and stdout until Claude Code closes the connection. Stdout carries only the
/// protocol, so a failure reaches the user through stderr and the exit code.
pub(crate) fn run_permission_host(policy: &Path, log: &Path) -> anyhow::Result<()> {
    let policy = HostPolicy::load(policy)?;
    let mut log = DecisionLog::open(log)?;
    serve(
        io::stdin().lock(),
        io::stdout().lock(),
        &policy,
        &mut log,
        &mut |consult| {
            let responder = policy.responder.as_ref();
            consult_in_session(responder.expect("asked for by the policy"), consult)
        },
    )?;
    Ok(())
}
