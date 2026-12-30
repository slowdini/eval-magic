//! Private driver for a single Codex app-server turn. The conversation
//! runner owns the attempt, opening text, deadline, and process group.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::{checkout::Frozen, git_profile, guard};
use crate::core::{GuardPolicyConfig, capture_attempt::CaptureAttempt};

mod blocking;
mod events;
mod hooks;
mod steering;
mod transport;

use steering::Steering;
use transport::Client;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RoundConfig {
    pub cell: PathBuf,
    pub attempt_id: String,
    pub round: u32,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub session_id: Option<String>,
    pub prompt: String,
    pub deadline_ms: Option<i64>,
    pub guard_policy: Option<GuardPolicyConfig>,
    #[serde(default)]
    pub private_git: Option<Frozen>,
    #[serde(default)]
    pub interaction: Option<super::questions::Session>,
    #[serde(default)]
    pub disable_plugins: bool,
    #[serde(default)]
    pub plan: bool,
    #[serde(default)]
    pub reset_to_default: bool,
}

impl RoundConfig {
    fn check_attempt(&self) -> Result<()> {
        let attempt = CaptureAttempt::read(&self.cell)?.context("no active capture attempt")?;
        let round = attempt.rounds.last().context("no active capture round")?;
        ensure!(
            attempt.attempt_id == self.attempt_id
                && round.number() == Some(self.round)
                && !round.completed
                && self.session_id == round.expected_session,
            "stale Codex round or unexpected session"
        );
        ensure!(
            (self.round == 1 && self.session_id.is_none())
                || (self.round > 1 && self.session_id.as_ref().is_some_and(|v| !v.is_empty())),
            "invalid Codex resume session"
        );
        Ok(())
    }

    fn server_command(&self) -> Result<Command> {
        let mut command = Command::new("codex");
        if self.disable_plugins {
            command.args(["--disable", "plugins"]);
        }
        if self.private_git.is_some() {
            ensure!(
                self.guard_policy.is_some()
                    && self.interaction.is_none()
                    && !self.plan
                    && !self.reset_to_default,
                "private Git requires a guarded, non-interactive Codex launch"
            );
            command.arg("--strict-config");
            for setting in git_profile::settings(&self.cwd)? {
                command.arg("-c").arg(setting);
            }
        }
        if self.guard_policy.is_some() {
            command.args(["-c", &guard::hook_setting(&self.guard_entry()?)?]);
        }
        command.args(["app-server", "--stdio"]);
        Ok(command)
    }

    fn guard_entry(&self) -> Result<Value> {
        guard::hook_entry(&self.cwd, &std::env::current_exe()?)
    }

    fn mode(&self) -> &'static str {
        if self.plan { "plan" } else { "default" }
    }

    fn thread(&self, client: &mut Client) -> Result<(Value, Value)> {
        // Codex 0.177.4 can persist project trust when workspace-write is
        // requested for a Git checkout. Scope an untrusted override to this
        // thread, including on resume, and keep task-local config inactive.
        let workspace = self.cwd.canonicalize()?;
        let cwd = workspace.to_str().context("invalid Codex workspace path")?;
        let mut params = json!({
            "cwd":cwd,
            "approvalPolicy":"never",
            "config":{"projects":{(cwd):{"trust_level":"untrusted"}}}
        });
        if self.private_git.is_some() {
            let profiles = client.rpc("permissionProfile/list", json!({"cwd":cwd}))?;
            let config = client.rpc("config/read", json!({"cwd":cwd}))?;
            git_profile::verify_config(&workspace, &profiles, &config)?;
            params["permissions"] = git_profile::NAME.into();
        } else {
            params["sandbox"] = "workspace-write".into();
        }
        if let Some(model) = &self.model {
            params["model"] = json!(model);
        }
        let method = if let Some(session) = &self.session_id {
            params["threadId"] = json!(session);
            params["excludeTurns"] = json!(true);
            "thread/resume"
        } else {
            "thread/start"
        };
        let scoped_hook = if self.guard_policy.is_some() {
            let listing = client.rpc("hooks/list", json!({"cwds":[cwd]}))?;
            let hook = hooks::ScopedHook::discover(&workspace, self.guard_entry()?, &listing)?;
            params["config"]["hooks"] = hook.config();
            Some(hook)
        } else {
            None
        };
        let result = client.rpc(method, params)?;
        let thread = events::id(&result["thread"]["id"])?;
        ensure!(
            self.session_id.as_deref().is_none_or(|id| thread == id),
            "unexpected Codex thread"
        );
        let model = events::id(&result["model"])?;
        ensure!(
            self.model.as_deref().is_none_or(|m| m == model),
            "unexpected Codex model"
        );
        for path in [&result["cwd"], &result["thread"]["cwd"]] {
            let cwd = Path::new(path.as_str().context("missing Codex cwd")?);
            ensure!(
                cwd.is_absolute() && cwd.canonicalize()? == workspace,
                "unexpected Codex workspace"
            );
        }
        if self.private_git.is_some() {
            git_profile::verify_thread(&workspace, &result)?;
        } else {
            let sandbox = &result["sandbox"];
            ensure!(
                result["approvalPolicy"] == "never"
                    && sandbox["type"] == "workspaceWrite"
                    && sandbox.get("networkAccess").is_none_or(|v| v == false)
                    && sandbox
                        .get("writableRoots")
                        .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty)),
                "unexpected Codex sandbox or approval policy"
            );
        }
        let mut info = json!({"id":thread,"cwd":self.cwd,"model":model});
        if let Some(hook) = scoped_hook {
            let loaded = client.rpc("hooks/list", json!({"threadId":thread}))?;
            hook.verify_loaded(&loaded)?;
            if self.private_git.is_some() {
                info["privateGit"] = json!({"profile":git_profile::NAME, "hookHash":hook.digest()});
            }
        }
        Ok((info, result["reasoningEffort"].clone()))
    }
}

