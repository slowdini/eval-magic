//! Runtime helpers.
//!
//! The synchronous git invocation helper. No runtime asset locator lives here:
//! the schemas are bundled into the binary at compile time (`include_str!`),
//! `clap` owns argument parsing, and the `error: <msg>` + exit(1) contract
//! lives in `src/main.rs`.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Git's repository-local environment variables: the set
/// `git rev-parse --local-env-vars` prints. Git exports them to hooks run from a
/// linked worktree, and they redirect repository discovery, the index, objects,
/// configuration and replacement state away from a command's current directory.
/// `GIT_CEILING_DIRECTORIES` is not repository-local but bounds upward
/// discovery, so it is scrubbed too. A unit test keeps the rest of the list in
/// step with the installed git.
pub const GIT_ROUTING_ENV_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_CEILING_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_GRAFT_FILE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_PREFIX",
    "GIT_REPLACE_REF_BASE",
    "GIT_SHALLOW_FILE",
];

/// Remove inherited repository-routing state before running a command whose
/// current directory is intended to define its Git boundary.
pub fn clear_git_environment(command: &mut Command) {
    for name in GIT_ROUTING_ENV_VARS {
        command.env_remove(name);
    }
}

pub(crate) fn is_portable_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
        && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

/// Validate one environment override that must work in both a POSIX-shell
/// recipe and a directly spawned scripted round.
pub(crate) fn validate_agent_environment_entry(name: &str, value: &str) -> Result<(), String> {
    if !is_portable_env_name(name) {
        return Err(format!(
            "agent environment variable name {name:?} must match [A-Za-z_][A-Za-z0-9_]*"
        ));
    }
    if GIT_ROUTING_ENV_VARS.contains(&name) {
        return Err(format!(
            "agent environment variable {name:?} is reserved so dispatches stay inside the task repository"
        ));
    }
    if value.contains('\0') {
        return Err(format!(
            "agent environment variable {name:?} value must not contain NUL"
        ));
    }
    Ok(())
}

/// Outcome of a git invocation.
///
/// `status` is `None` when git could not be spawned at all (e.g. ENOENT, a
/// nonexistent cwd, permission denied); the reason is surfaced into `stderr`,
/// so callers have one channel for both git's own errors and spawn failures.
/// `stdout` and
/// `stderr` are raw bytes — callers that read file contents out of git
/// (`git show`) need the undecoded buffer, not a lossy UTF-8 string.
#[derive(Debug)]
pub struct GitOutput {
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Synchronously invoke `git` with `args` in `cwd`, returning its status and raw
/// output. A failure to spawn git is not an error here: it yields `status: None`
/// with the spawn error surfaced into `stderr`, so callers can handle it
/// alongside git's own failures.
pub fn run_git(args: &[&str], cwd: &Path) -> GitOutput {
    let mut command = Command::new("git");
    command.args(args).current_dir(cwd);
    clear_git_environment(&mut command);
    match command.output() {
        Ok(out) => GitOutput {
            status: out.status.code(),
            stdout: out.stdout,
            stderr: out.stderr,
        },
        Err(err) => GitOutput {
            status: None,
            stdout: Vec::new(),
            stderr: format!("{err}").into_bytes(),
        },
    }
}

/// eval-magic's declared host requirement, stated once and reused by every
/// surface that can carry Markdown: the shell-discovery errors below, the `run`
/// preflight warnings, and the generated `RUNBOOK.md` and `dispatch-manifest.md`.
/// `--help` restates it in `cli::help::AFTER_HELP` instead, hard-wrapped and
/// without backticks, because clap renders into a terminal rather than Markdown.
///
/// A POSIX shell is the whole tooling requirement. Harness `exec_template`s ship
/// as POSIX command lines (`</dev/null`, `&&`, `\` continuations), and
/// `dispatch` spawns them itself; nothing on that path shells out to a separate
/// toolchain. Windows users run the Linux build and its workspace inside WSL.
pub(crate) const POSIX_TOOLING_REQUIREMENT: &str = "`eval-magic` supports Linux and macOS. On Windows, run `eval-magic` inside WSL; native Windows is unsupported. Git and a POSIX shell are required. Set EVAL_MAGIC_SH to select a specific `sh`.";

/// First executable named `name` on `PATH`, or `None`.
fn find_on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
}

