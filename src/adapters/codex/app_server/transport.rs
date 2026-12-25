//! Newline-framed JSON-RPC on the child's private pipes. Neither a partial line
//! nor a server that stops reading its stdin can block the round past deadline.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

const MAX_FRAME: usize = 8 * 1024 * 1024;
const MAX_EARLY_EVENTS: usize = 64;
const POLL: Duration = Duration::from_millis(50);
pub(super) const RPC_TIMEOUT: Duration = Duration::from_secs(60);
static INTERRUPTED: OnceLock<Arc<AtomicBool>> = OnceLock::new();

/// Installed only by the single-round entry point. The server remains in
/// dispatch's process group so its normal shutdown still covers descendants.
pub(super) fn watch_shutdown() -> Result<()> {
    let flag = INTERRUPTED.get_or_init(Arc::default);
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGQUIT] {
        signal_hook::flag::register(signal, flag.clone())?;
    }
    Ok(())
}

fn nonblocking(pipe: &impl AsRawFd) -> io::Result<()> {
    // SAFETY: a live child pipe owns this fd. These fcntl commands take only
    // integer arguments. Preserve any existing file status flags.
    unsafe {
        let flags = libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL);
        if flags < 0 || libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
#[error("Codex app-server deadline exceeded")]
pub(super) struct DeadlineExceeded(pub(super) Instant);

fn wait(pipe: &impl AsRawFd, events: libc::c_short, deadline: Instant) -> Result<()> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    ensure!(!remaining.is_zero(), DeadlineExceeded(deadline));
    let mut pollfd = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events,
        revents: 0,
    };
    // SAFETY: poll writes to exactly one initialized pollfd, live throughout this call.
    if unsafe { libc::poll(&mut pollfd, 1, remaining.min(POLL).as_millis() as _) } < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error.into());
        }
    }
    Ok(())
}

pub(super) struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    frame: Vec<u8>,
    deadline: Instant,
    id: u64,
    early: VecDeque<Value>,
}

impl Client {
    pub(super) fn cap_deadline(&mut self, deadline: Instant) {
        self.deadline = self.deadline.min(deadline);
    }

