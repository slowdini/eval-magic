//! What happens to a running harness when `dispatch` stops waiting for it: at the `--timeout`
//! deadline, and when the operator interrupts eval-magic itself.

use super::{ONE_SHOT_EVALS, prepare_one_shot_run, stub_exec_template};
use crate::helpers::*;
use std::fs;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// How long a process may take to appear or disappear on a loaded host. The harness stand-in
/// sleeps far longer, so one that was never stopped cannot pass by finishing on its own.
const PATIENCE: Duration = Duration::from_secs(20);
const HARNESS_SLEEP_MS: &str = "120000";

/// The signals an operator, a closed terminal or a supervisor stops eval-magic with.
const STOP_SIGNALS: [i32; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT];

fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether a process with this ID exists. Signal 0 checks without sending anything.
fn is_alive(pid: i32) -> bool {
    // SAFETY: `kill` takes two integers and touches no memory of this process.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Send `signal` to every process in the group `leader` leads.
fn signal_group(leader: &Child, signal: i32) {
    // SAFETY: `killpg` takes two integers and touches no memory of this process.
    let sent = unsafe { libc::killpg(leader.id() as i32, signal) };
    assert_eq!(sent, 0, "{}", std::io::Error::last_os_error());
}

/// Start `command` the way an interactive shell starts a foreground job: at the head of its own
/// process group and with the default action for every signal. The suite itself may run with some
/// of them ignored, as a shell does for a background job, and a child would inherit that.
fn spawn_foreground_job(command: &mut Command) -> Child {
    spawn_job_ignoring(&[], command)
}

/// [`spawn_foreground_job`] with the signals in `ignored` ignored from the start, which `exec`
/// preserves.
fn spawn_job_ignoring(ignored: &'static [i32], command: &mut Command) -> Child {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    // SAFETY: the closure runs between fork and exec and calls only `signal`, which is
    // async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            for signal in STOP_SIGNALS {
                let action = if ignored.contains(&signal) {
                    libc::SIG_IGN
                } else {
                    libc::SIG_DFL
                };
                libc::signal(signal, action);
            }
            Ok(())
        })
    };
    command.spawn().unwrap()
}

/// The process ID a `--write-pid` fixture recorded, once it has started.
fn recorded_pid(path: &Path) -> i32 {
    let mut pid = None;
    wait_until("the fixture records its process ID", || {
        pid = fs::read_to_string(path)
            .ok()
            .and_then(|body| body.parse().ok());
        pid.is_some()
    });
    pid.unwrap()
}

