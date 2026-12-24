//! Child processes that stop as a whole.
//!
//! A harness command is a shell that starts a CLI that starts tools, so killing the one process
//! eval-magic spawned leaves the rest running. Every child started here leads its own process
//! group, and a deadline stops the whole group.
//!
//! A separate group is also out of reach of the signals a terminal sends to its foreground group on
//! Ctrl-C or hangup. The first child therefore starts a thread that waits for those signals, stops
//! every running group, and then lets the signal end eval-magic.

use std::collections::BTreeSet;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use libc::c_int;
use signal_hook::iterator::Signals;
use signal_hook::low_level::emulate_default_handler;

use super::runtime::ShellOutcome;

/// How often a running child or a stopping group is re-checked. Short enough that a deadline is
/// honored promptly, long enough that waiting on a half-hour dispatch costs nothing measurable.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// How long a group may take to exit after SIGTERM before it is killed. A harness needs the time to
/// stop tools it runs in process groups of their own, which SIGKILL would orphan.
pub(crate) const STOP_GRACE: Duration = Duration::from_secs(5);

/// How long to wait for a killed group to disappear. Only a process the kernel cannot end yet, or
/// one nothing reaps, takes noticeable time.
const KILL_SETTLE: Duration = Duration::from_secs(1);

/// The signals that end eval-magic and that a terminal or a supervisor sends to stop it.
const SHUTDOWN_SIGNALS: [c_int; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT];

/// The groups whose leader has not been waited for yet.
///
/// A shutdown takes this lock and never releases it. That holds back every thread that would start
/// another child, or report one that the shutdown stopped as if it had ended by itself.
static RUNNING_GROUPS: Mutex<BTreeSet<ProcessGroup>> = Mutex::new(BTreeSet::new());

fn running_groups() -> MutexGuard<'static, BTreeSet<ProcessGroup>> {
    RUNNING_GROUPS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// A process group, named by the process ID of the child that leads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ProcessGroup(libc::pid_t);

impl ProcessGroup {
    /// Send `signal` to every process in the group. `false` means no process is left that
    /// can receive it.
    fn signal(self, signal: c_int) -> bool {
        // SAFETY: `killpg` takes two integers and touches no memory of this process.
        unsafe { libc::killpg(self.0, signal) == 0 }
    }

    /// Signal 0 checks for a recipient without sending anything.
    fn is_running(self) -> bool {
        self.signal(0)
    }
}

/// Run `process` as the leader of its own process group and wait for it. A child that outruns
/// `timeout` is stopped along with its whole group and reported as [`ShellOutcome::TimedOut`].
/// Cancellation stops the same group and returns an error.
///
/// Stopping means SIGTERM, then SIGKILL for whatever is left after [`STOP_GRACE`]. A timed-out call
/// can therefore return that much later than its deadline.
pub(super) fn run_in_process_group(
    process: &mut Command,
    timeout: Option<Duration>,
    cancelled: Option<&AtomicBool>,
) -> Result<ShellOutcome, String> {
    run_with_grace(process, timeout, STOP_GRACE, cancelled)
}

fn run_with_grace(
    process: &mut Command,
    timeout: Option<Duration>,
    grace: Duration,
    cancelled: Option<&AtomicBool>,
) -> Result<ShellOutcome, String> {
    check_cancellation(cancelled).map_err(|error| error.to_string())?;
    let (mut child, group) = spawn_group_leader(process).map_err(|error| {
        format!(
            "failed to start {}: {error}",
            Path::new(process.get_program()).display()
        )
    })?;
    let outcome = wait_until_deadline(&mut child, timeout, cancelled);
    if !matches!(outcome, Ok(ShellOutcome::Exited(_))) {
        // An exited leader stays in its group until it is waited for.
        stop_groups(&[group], grace, || {
            let _ = child.try_wait();
        });
        let _ = child.wait();
    }
    running_groups().remove(&group);
    outcome.map_err(|error| error.to_string())
}