    pub(super) fn spawn(mut command: Command, deadline: Instant) -> Result<Self> {
        check(deadline)?;
        crate::core::clear_git_environment(&mut command);
        // The runner redirects stderr to its own file. Never mix diagnostics
        // into the capture or wait for a second pipe to be drained.
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .context("starting Codex app-server")?;
        let client = Self {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().expect("piped stdout")),
            child,
            deadline,
            id: 0,
            frame: Vec::new(),
            early: VecDeque::new(),
        };
        nonblocking(client.input.as_ref().expect("piped stdin"))?;
        nonblocking(client.output.get_ref())?;
        Ok(client)
    }

    pub(super) fn send(&mut self, message: Value) -> Result<()> {
        check(self.deadline)?;
        let outcome = self.write(
            message,
            self.deadline.min(Instant::now() + RPC_TIMEOUT),
            false,
        );
        // A partial frame cannot be followed safely by a cancellation request.
        if outcome.is_err() {
            self.input.take();
        }
        outcome
    }

    fn write(&mut self, message: Value, deadline: Instant, cancelling: bool) -> Result<()> {
        let mut frame = serde_json::to_vec(&message)?;
        ensure!(frame.len() < MAX_FRAME, "oversized outgoing Codex frame");
        frame.push(b'\n');
        let input = self.input.as_mut().expect("open server stdin");
        let mut bytes = &frame[..];
        while !bytes.is_empty() {
            if cancelling {
                ensure!(Instant::now() < deadline, "Codex write deadline exceeded");
            } else {
                check(deadline)?;
            }
            match input.write(bytes) {
                Ok(0) => bail!("Codex app-server closed stdin"),
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    wait(input, libc::POLLOUT, deadline)?
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    /// Poll once for a complete envelope. Timeouts give a pending host decision
    /// an opportunity to run without waiting for another server event.
    pub(super) fn poll(&mut self, wait_for_input: bool) -> Result<Option<Value>> {
        check(self.deadline)?;
        if let Some(early) = self.early.pop_front() {
            return Ok(Some(early));
        }
        self.read(self.deadline, wait_for_input)
    }

    fn read(&mut self, deadline: Instant, wait_for_input: bool) -> Result<Option<Value>> {
        check(deadline)?;
        let mut source = (&mut self.output).take((MAX_FRAME - self.frame.len()) as u64);
        match source.read_until(b'\n', &mut self.frame) {
            Ok(0) => bail!("unexpected EOF from Codex app-server"),
            Ok(_) => {
                ensure!(
                    self.frame.last() == Some(&b'\n'),
                    "oversized or truncated Codex frame"
                );
                let value: Value =
                    serde_json::from_slice(&self.frame).context("malformed Codex frame")?;
                self.frame.clear();
                ensure!(value.is_object(), "expected a Codex envelope");
                Ok(Some(value))
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if wait_for_input {
                    wait(self.output.get_ref(), libc::POLLIN, deadline)?;
                }
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub(super) fn reserve_id(&mut self) -> u64 {
        self.id += 1;
        self.id
    }

    /// One outstanding RPC. Turn notifications can precede its reply. Bound
    /// their number and total size, then deliver them before subsequent reads.
    pub(super) fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        self.reserve_id();
        let deadline = self.deadline.min(Instant::now() + RPC_TIMEOUT);
        self.send(json!({"method":method,"id":self.id,"params":params}))?;
        let mut size = 0;
        loop {
            let Some(mut envelope) = self.read(deadline, true)? else {
                continue;
            };
            if envelope.get("method").is_some() {
                ensure!(
                    envelope["method"].is_string()
                        && envelope.get("result").is_none()
                        && envelope.get("error").is_none(),
                    "invalid Codex notification"
                );
                if method == "turn/start" {
                    size += serde_json::to_vec(&envelope)?.len();
                    ensure!(
                        size <= MAX_FRAME && self.early.len() < MAX_EARLY_EVENTS,
                        "too many early Codex events"
                    );
                    self.early.push_back(envelope);
                } else {
                    ensure!(
                        envelope.get("id").is_none(),
                        "unexpected Codex request during {method}"
                    );
                }
                continue;
            }
            ensure!(
                envelope["id"] == self.id,
                "wrong Codex response ID during {method}"
            );
            ensure!(envelope.get("error").is_none(), "Codex rejected {method}");
            ensure!(
                envelope["result"].is_object(),
                "missing Codex result for {method}"
            );
            return Ok(envelope["result"].take());
        }
    }

    pub(super) fn interrupt(&mut self, thread: &str, turn: &str) {
        if self.input.is_none() {
            return;
        }
        // A best-effort cancellation has no retry. Closing stdin and dispatch's
        // process-group shutdown remain the final backstops.
        let deadline = self
            .deadline
            .min(Instant::now() + Duration::from_millis(200));
        let _ = self.write(
            json!({"method":"turn/interrupt","id":self.id+1,
            "params":{"threadId":thread,"turnId":turn}}),
            deadline,
            true,
        );
    }
}

pub(super) fn check(deadline: Instant) -> Result<()> {
    ensure!(Instant::now() < deadline, DeadlineExceeded(deadline));
    ensure!(
        !INTERRUPTED
            .get()
            .is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "Codex app-server round interrupted"
    );
    Ok(())
}

impl Drop for Client {
    fn drop(&mut self) {
        drop(self.input.take());
        let until = self
            .deadline
            .min(Instant::now() + Duration::from_millis(500));
        while Instant::now() < until {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::codex::app_server::RoundEnd;

    #[test]
    fn shorter_rpc_or_guard_deadlines_are_not_dispatch_timeouts() {
        let expired = Instant::now();
        let later = expired + Duration::from_secs(10);
        assert!(matches!(
            RoundEnd::classify(check(expired), Some(expired)),
            Ok(RoundEnd::TimedOut)
        ));
        assert!(RoundEnd::classify(check(expired), Some(later)).is_err());
        assert!(RoundEnd::classify(check(expired), None).is_err());
        assert!(RoundEnd::classify(Err(anyhow::anyhow!("stale launch")), Some(expired)).is_err());
    }
}