/// Private exit status passed from `codex-round` to its dispatch monitor.
pub(crate) const TIMEOUT_EXIT: i32 = 124;

pub(crate) enum RoundEnd {
    Completed,
    TimedOut,
}

impl RoundEnd {
    // An RPC or guard can expire earlier. Compare the exact deadline that
    // stopped the operation, not the wall clock after shutdown and reaping.
    fn classify(result: Result<()>, dispatch: Option<Instant>) -> Result<Self> {
        match result {
            Ok(()) => Ok(Self::Completed),
            Err(error)
                if error
                    .downcast_ref::<transport::DeadlineExceeded>()
                    .is_some_and(|timer| Some(timer.0) == dispatch) =>
            {
                Ok(Self::TimedOut)
            }
            Err(error) => Err(error),
        }
    }
}

pub(crate) fn run(config: &RoundConfig, output: impl Write) -> Result<RoundEnd> {
    transport::watch_shutdown()?;
    let budget = config.deadline_ms.map_or(1_800_000, |end| {
        end.saturating_sub(crate::sandbox::now_ms())
    });
    let deadline = Instant::now()
        .checked_add(Duration::from_millis(budget.max(0) as u64))
        .context("invalid Codex round deadline")?;
    let result = execute(config, config.server_command()?, deadline, output);
    RoundEnd::classify(result, config.deadline_ms.map(|_| deadline))
}

fn execute(
    config: &RoundConfig,
    mut command: Command,
    deadline: Instant,
    mut output: impl Write,
) -> Result<()> {
    ensure!(
        config.cell.is_absolute() && config.cwd.is_absolute(),
        "Codex round paths must be absolute"
    );
    ensure!(
        !(config.plan && config.reset_to_default),
        "conflicting Codex collaboration modes"
    );
    config.check_attempt()?;
    command.current_dir(&config.cwd);
    let deadline = if let Some(policy) = &config.guard_policy {
        guard::turn_deadline(&config.cwd, policy, Some(deadline))?
    } else {
        deadline
    };
    let mut client = Client::spawn(command, deadline)?;
    client.rpc(
        "initialize",
        json!({"clientInfo":{"name":"eval_magic","version":env!("CARGO_PKG_VERSION")},
        "capabilities":{"experimentalApi":true}}),
    )?;
    client.send(json!({"method":"initialized","params":{}}))?;
    let (thread_info, effort) = config.thread(&mut client)?;
    let thread = events::id(&thread_info["id"])?;
    if let Some(checkout) = &config.private_git {
        checkout
            .verify(&config.cwd)
            .context("private Git checkout changed during Codex startup")?;
    }
    if let Some(policy) = &config.guard_policy {
        // Startup may have run operator hooks. Recheck the marker before any prompt.
        client.cap_deadline(guard::turn_deadline(&config.cwd, policy, None)?);
    }
    config.check_attempt()?;
    capture(
        &mut output,
        &json!({"method":"thread/started","params":{
        "thread":thread_info,"attemptId":config.attempt_id,"round":config.round,"mode":config.mode()}}),
    )?;

    let mut params = json!({"threadId":thread,"input":[{"type":"text","text":config.prompt}]});
    if config.plan || config.reset_to_default {
        params["collaborationMode"] = json!({
            "mode":config.mode(),
            "settings":{"model":thread_info["model"],"reasoning_effort":effort,"developer_instructions":null}
        });
    }
    let result = client.rpc("turn/start", params)?;
    let turn = events::id(&result["turn"]["id"])?;
    let mut steering = Steering::new(config, thread, turn);
    let outcome = drive(&mut client, &mut steering, &result, &mut output);
    if outcome.is_err() {
        client.interrupt(thread, turn);
    }
    config.check_attempt()?;
    let missed = steering.record_misses(&mut output)?;
    let terminal = outcome?;
    capture(&mut output, &terminal)?;
    ensure!(
        !missed,
        "Codex turn ended without delivering an intended answer"
    );
    let status = &terminal["params"]["turn"]["status"];
    ensure!(
        status == "completed",
        "Codex turn did not complete ({status})"
    );
    steering.review(&mut output, deadline)
}