/// Locate a POSIX shell. `override_path` carries the operator's `EVAL_MAGIC_SH`
/// value and is passed in rather than read here so tests can exercise it
/// without mutating process environment.
///
/// Only ever searches for `sh`: first on `PATH`, then at `/bin/sh`.
fn discover_posix_shell(override_path: Option<&OsStr>) -> Result<PathBuf, String> {
    if let Some(value) = override_path {
        let path = PathBuf::from(value);
        if path.is_file() {
            return Ok(path);
        }
        // A configured-but-wrong override is an error, not a fallback: silently
        // discovering a different shell would hide the misconfiguration.
        return Err(format!(
            "EVAL_MAGIC_SH points at {}, which is not a file. {POSIX_TOOLING_REQUIREMENT}",
            path.display()
        ));
    }
    if let Some(found) = find_on_path("sh") {
        return Ok(found);
    }
    let posix_default = PathBuf::from("/bin/sh");
    if posix_default.is_file() {
        return Ok(posix_default);
    }
    Err(format!("no POSIX shell found. {POSIX_TOOLING_REQUIREMENT}"))
}

/// The resolved POSIX shell, discovered once per process. Callers use this
/// instead of hardcoding `/bin/sh` so an operator can select a different `sh`.
pub(crate) fn posix_shell() -> Result<&'static Path, &'static str> {
    static SHELL: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    match SHELL.get_or_init(|| discover_posix_shell(std::env::var_os("EVAL_MAGIC_SH").as_deref())) {
        Ok(shell) => Ok(shell.as_path()),
        Err(message) => Err(message.as_str()),
    }
}

/// How a command run through the shell ended.
#[derive(Debug)]
pub(crate) enum ShellOutcome {
    /// The child finished on its own, with this status.
    Exited(ExitStatus),
    /// The child outran its deadline and was killed.
    TimedOut,
}

/// How often a timed child is re-checked. Short enough that a deadline is
/// honored promptly, long enough that waiting on a half-hour dispatch costs
/// nothing measurable.
const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Wait for `child`, or kill it once `timeout` elapses. `kill` runs on expiry; the child is
/// then reaped and reported as `TimedOut`. Without a timeout this simply waits.
fn wait_with_deadline(
    child: &mut Child,
    timeout: Option<Duration>,
    kill: impl FnOnce(&mut Child),
) -> Result<ShellOutcome, String> {
    let Some(timeout) = timeout else {
        return child
            .wait()
            .map(ShellOutcome::Exited)
            .map_err(|error| error.to_string());
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(ShellOutcome::Exited(status)),
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill(child);
                    let _ = child.wait();
                    return Ok(ShellOutcome::TimedOut);
                }
                sleep(CHILD_POLL_INTERVAL);
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// Run `command` through the resolved POSIX shell with `cwd` as the child's
/// working directory and `env` layered onto the inherited environment. With a
/// `timeout`, a child that outruns it is killed and reported as
/// [`ShellOutcome::TimedOut`] rather than blocking the caller; without one, the
/// call blocks until the child exits.
///
/// Both the working directory and the environment travel through the spawn
/// rather than through process-global state, which is what lets several
/// dispatches run concurrently in their own task environments.
///
/// All three standard streams are detached from the terminal. A harness template
/// redirects its own stdout and stderr to capture files. Leaving those streams
/// detached also keeps a descendant's open pipe from blocking the timeout.
pub(crate) fn run_in_posix_shell(
    command: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    timeout: Option<Duration>,
) -> Result<ShellOutcome, String> {
    run_in_posix_shell_with_stdin(command, cwd, env, timeout, None)
}

/// Like [`run_in_posix_shell`], with an optional prepared file attached to stdin.
pub(crate) fn run_in_posix_shell_with_stdin(
    command: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    timeout: Option<Duration>,
    stdin: Option<File>,
) -> Result<ShellOutcome, String> {
    let shell = posix_shell().map_err(str::to_string)?;
    let mut process = Command::new(shell);
    process.arg("-c").arg(command).current_dir(cwd);
    // The recipe runs agents and checks inside a task repository, so the
    // caller's own repository routing must not reach it; `env` is applied after.
    clear_git_environment(&mut process);
    let mut child = process
        .envs(env)
        .stdin(stdin.map_or_else(Stdio::null, Stdio::from))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("failed to start {}: {error}", shell.display()))?;
    wait_with_deadline(&mut child, timeout, |child| {
        let _ = child.kill();
    })
}

