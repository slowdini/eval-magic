use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::core::{CaptureTask, ConversationEvent, runtime::test_binary_path};
use tempfile::TempDir;

use super::*;

mod guarded;
mod plan;
mod steering;

/// Exchange a line of client input for each scripted group of server messages.
/// No Codex binary, network, credentials, user config or shell involved.
struct Server {
    dir: TempDir,
    config: RoundConfig,
    script: Vec<Vec<Value>>,
    output: Vec<u8>,
}

fn event(method: &str, item: Value) -> Value {
    json!({"method":method,"params":{"threadId":"thread","turnId":"turn","item":item}})
}

fn turn(method: &str, status: &str) -> Value {
    json!({"method":method, "params":{"threadId":"thread","turn":{"id":"turn","status":status}}})
}

fn lines(bytes: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

impl Server {
    fn new(round: u32) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cell = dir.path().canonicalize().unwrap();
        let mut attempt = CaptureAttempt::start(
            &cell,
            CaptureTask::new("eval", "arm", None),
            "attempt".into(),
            "events.jsonl".into(),
        )
        .unwrap();
        for n in 1..=round {
            attempt
                .enter(
                    &cell,
                    &cell,
                    &ConversationEvent::UserMessage {
                        ordinal: n,
                        round: n,
                        text: "hello".into(),
                        origin: None,
                        mode: None,
                    },
                    (n > 1).then_some("thread"),
                    None,
                )
                .unwrap();
            if n < round {
                attempt.finish_round().unwrap();
            }
        }
        let config = RoundConfig {
            attempt_id: "attempt".into(),
            cell: cell.clone(),
            cwd: cell.clone(),
            model: Some("model".into()),
            prompt: "read the prompt file".into(),
            round,
            session_id: (round > 1).then(|| "thread".into()),
            deadline_ms: None,
            guard_policy: None,
            private_git: None,
            interaction: None,
            disable_plugins: false,
            plan: false,
            reset_to_default: false,
        };
        let script = vec![
            vec![json!({"id":1,"result":{}})],
            vec![],
            vec![json!({"id":2,"result":{
                "thread":{"id":"thread","cwd":cell,"preview":"private","turns":[]},
                "sandbox":{"type":"workspaceWrite","networkAccess":false,"writableRoots":[]},
                "cwd":cell,"approvalPolicy":"never","model":"model"
            }})],
            vec![
                turn("turn/started", "inProgress"),
                json!({"id":3,"result":{"turn":{"id":"turn","status":"inProgress"}}}),
                event(
                    "item/completed",
                    json!({"id":"u","type":"userMessage","content":[{"type":"text","text":"private"}]}),
                ),
                event(
                    "item/completed",
                    json!({"id":"a","type":"agentMessage","text":"OK","memoryCitation":"private"}),
                ),
                turn("turn/completed", "completed"),
            ],
        ];
        Self {
            dir,
            config,
            script,
            output: Vec::new(),
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(test_binary_path());
        command.arg("__fixture").current_dir(self.dir.path());
        command
    }

    fn replay(&mut self) -> anyhow::Result<()> {
        let script: Vec<_> = self
            .script
            .iter()
            .map(|replies| {
                replies
                    .iter()
                    .map(|value| format!("{value}\n"))
                    .collect::<String>()
            })
            .collect();
        self.run_script(script)
    }

    fn run_script(&mut self, script: Vec<String>) -> anyhow::Result<()> {
        let mut command = self.command();
        fs::write(
            self.dir.path().join("responses"),
            serde_json::to_vec(&script)?,
        )
        .unwrap();
        command.args(["--capture-stdin", "requests", "--stdio-replay", "responses"]);
        execute(
            &self.config,
            command,
            Instant::now() + Duration::from_secs(4),
            &mut self.output,
        )
    }

    fn requests(&self) -> Vec<Value> {
        lines(&fs::read(self.dir.path().join("requests")).unwrap())
    }
}

#[test]
fn starts_and_resumes_one_turn_without_replaying_or_leaking_history() {
    for round in [1, 2] {
        let mut server = Server::new(round);
        server.replay().unwrap();
        let requests = server.requests();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[0]["method"], "initialize");
        assert_eq!(requests[1]["method"], "initialized");
        let params = &requests[2]["params"];
        assert_eq!(params["cwd"], server.config.cwd.to_str().unwrap());
        assert_eq!(params["model"], "model");
        assert_eq!(params["approvalPolicy"], "never");
        assert_eq!(params["sandbox"], "workspace-write");
        let cwd = server.config.cwd.to_str().unwrap();
        assert_eq!(
            params["config"]["projects"][cwd]["trust_level"],
            "untrusted"
        );
        if round == 1 {
            assert_eq!(requests[2]["method"], "thread/start");
            assert!(params.get("threadId").is_none());
        } else {
            assert_eq!(requests[2]["method"], "thread/resume");
            assert_eq!(params["threadId"], "thread");
            assert_eq!(params["excludeTurns"], true);
        }
        assert_eq!(
            requests[3]["params"],
            json!({"threadId":"thread","input":[{"type":"text","text":"read the prompt file"}]})
        );
        assert_eq!(
            lines(&server.output),
            vec![
                json!({"method":"thread/started","params":{"attemptId":"attempt","round":round,"mode":"default",
                "thread":{"id":"thread","cwd":server.config.cwd,"model":"model"}}}),
                turn("turn/started", "inProgress"),
                event(
                    "item/completed",
                    json!({"id":"a","type":"agentMessage","text":"OK"})
                ),
                turn("turn/completed", "completed")
            ]
        );
    }
}