fn capture(output: &mut impl Write, message: &Value) -> Result<()> {
    serde_json::to_writer(&mut *output, message)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}

fn drive(
    client: &mut Client,
    steering: &mut Steering<'_>,
    result: &Value,
    output: &mut impl Write,
) -> Result<Value> {
    let config = steering.config;
    let thread = steering.thread;
    let turn = steering.turn;
    ensure!(
        result["turn"]["status"] == "inProgress",
        "invalid Codex turn/start response"
    );
    let mut requests = HashSet::new();
    let mut resolved = HashSet::new();
    let mut started = false;
    let mut next_check = Instant::now();
    loop {
        if Instant::now() >= next_check {
            config.check_attempt()?;
            next_check = Instant::now() + Duration::from_secs(1);
        }
        // Drain cancellations already on the pipe before issuing a response.
        let envelope = if steering.awaiting_answer()
            && let Some(event) = client.poll(false)?
        {
            event
        } else {
            if started {
                steering.poll(client, output)?;
            }
            let Some(event) = client.poll(true)? else {
                continue;
            };
            event
        };
        if envelope.get("method").is_none() {
            steering.response(&envelope, output)?;
            continue;
        }
        let Some(event) = events::project(
            &envelope,
            thread,
            turn,
            !started && config.session_id.is_some(),
        )?
        else {
            continue;
        };
        let method = events::id(&event["method"])?;
        let status = &event["params"]["turn"]["status"];
        match method {
            "thread/settings/updated" => {
                ensure!(
                    event["params"]["threadSettings"]["collaborationMode"]["mode"] == config.mode(),
                    "unexpected Codex collaboration mode"
                );
            }
            "turn/started" => {
                ensure!(!started && status == "inProgress", "invalid Codex start");
                started = true;
            }
            "turn/completed" => {
                ensure!(started, "Codex turn ended before start");
                config.check_attempt()?;
                let terminal = status.as_str().context("missing Codex terminal status")?;
                ensure!(
                    matches!(terminal, "completed" | "failed" | "interrupted"),
                    "invalid Codex terminal status"
                );
                return Ok(event);
            }
            _ => {}
        }
        let item = &event["params"]["item"];
        if item["type"] == "userMessage" {
            if method == "item/completed" {
                steering.echo(&event, output)?;
            }
            continue;
        }
        capture(output, &event)?;
        if method == "item/completed" {
            // Policy validation needs the original typed fields. Projection
            // deliberately drops unknown keys and malformed optional values.
            steering.enqueue(&envelope["params"]["item"])?;
        }
        if method == "serverRequest/resolved" {
            let id = &event["params"]["requestId"];
            ensure!(
                requests.contains(id) && resolved.insert(id.clone()),
                "unknown or repeated Codex resolution"
            );
            steering.resolve(id, output)?;
        }
        if let Some(id) = event.get("id") {
            ensure!(
                requests.len() < 256 && requests.insert(id.clone()),
                "repeated or excessive Codex requests"
            );
            let reply = match method {
                "item/tool/requestUserInput" => {
                    steering.blocking_question(id, &envelope["params"])?;
                    continue;
                }
                "item/fileChange/requestApproval" | "item/commandExecution/requestApproval" => {
                    json!({"decision":"decline"})
                }
                "item/permissions/requestApproval" => json!({"permissions":{},"scope":"turn"}),
                _ => bail!("unsupported Codex server request"),
            };
            config.check_attempt()?;
            client.send(json!({"id":id,"result":reply}))?;
            capture(
                output,
                &json!({"method":"evalMagic/serverReplySent","params":{
                "threadId":thread,"turnId":turn,"requestId":id,"decision":"decline"}}),
            )?;
        }
    }
}

#[cfg(test)]
mod tests;