/// What a captured run produced: how it ended and everything it wrote to either stream.
#[derive(Debug)]
pub(crate) struct CapturedRun {
    pub outcome: ShellOutcome,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Run `command` through the resolved POSIX shell like [`run_in_posix_shell`], but keep what
/// it writes.
///
/// stdin is `null`. stdout and stderr go to unlinked temporary files, not pipes, so a
/// grandchild that outlives the shell cannot hold a pipe open and stall the read. The child
/// leads its own process group, and a timeout kills that whole group, so a test runner the
/// command started dies with it. Output written before the kill is returned along with
/// [`ShellOutcome::TimedOut`]. Every I/O failure is reported as a message; the caller decides
/// whether that is a setup error.
pub(crate) fn run_captured_in_posix_shell(
    command: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    timeout: Option<Duration>,
) -> Result<CapturedRun, String> {
    let shell = posix_shell().map_err(str::to_string)?;
    let mut process = Command::new(shell);
    process.arg("-c").arg(command).current_dir(cwd);
    clear_git_environment(&mut process);
    process.envs(env);
    run_captured_command(&mut process, timeout)
}

/// Run a configured command with captured streams and an optional deadline.
pub(crate) fn run_captured_command(
    process: &mut Command,
    timeout: Option<Duration>,
) -> Result<CapturedRun, String> {
    let capture = |what: &str| {
        tempfile::tempfile().map_err(|error| format!("could not create a file for {what}: {error}"))
    };
    let mut stdout_file = capture("the command's stdout")?;
    let mut stderr_file = capture("the command's stderr")?;
    let duplicate = |file: &std::fs::File| {
        file.try_clone()
            .map_err(|error| format!("could not share a capture file with the command: {error}"))
    };

    let mut child = process
        .stdin(Stdio::null())
        .stdout(Stdio::from(duplicate(&stdout_file)?))
        .stderr(Stdio::from(duplicate(&stderr_file)?))
        .process_group(0)
        .spawn()
        .map_err(|error| {
            format!(
                "failed to start {}: {error}",
                Path::new(process.get_program()).display()
            )
        })?;
    let terminate = |child: &mut Child| {
        if let Ok(shell) = posix_shell() {
            kill_process_group(shell, child.id());
        }
        let _ = child.kill();
    };
    let outcome = wait_with_deadline(&mut child, timeout, terminate).inspect_err(|_| {
        terminate(&mut child);
        let _ = child.wait();
    })?;

    let read_back = |file: &mut std::fs::File, what: &str| {
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(0))
            .and_then(|_| file.read_to_end(&mut bytes))
            .map_err(|error| format!("could not read back the command's {what}: {error}"))?;
        Ok::<_, String>(bytes)
    };
    Ok(CapturedRun {
        outcome,
        stdout: read_back(&mut stdout_file, "stdout")?,
        stderr: read_back(&mut stderr_file, "stderr")?,
    })
}