#[test]
fn no_prompt_for_wrong_launch_or_stale_attempt() {
    for (pointer, bad) in [
        ("/thread/id", json!("wrong")),
        ("/thread/cwd", json!("/")),
        ("/cwd", json!("/")),
        ("/model", json!("other")),
        ("/approvalPolicy", json!("on-request")),
        ("/sandbox/type", json!("dangerFullAccess")),
        ("/sandbox/writableRoots", json!(["/"])),
        ("/sandbox/networkAccess", json!(true)),
    ] {
        let mut server = Server::new(2);
        *server.script[2][0]["result"].pointer_mut(pointer).unwrap() = bad;
        server.script.truncate(3);
        assert!(server.replay().is_err(), "{pointer}");
        assert_eq!(server.requests().len(), 3);
        assert!(server.output.is_empty());
    }
    let mut server = Server::new(2);
    server.config.attempt_id = "overwritten".into();
    assert!(server.replay().is_err());
    assert!(!server.dir.path().join("requests").exists());
}

#[test]
fn mismatched_ids_fail_early_or_mid_turn_but_other_threads_are_excluded() {
    for (i, pointer) in [
        (0, "/params/turn/id"),
        (1, "/id"),
        (3, "/params/turnId"),
        (4, "/params/turn/id"),
    ] {
        let mut server = Server::new(1);
        *server.script[3][i].pointer_mut(pointer).unwrap() = json!("wrong");
        assert!(server.replay().is_err(), "{pointer}");
    }
    let mut server = Server::new(1);
    server.script[3][3]["params"]["threadId"] = json!("another");
    server.replay().unwrap();
    assert_eq!(lines(&server.output).len(), 3);
}

#[test]
fn eof_even_with_exit_zero_and_bad_frames_keep_the_current_prefix() {
    for suffix in ["", "bad\n", "{\"method\":\"turn/completed\"}"] {
        let mut server = Server::new(1);
        server.script[3].pop();
        let mut script: Vec<String> = server
            .script
            .iter()
            .map(|group| group.iter().map(|v| format!("{v}\n")).collect())
            .collect();
        script[3].push_str(suffix);
        assert!(server.run_script(script).is_err());
        assert_eq!(
            lines(&server.output).last().unwrap()["params"]["item"]["text"],
            "OK"
        );
    }
    for status in ["failed", "interrupted"] {
        let mut server = Server::new(1);
        server.script[3][4] = turn("turn/completed", status);
        assert!(server.replay().is_err());
        assert_eq!(
            lines(&server.output).last().unwrap(),
            &turn("turn/completed", status)
        );
    }
}

#[test]
fn codex_round_reports_expired_task_budget_separately_from_a_stale_launch() {
    let mut server = Server::new(1);
    server.config.deadline_ms = Some(0);
    let config = server.dir.path().join("round.json");
    for stale in [false, true] {
        if stale {
            server.config.attempt_id = "stale".into();
        }
        fs::write(&config, serde_json::to_vec(&server.config).unwrap()).unwrap();
        let mut command = Command::new(test_binary_path());
        crate::core::clear_git_environment(&mut command);
        let output = command
            .arg("codex-round")
            .arg("--config")
            .arg(&config)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(if stale { 1 } else { 124 }),
            "{output:?}"
        );
    }
}

#[test]
fn deadline_reaps_a_hung_server() {
    let mut server = Server::new(1);
    let mut command = server.command();
    command.args(["--write-pid", "pid", "--sleep-ms", "60000"]);
    let start = Instant::now();
    assert!(
        execute(
            &server.config,
            command,
            start + Duration::from_secs(1),
            &mut server.output
        )
        .is_err()
    );
    assert!(start.elapsed() < Duration::from_secs(5));
    let pid = fs::read_to_string(server.dir.path().join(Path::new("pid")))
        .unwrap()
        .parse()
        .unwrap();
    // SAFETY: signal zero probes this child PID without delivering any signal.
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
}