/// Fail unless the process ends. One that does not is killed first, so a failing test leaves
/// nothing running.
fn assert_stops(what: &str, pid: i32) {
    let deadline = Instant::now() + PATIENCE;
    while is_alive(pid) {
        if Instant::now() >= deadline {
            // SAFETY: as in `is_alive`.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            panic!("{what} is still running");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A prepared one-shot iteration whose harness logs its start, records its process ID and hangs.
///
/// Told to stop, the harness needs a second to clean up, while the shell that leads its process
/// group is gone at once. That is how a real CLI behaves, and it leaves time for a runner that
/// only watches the shell to record a result or start the next task.
struct HungCampaign {
    tmp: tempfile::TempDir,
    skill_dir: PathBuf,
    cwd: PathBuf,
}

impl HungCampaign {
    fn prepare() -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        let (skill_dir, cwd) = setup(tmp.path(), ONE_SHOT_EVALS);
        prepare_one_shot_run(&skill_dir, &cwd, "codex");
        let campaign = Self {
            tmp,
            skill_dir,
            cwd,
        };
        // The trailing command keeps the shell from replacing itself with the subshell, which
        // would leave no separate leader.
        stub_exec_template(
            &campaign.cwd,
            &format!(
                "( trap '{}' TERM; {} ) && : <eval-root> <outputs_dir> <dispatch_prompt_path>",
                fixture(&["--sleep-ms", "1000"]),
                fixture(&[
                    "--append-started",
                    &campaign.starts().to_string_lossy(),
                    "--write-pid",
                    &campaign.pid_file().to_string_lossy(),
                    "--sleep-ms",
                    HARNESS_SLEEP_MS,
                ])
            ),
        );
        campaign
    }

    fn pid_file(&self) -> PathBuf {
        self.tmp.path().join("harness.pid")
    }

    fn starts(&self) -> PathBuf {
        self.tmp.path().join("harness-starts.log")
    }

    fn started(&self) -> usize {
        fs::read_to_string(self.starts()).unwrap().lines().count()
    }

    /// The `dispatch` invocation for the whole plan, one task at a time.
    fn dispatch_args(&self) -> Vec<String> {
        let mut args = vec!["dispatch".to_string(), "--skill-dir".to_string()];
        args.push(self.skill_dir.to_string_lossy().into_owned());
        args.extend(
            [
                "--skill",
                "mr-review",
                "--iteration",
                "1",
                "--harness",
                "codex",
                "--jobs",
                "1",
            ]
            .map(str::to_string),
        );
        args
    }

    fn completion_artifacts(&self) -> Vec<PathBuf> {
        let dispatch = read_json(&iteration_dir(&self.cwd).join("dispatch.json"));
        dispatch["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|task| resolve_task_path(&self.cwd, &task["conversation_path"]))
            .filter(|path| path.exists())
            .collect()
    }
}

/// Wait for eval-magic to end, killing it rather than hanging the suite if it does not.
fn wait_for_exit(child: &mut Child) -> ExitStatus {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("eval-magic did not exit");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The deadline stops the harness itself, not only the shell that started it. A survivor keeps
/// spending tokens and changing the environment after the result is recorded.
#[test]
fn a_timed_out_harness_is_not_left_running() {
    let campaign = HungCampaign::prepare();

    let mut command = skill_eval();
    command
        .current_dir(&campaign.cwd)
        .args(campaign.dispatch_args())
        .args(["--task-index", "0", "--timeout", "2"])
        .assert()
        .failure()
        .stdout(predicates::str::contains("1 timed out"));

    let harness = recorded_pid(&campaign.pid_file());
    assert_stops("the timed-out harness", harness);
}

/// Ctrl-C reaches every process in the terminal's foreground group. The harness is not in it, so
/// eval-magic has to pass the stop on. It dies from the signal it was sent, starts nothing else,
/// and records nothing for the task it cut short, so a rerun retries it.
#[test]
fn interrupting_dispatch_stops_the_harness_and_records_nothing() {
    for signal in STOP_SIGNALS {
        let campaign = HungCampaign::prepare();
        let mut dispatch = spawn_foreground_job(
            skill_eval_process()
                .current_dir(&campaign.cwd)
                .args(campaign.dispatch_args()),
        );
        let harness = recorded_pid(&campaign.pid_file());

        signal_group(&dispatch, signal);

        let status = wait_for_exit(&mut dispatch);
        assert_eq!(status.signal(), Some(signal), "{status}");
        assert_stops("the interrupted harness", harness);
        assert_eq!(campaign.started(), 1, "no further task may start");
        assert_eq!(
            campaign.completion_artifacts(),
            Vec::<PathBuf>::new(),
            "an interrupted task is retried, so it has no completion artifact"
        );
    }
}

/// `nohup` starts a command with the hangup signal ignored so that it outlives its terminal.
/// Taking over the signal must not undo that.
#[test]
fn a_hangup_ignored_at_startup_does_not_stop_dispatch() {
    let campaign = HungCampaign::prepare();
    let mut dispatch = spawn_job_ignoring(
        &[libc::SIGHUP],
        skill_eval_process()
            .current_dir(&campaign.cwd)
            .args(campaign.dispatch_args()),
    );
    let harness = recorded_pid(&campaign.pid_file());

    signal_group(&dispatch, libc::SIGHUP);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        dispatch.try_wait().unwrap().is_none(),
        "dispatch must outlive the hangup"
    );
    assert!(is_alive(harness), "the harness must outlive the hangup");

    signal_group(&dispatch, libc::SIGTERM);
    let status = wait_for_exit(&mut dispatch);
    assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}");
    assert_stops("the terminated harness", harness);
}

/// Commands `run` executes to prepare an environment are stopped by an interrupt too.
#[test]
fn interrupting_run_stops_the_setup_command() {
    let tmp = tempfile::TempDir::new().unwrap();
    let pid_file = tmp.path().join("setup.pid");
    let command = fixture(&[
        "--write-pid",
        &pid_file.to_string_lossy(),
        "--sleep-ms",
        HARNESS_SLEEP_MS,
    ]);
    let evals = serde_json::json!({
        "skill_name": "mr-review",
        "setup": { "command": format!("{command} && :") },
        "evals": [{ "id": "e1", "prompt": "Fix it.", "expected_output": "fixed" }]
    });
    let (skill_dir, cwd) = setup(tmp.path(), &evals.to_string());
    let mut run = spawn_foreground_job(
        skill_eval_process()
            .current_dir(&cwd)
            .args(["run", "--skill-dir"])
            .arg(&skill_dir)
            .args(["--skill", "mr-review", "--mode", "new-skill"])
            .args(["--harness", "codex", "--no-guard"]),
    );
    let setup_command = recorded_pid(&pid_file);

    signal_group(&run, libc::SIGINT);

    let status = wait_for_exit(&mut run);
    assert_eq!(status.signal(), Some(libc::SIGINT), "{status}");
    assert_stops("the interrupted setup command", setup_command);
}