/// SIGKILL every process in the group `pgid` leads. Best effort: the group may already be gone.
fn kill_process_group(shell: &Path, pgid: u32) {
    let _ = Command::new(shell)
        .arg("-c")
        .arg(format!("kill -s KILL -- -{pgid}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Announce that `test` is being skipped, `reason` explaining what the host
/// lacks. Returns `true` so a caller can `return` on it.
///
/// A skipped test still reports as passing, so the skip has to be impossible to
/// lose track of: setting `EVAL_MAGIC_REQUIRE_POSIX_TOOLS` (CI does) turns every
/// skip into a failure. One place owns that policy so each capability check does
/// not re-decide it.
#[cfg(test)]
pub(crate) fn report_skip(test: &str, reason: &str) -> bool {
    assert!(
        std::env::var_os("EVAL_MAGIC_REQUIRE_POSIX_TOOLS").is_none(),
        "{test} was skipped for a missing capability: {reason}. \
         Provide it, or unset EVAL_MAGIC_REQUIRE_POSIX_TOOLS to allow skipping"
    );
    eprintln!("skipping {test}: {reason}");
    true
}

/// The `eval-magic` binary a unit test spawns as its `__fixture` child.
///
/// Cargo sets `CARGO_BIN_EXE_<name>` only for integration tests, so a unit
/// test finds the binary beside its own build output instead. That output no
/// longer always sits next to the binary: newer Cargo keeps it under
/// `<target>/<profile>/build/<crate>/<hash>/out/`, a layout assert_cmd's
/// `cargo_bin` fallback does not search. Walking up from the test executable
/// finds `<target>/<profile>/eval-magic` under both layouts. The binary is
/// built by `cargo test`; `cargo test --lib` alone does not build it.
#[cfg(test)]
pub(crate) fn test_binary_path() -> std::path::PathBuf {
    let name = format!("eval-magic{}", std::env::consts::EXE_SUFFIX);
    if let Some(path) = std::env::var_os("CARGO_BIN_EXE_eval-magic") {
        return path.into();
    }
    let exe = std::env::current_exe().expect("test executable path");
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| {
            panic!(
                "no eval-magic binary above {}; run `cargo test`, which builds bins, or \
                 `cargo build` first",
                exe.display()
            )
        })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use super::*;

    /// A successful git command returns exit status 0 and writes to stdout.
    /// Run against this crate's own repo, which has commit history.
    #[test]
    fn run_git_success_status_and_stdout() {
        let res = run_git(
            &["rev-parse", "--short", "HEAD"],
            env!("CARGO_MANIFEST_DIR").as_ref(),
        );
        assert_eq!(res.status, Some(0));
        assert!(String::from_utf8_lossy(&res.stdout).trim().len() > 3);
    }

    /// A git command that fails (bad ref) returns a non-zero status.
    #[test]
    fn run_git_failing_command_nonzero() {
        let res = run_git(
            &["rev-parse", "not-a-real-ref-xyz"],
            env!("CARGO_MANIFEST_DIR").as_ref(),
        );
        assert_ne!(res.status, Some(0));
    }

    /// When git itself cannot be spawned (here, a nonexistent cwd), the status
    /// is `None` and the spawn error is surfaced into stderr — the contract is
    /// the null status plus a readable reason, not any particular error-code
    /// spelling.
    #[test]
    fn run_git_spawn_error_surfaced() {
        let res = run_git(
            &["rev-parse", "HEAD"],
            "/nonexistent-dir-for-rungit-test".as_ref(),
        );
        assert_eq!(res.status, None);
        assert!(res.stdout.is_empty());
        // Deliberately not matched against an errno spelling: the contract is a
        // readable reason, not any particular libc wording.
        let reason = String::from_utf8_lossy(&res.stderr);
        assert!(
            !reason.trim().is_empty(),
            "spawn failure reported no reason"
        );
    }

    #[test]
    fn discover_posix_shell_accepts_an_explicit_override() {
        let existing = std::env::current_exe().unwrap();
        assert_eq!(
            discover_posix_shell(Some(existing.as_os_str())).unwrap(),
            existing
        );
    }

    /// A configured-but-wrong override is an error, never a silent fallback to
    /// discovery: the operator asked for a specific shell and needs to be told
    /// it is not there.
    #[test]
    fn discover_posix_shell_rejects_a_missing_override_with_setup_guidance() {
        let error = discover_posix_shell(Some("/nonexistent-shell-for-tests".as_ref()))
            .expect_err("a missing override should not fall through to discovery");
        assert!(error.contains("EVAL_MAGIC_SH"), "{error}");
        assert!(error.contains("/nonexistent-shell-for-tests"), "{error}");
        assert!(error.contains("WSL"), "{error}");
        assert!(error.contains("native Windows is unsupported"), "{error}");
        // A POSIX shell is the whole requirement now. `jq` was only ever needed
        // by the generated recipes an operator pasted, and the runner dispatches
        // directly instead.
        assert!(!error.contains("jq"), "{error}");
    }

    /// A POSIX shell is a declared development requirement, not a capability the
    /// suite probes for: the scripted-turn tests spawn a `#!/bin/sh` harness stub
    /// through the resolved shell and cannot skip. Asserting discovery outright
    /// makes that requirement fail here — one line, naming the fix — instead of
    /// somewhere deeper in the run boundary.
    #[test]
    fn discover_posix_shell_finds_a_real_shell() {
        let shell = discover_posix_shell(None).unwrap_or_else(|error| {
            panic!("a POSIX shell is required to develop eval-magic: {error}")
        });
        assert!(shell.is_file(), "{} is not a file", shell.display());
    }

    /// The declared requirement names the complete Windows support boundary:
    /// eval-magic itself runs inside WSL, using the supported Linux build.
    #[test]
    fn the_declared_requirement_directs_windows_users_to_wsl() {
        assert!(
            POSIX_TOOLING_REQUIREMENT.contains("inside WSL"),
            "{POSIX_TOOLING_REQUIREMENT}"
        );
        assert!(
            POSIX_TOOLING_REQUIREMENT.contains("native Windows is unsupported"),
            "{POSIX_TOOLING_REQUIREMENT}"
        );
    }

    #[test]
    fn report_skip_panics_only_when_coverage_is_enforced() {
        // The unenforced path is the one this suite runs under; the enforced
        // path is covered by CI setting the variable.
        assert!(
            std::env::var_os("EVAL_MAGIC_REQUIRE_POSIX_TOOLS").is_some()
                || report_skip("demo", "a demo capability")
        );
    }

    /// Build a `__fixture` command line for `sh -c`. Quoting every argument keeps
    /// paths with spaces and literal fixture values intact.
    fn fixture(args: &[&str]) -> String {
        let exe = super::test_binary_path();
        assert!(
            exe.is_file(),
            "the __fixture command needs the eval-magic binary at {}; \
             run `cargo test`, which builds bins, or `cargo build` first",
            exe.display()
        );
        let mut command = format!("\"{}\" __fixture", exe.display());
        for arg in args {
            command.push_str(&format!(" \"{arg}\""));
        }
        command
    }

    /// The child's own exit status reaches the caller, so a dispatch can tell a
    /// harness failure from a runner failure.
    #[test]
    fn a_shell_command_reports_the_child_exit_status() {
        let outcome = run_in_posix_shell(
            &fixture(&["--exit", "3"]),
            Path::new("."),
            &BTreeMap::new(),
            None,
        )
        .expect("the fixture runs");
        match outcome {
            ShellOutcome::Exited(status) => assert_eq!(status.code(), Some(3)),
            ShellOutcome::TimedOut => panic!("an untimed command cannot time out"),
        }
    }

    /// A child that outruns its deadline is killed and reported, rather than
    /// blocking the caller forever. This is the whole reason a campaign can
    /// survive one hung dispatch.
    #[test]
    fn a_shell_command_that_outruns_its_timeout_is_killed_and_reported() {
        let outcome = run_in_posix_shell(
            &fixture(&["--sleep-ms", "10000"]),
            Path::new("."),
            &BTreeMap::new(),
            Some(Duration::from_millis(100)),
        )
        .expect("the fixture spawns");
        assert!(
            matches!(outcome, ShellOutcome::TimedOut),
            "expected a timeout, got {outcome:?}"
        );
    }

    /// Per-task environment reaches the child. Concurrent dispatches each carry
    /// their own map, so this must travel through the spawn rather than through
    /// the parent's environment.
    #[test]
    fn a_shell_command_carries_the_supplied_environment() {
        let env = BTreeMap::from([("EVAL_MAGIC_PROBE".to_string(), "carried".to_string())]);
        let outcome = run_in_posix_shell(
            &fixture(&["--require-env", "EVAL_MAGIC_PROBE=carried"]),
            Path::new("."),
            &env,
            None,
        )
        .expect("the fixture runs");
        match outcome {
            ShellOutcome::Exited(status) => assert!(status.success(), "{status}"),
            ShellOutcome::TimedOut => panic!("an untimed command cannot time out"),
        }
    }

    /// The child runs in the directory it was given, not the runner's cwd —
    /// what keeps concurrent dispatches in their own private task envs.
    #[test]
    fn a_shell_command_runs_in_the_directory_it_was_given() {
        let dir = tempfile::TempDir::new().unwrap();
        run_in_posix_shell(
            &fixture(&["--text", "here", "--write", "marker.txt"]),
            dir.path(),
            &BTreeMap::new(),
            None,
        )
        .expect("the fixture runs");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("marker.txt")).unwrap(),
            "here"
        );
    }

    /// The status and both streams of a captured run reach the caller intact.
    #[test]
    fn a_captured_command_reports_its_status_and_both_streams() {
        let run = run_captured_in_posix_shell(
            &fixture(&["--text", "out", "--stderr", "err", "--exit", "3"]),
            Path::new("."),
            &BTreeMap::new(),
            None,
        )
        .expect("the fixture runs");
        match run.outcome {
            ShellOutcome::Exited(status) => assert_eq!(status.code(), Some(3)),
            ShellOutcome::TimedOut => panic!("an untimed command cannot time out"),
        }
        assert_eq!(run.stdout, b"out");
        assert_eq!(run.stderr, b"err");
    }

    /// A captured run keeps the per-call environment and working directory,
    /// like [`run_in_posix_shell`].
    #[test]
    fn a_captured_command_carries_its_environment_and_directory() {
        let dir = tempfile::TempDir::new().unwrap();
        let env = BTreeMap::from([("EVAL_MAGIC_PROBE".to_string(), "carried".to_string())]);
        let run = run_captured_in_posix_shell(
            &fixture(&[
                "--require-env",
                "EVAL_MAGIC_PROBE=carried",
                "--text",
                "here",
                "--write",
                "marker.txt",
            ]),
            dir.path(),
            &env,
            None,
        )
        .expect("the fixture runs");
        match run.outcome {
            ShellOutcome::Exited(status) => assert!(status.success(), "{status}"),
            ShellOutcome::TimedOut => panic!("an untimed command cannot time out"),
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("marker.txt")).unwrap(),
            "here"
        );
    }

    /// A timeout still returns what the command had written, and returns
    /// promptly even though the command would have slept far longer.
    #[test]
    fn a_captured_command_that_outruns_its_timeout_returns_the_output_it_had_written() {
        let command = format!(
            "{} ; {}",
            fixture(&["--text", "before"]),
            fixture(&["--sleep-ms", "20000"])
        );
        let started = Instant::now();
        // Long enough for a loaded host to start the first fixture and let it write; far
        // shorter than the second fixture's sleep.
        let run = run_captured_in_posix_shell(
            &command,
            Path::new("."),
            &BTreeMap::new(),
            Some(Duration::from_secs(2)),
        )
        .expect("the fixture spawns");
        assert!(
            matches!(run.outcome, ShellOutcome::TimedOut),
            "expected a timeout, got {:?}",
            run.outcome
        );
        assert_eq!(run.stdout, b"before");
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "the timeout must not wait for the command: {:?}",
            started.elapsed()
        );
    }

    /// A timeout kills everything the shell started, not only the shell: a
    /// backgrounded process that would write its marker after the deadline never does.
    #[test]
    fn a_timed_out_command_takes_its_whole_process_group_with_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let command = format!(
            "{} & {}",
            fixture(&[
                "--sleep-ms",
                "3000",
                "--text",
                "done",
                "--write",
                "marker.txt"
            ]),
            fixture(&["--sleep-ms", "20000"])
        );
        let run = run_captured_in_posix_shell(
            &command,
            dir.path(),
            &BTreeMap::new(),
            Some(Duration::from_millis(200)),
        )
        .expect("the fixture spawns");
        assert!(
            matches!(run.outcome, ShellOutcome::TimedOut),
            "expected a timeout, got {:?}",
            run.outcome
        );
        // Past the survivor's own delay, so a process that outlived the kill has written by now.
        std::thread::sleep(Duration::from_millis(3500));
        assert!(
            !dir.path().join("marker.txt").exists(),
            "the backgrounded process outlived the timeout"
        );
    }

    #[test]
    fn git_routing_vars_cover_everything_git_calls_repository_local() {
        let output = Command::new("git")
            .args(["rev-parse", "--local-env-vars"])
            .output()
            .expect("git runs");
        assert!(output.status.success());
        let missing: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|name| !name.is_empty() && !GIT_ROUTING_ENV_VARS.contains(name))
            .map(str::to_string)
            .collect();
        assert!(
            missing.is_empty(),
            "git-local variables not scrubbed by clear_git_environment: {missing:?}"
        );
    }

    #[test]
    fn agent_environment_validation_accepts_portable_names_and_empty_values() {
        assert!(validate_agent_environment_entry("TZ", "UTC").is_ok());
        assert!(validate_agent_environment_entry("_EMPTY", "").is_ok());
        assert!(validate_agent_environment_entry("MODE_2", "a=b").is_ok());
    }

    #[test]
    fn agent_environment_validation_rejects_unsafe_names_values_and_git_routing() {
        for name in ["", "9TZ", "BAD-NAME", "GIT_DIR", "GIT_WORK_TREE"] {
            let error = validate_agent_environment_entry(name, "value").unwrap_err();
            assert!(error.contains(name), "{name:?}: {error}");
        }
        let error = validate_agent_environment_entry("TZ", "bad\0value").unwrap_err();
        assert!(error.contains("NUL"), "{error}");
    }
}