#[test]
fn resumed_history_usage_before_turn_start_is_not_new_evidence() {
    let usage = json!({"method":"thread/tokenUsage/updated","params":{
        "threadId":"thread","turnId":"previous","tokenUsage":{"total":{"totalTokens":10}}}});
    let mut server = Server::new(2);
    server.script[3].insert(0, usage.clone());
    server.replay().unwrap();
    assert_eq!(lines(&server.output).len(), 4);

    let mut server = Server::new(2);
    server.script[3].insert(3, usage);
    assert!(server.replay().is_err());
}

#[test]
fn claims_that_conflict_with_the_canonical_start_are_rejected() {
    for (pointer, bad) in [
        ("/result/turn/status", json!("failed")),
        ("/result/turn/id", json!("")),
    ] {
        let mut server = Server::new(1);
        *server.script[3][1].pointer_mut(pointer).unwrap() = bad;
        assert!(server.replay().is_err());
    }
    let mut server = Server::new(1);
    server.script[3][0]["params"]["turnId"] = json!("wrong");
    assert!(server.replay().is_err());
}

fn request(method: &str) -> Value {
    json!({"method":method,"id":9,"params":{"threadId":"thread","turnId":"turn","itemId":"x","reason":"private"}})
}

#[test]
fn denies_approvals_with_a_send_receipt_and_never_approves_an_unrecognized_request() {
    for (method, result) in [
        (
            "item/commandExecution/requestApproval",
            json!({"decision":"decline"}),
        ),
        (
            "item/fileChange/requestApproval",
            json!({"decision":"decline"}),
        ),
        (
            "item/permissions/requestApproval",
            json!({"permissions":{},"scope":"turn"}),
        ),
    ] {
        let mut server = Server::new(1);
        let terminal = server.script[3].pop().unwrap();
        server.script[3].push(request(method));
        server.script.push(vec![terminal]);
        server.replay().unwrap();
        assert_eq!(server.requests()[4], json!({"id":9,"result":result}));
        let capture = lines(&server.output);
        assert_eq!(capture[3]["method"], method);
        assert_eq!(capture[3]["id"], 9);
        assert_eq!(capture[4]["method"], "evalMagic/serverReplySent");
        assert_eq!(capture[4]["params"]["requestId"], 9);
        assert!(!capture[3].to_string().contains("private"));
    }
    let mut server = Server::new(1);
    server.script[3].push(request("unknown"));
    server.script[3].swap(4, 5);
    server.script.push(vec![]);
    assert!(server.replay().is_err());
    assert_eq!(server.requests()[4]["method"], "turn/interrupt");
}

#[test]
fn repeated_request_id_cannot_spend_a_second_reply() {
    let mut server = Server::new(1);
    let terminal = server.script[3].pop().unwrap();
    let approval = request("item/fileChange/requestApproval");
    server.script[3].push(approval.clone());
    server.script.push(vec![approval]);
    server.script.push(vec![terminal]);
    assert!(server.replay().is_err());
    assert_eq!(server.requests()[4]["id"], 9);
    assert_eq!(server.requests()[5]["method"], "turn/interrupt");
}

#[test]
fn superseded_attempt_cannot_publish_a_completion_even_during_output() {
    let server = Server::new(1);
    struct Overwrite<'a> {
        cell: &'a Path,
        bytes: Vec<u8>,
    }
    impl Write for Overwrite<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            if lines(&self.bytes).len() == 3 {
                CaptureAttempt::start(
                    self.cell,
                    CaptureTask::new("eval", "arm", None),
                    "retry".into(),
                    "events.jsonl".into(),
                )?;
            }
            Ok(())
        }
    }
    let mut command = server.command();
    let script: Vec<String> = server
        .script
        .iter()
        .map(|group| group.iter().map(|v| format!("{v}\n")).collect())
        .collect();
    fs::write(
        server.dir.path().join("responses"),
        serde_json::to_vec(&script).unwrap(),
    )
    .unwrap();
    command.args(["--capture-stdin", "requests", "--stdio-replay", "responses"]);
    let mut out = Overwrite {
        cell: &server.config.cell,
        bytes: Vec::new(),
    };
    let result = execute(
        &server.config,
        command,
        Instant::now() + Duration::from_secs(4),
        &mut out,
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("no active capture round")
    );
    assert_eq!(lines(&out.bytes).len(), 3);
}

#[test]
fn early_events_and_unterminated_frames_are_bounded() {
    let mut server = Server::new(1);
    let burst = vec![json!({"method":"noise","params":{}}); 65];
    server.script[3].splice(0..0, burst);
    assert!(
        server
            .replay()
            .unwrap_err()
            .to_string()
            .contains("too many early")
    );

    let mut command = server.command();
    command.args(["--pad", "8388608", "--sleep-ms", "0"]);
    let err = execute(
        &server.config,
        command,
        Instant::now() + Duration::from_secs(5),
        Vec::new(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("oversized or truncated"));
}