/// Start `process` in a new group and register the group. The lock covers both steps, so a shutdown
/// cannot fall between them and miss the child.
fn spawn_group_leader(process: &mut Command) -> io::Result<(Child, ProcessGroup)> {
    stop_groups_on_shutdown()?;
    let mut running = running_groups();
    let child = process.process_group(0).spawn()?;
    let group = ProcessGroup(child.id() as libc::pid_t);
    running.insert(group);
    Ok((child, group))
}

fn check_cancellation(cancelled: Option<&AtomicBool>) -> io::Result<()> {
    if cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "command cancelled",
        ));
    }
    Ok(())
}

fn wait_until_deadline(
    child: &mut Child,
    timeout: Option<Duration>,
    cancelled: Option<&AtomicBool>,
) -> io::Result<ShellOutcome> {
    if timeout.is_none() && cancelled.is_none() {
        return child.wait().map(ShellOutcome::Exited);
    }
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    loop {
        check_cancellation(cancelled)?;
        if let Some(status) = child.try_wait()? {
            return Ok(ShellOutcome::Exited(status));
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Ok(ShellOutcome::TimedOut);
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Ask every group to exit, and kill what is left once `grace` has passed. `reap` runs on every
/// check, for a caller that has to wait for its own child before the group can empty.
fn stop_groups(groups: &[ProcessGroup], grace: Duration, mut reap: impl FnMut()) {
    for group in groups {
        group.signal(libc::SIGTERM);
        // A stopped process acts on SIGTERM only once it is continued.
        group.signal(libc::SIGCONT);
    }
    if !wait_until_gone(groups, grace, &mut reap) {
        for group in groups {
            group.signal(libc::SIGKILL);
        }
        wait_until_gone(groups, KILL_SETTLE, &mut reap);
    }
}

/// Whether every group emptied within `limit`.
fn wait_until_gone(groups: &[ProcessGroup], limit: Duration, reap: &mut impl FnMut()) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        reap();
        if !groups.iter().any(|group| group.is_running()) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Start the thread that handles [`SHUTDOWN_SIGNALS`], once per process.
///
/// A signal that was already ignored stays ignored: `nohup` relies on that for SIGHUP, and a shell
/// does it for SIGINT and SIGQUIT in a command it runs in the background.
fn stop_groups_on_shutdown() -> io::Result<()> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    STARTED
        .get_or_init(|| {
            let handled = SHUTDOWN_SIGNALS
                .into_iter()
                .filter(|&signal| !is_ignored(signal));
            Signals::new(handled)
                .and_then(|mut signals| {
                    thread::Builder::new()
                        .name("shutdown-signals".to_string())
                        .spawn(move || {
                            if let Some(signal) = signals.forever().next() {
                                shut_down(signal);
                            }
                        })
                })
                .map(drop)
                .map_err(|error| format!("could not handle termination signals: {error}"))
        })
        .clone()
        .map_err(io::Error::other)
}

fn is_ignored(signal: c_int) -> bool {
    // SAFETY: `sigaction` is a plain C struct for which all zeroes is a valid value. A null new
    // action makes the call write the current one to `current` and change nothing.
    unsafe {
        let mut current: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal, std::ptr::null(), &mut current) == 0
            && current.sa_sigaction == libc::SIG_IGN
    }
}

/// Stop every running group, then end eval-magic the way `signal` would have by default, so its
/// parent sees the same status as before the signal was handled.
fn shut_down(signal: c_int) {
    let running = running_groups();
    let groups: Vec<ProcessGroup> = running.iter().copied().collect();
    // The threads waiting for these children reap them.
    stop_groups(&groups, STOP_GRACE, || {});
    let _ = emulate_default_handler(signal);
}

#[cfg(test)]
mod tests {
    use super::super::runtime::{fixture, posix_shell};
    use super::*;

    /// Long enough for a loaded host to start the shell and its first command.
    const TIMEOUT: Duration = Duration::from_secs(2);

    fn shell(command: &str, directory: &Path) -> Command {
        let mut process = Command::new(posix_shell().unwrap());
        process.arg("-c").arg(command).current_dir(directory);
        process
    }

    /// Whether the process with this ID disappears within `limit`. A killed process keeps its ID
    /// until it is reaped, and on macOS its group can count as empty before that.
    fn disappears_within(limit: Duration, pid: libc::pid_t) -> bool {
        let deadline = Instant::now() + limit;
        // SAFETY: `kill` takes two integers and touches no memory of this process.
        while unsafe { libc::kill(pid, 0) == 0 } {
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(POLL_INTERVAL);
        }
        true
    }

    #[test]
    fn cancellation_stops_the_shell_and_the_command_it_started() {
        let dir = tempfile::TempDir::new().unwrap();
        let command = format!(
            "{} && :",
            fixture(&["--write-pid", "child.pid", "--sleep-ms", "30000"])
        );
        let pid = dir.path().join("child.pid");
        let cancelled = AtomicBool::new(false);
        thread::scope(|scope| {
            let run = scope.spawn(|| {
                run_in_process_group(&mut shell(&command, dir.path()), None, Some(&cancelled))
            });
            let deadline = Instant::now() + Duration::from_secs(10);
            while !pid.metadata().is_ok_and(|file| file.len() > 0)
                && !run.is_finished()
                && Instant::now() < deadline
            {
                thread::sleep(POLL_INTERVAL);
            }
            cancelled.store(true, Ordering::Relaxed);
            assert_eq!(run.join().unwrap().unwrap_err(), "command cancelled");
        });
        let child = std::fs::read_to_string(pid).unwrap().parse().unwrap();
        assert!(disappears_within(Duration::from_secs(10), child));
    }

    /// The stop request comes before the kill, so a harness can stop tools that run outside its
    /// group. One that exits on request is not made to wait out the grace period.
    #[test]
    fn a_timed_out_command_can_clean_up_before_it_is_killed() {
        let dir = tempfile::TempDir::new().unwrap();
        let command = format!(
            "trap '{}; exit 0' TERM; {} && :",
            fixture(&["--text", "cleaned", "--write", "cleanup.txt"]),
            fixture(&["--sleep-ms", "120000"])
        );
        let started = Instant::now();

        let outcome = run_with_grace(
            &mut shell(&command, dir.path()),
            Some(TIMEOUT),
            Duration::from_secs(60),
            None,
        )
        .expect("the shell starts");

        assert!(matches!(outcome, ShellOutcome::TimedOut), "{outcome:?}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("cleanup.txt")).unwrap(),
            "cleaned"
        );
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "waited out the grace period: {:?}",
            started.elapsed()
        );
    }

    /// A command that ignores the stop request is killed once the grace period ends.
    #[test]
    fn a_timed_out_command_that_ignores_the_stop_request_is_killed() {
        let dir = tempfile::TempDir::new().unwrap();
        let command = format!(
            "trap '' TERM; {} && :",
            fixture(&["--write-pid", "stubborn.pid", "--sleep-ms", "60000"])
        );
        let grace = Duration::from_millis(300);
        let started = Instant::now();

        let outcome = run_with_grace(&mut shell(&command, dir.path()), Some(TIMEOUT), grace, None)
            .expect("the shell starts");

        assert!(matches!(outcome, ShellOutcome::TimedOut), "{outcome:?}");
        assert!(
            started.elapsed() >= TIMEOUT + grace,
            "killed before the grace period ended: {:?}",
            started.elapsed()
        );
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "waited for the command to finish by itself: {:?}",
            started.elapsed()
        );
        let pid: libc::pid_t = std::fs::read_to_string(dir.path().join("stubborn.pid"))
            .unwrap()
            .parse()
            .unwrap();
        // Far less than the command would still sleep, so one that was not killed is caught.
        let stopped = disappears_within(Duration::from_secs(10), pid);
        if !stopped {
            // SAFETY: `kill` takes two integers and touches no memory of this process.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert!(stopped, "the command outlived its timeout");
    }
}
