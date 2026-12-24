//! Couple a shared policy decision to a single live Codex turn. The RPC
//! result and the echoed input are separate confirmations, in either order.

use std::io::Write;
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::{Client, RoundConfig, capture, transport::RPC_TIMEOUT};
use crate::adapters::codex::questions::Worker;

const MAX_PENDING: usize = 64;

struct Pending {
    item: String,
    client_id: String,
    reply: String,
    rpc: u64,
    deadline: Instant,
    accepted: bool,
    echoed: bool,
}

pub(super) struct Steering<'a> {
    pub config: &'a RoundConfig,
    pub thread: &'a str,
    pub turn: &'a str,
    worker: Option<Worker>,
    pending: Vec<Pending>,
    sequence: u64,
}

impl<'a> Steering<'a> {
    pub(super) fn new(config: &'a RoundConfig, thread: &'a str, turn: &'a str) -> Self {
        Self {
            config,
            thread,
            turn,
            worker: config
                .interaction
                .clone()
                .map(|s| Worker::new(s, config.round)),
            pending: Vec::new(),
            sequence: 0,
        }
    }

    fn scope(&self) -> Value {
        json!({"threadId":self.thread,"turnId":self.turn})
    }

    pub(super) fn enqueue(&mut self, item: &Value) -> Result<()> {
        if let Some(worker) = &mut self.worker
            && item["type"] == "agentMessage"
            && item["delivery"] == "async"
            && item["questions"].as_array().is_some_and(|q| !q.is_empty())
        {
            ensure!(
                worker.pending().len() + self.pending.len() < MAX_PENDING,
                "too many pending Codex questions"
            );
            worker.enqueue(item)?;
        }
        Ok(())
    }

    /// Never wait here for either a responder or an acknowledgement. A
    /// terminal notification can arrive while any of them are outstanding.
    pub(super) fn poll(&mut self, client: &mut Client, output: &mut impl Write) -> Result<()> {
        let Some(worker) = &mut self.worker else {
            return Ok(());
        };
        ensure!(
            self.pending
                .iter()
                .all(|s| s.accepted || Instant::now() < s.deadline),
            "Codex steering acknowledgement timed out"
        );
        let Some(record) = worker.poll(|id| {
            capture(
                output,
                &json!({"method":"evalMagic/responderStarted","params":{
                "threadId":self.thread,"turnId":self.turn,"itemId":id,
                "startedAtMs":crate::sandbox::now_ms()}}),
            )
        })?
        else {
            return Ok(());
        };
        self.config.check_attempt()?;
        let mut decision = self.scope();
        decision["record"] = json!(record);
        if let Some(reply) = record.reply {
            self.sequence += 1;
            let client_id = format!(
                "{}-{}-{}",
                self.config.attempt_id, self.config.round, self.sequence
            );
            decision["clientUserMessageId"] = json!(client_id);
            capture(
                output,
                &json!({"method":"evalMagic/decision","params":decision}),
            )?;

            // Track before handing any bytes to the server. An uncertain send
            // must become a miss, never a retry or a new user turn.
            let rpc = client.reserve_id();
            let params = json!({"threadId":self.thread,"expectedTurnId":self.turn,
                "clientUserMessageId":client_id,"input":[{"type":"text","text":reply}]});
            self.pending.push(Pending {
                item: record.id,
                client_id,
                reply,
                rpc,
                deadline: Instant::now() + RPC_TIMEOUT,
                accepted: false,
                echoed: false,
            });
            self.config.check_attempt()?;
            client.send(json!({"id":rpc,"method":"turn/steer","params":params}))?;
        } else {
            capture(
                output,
                &json!({"method":"evalMagic/decision","params":decision}),
            )?;
        }
        Ok(())
    }

    pub(super) fn response(&mut self, message: &Value, output: &mut impl Write) -> Result<()> {
        let index = self
            .pending
            .iter()
            .position(|s| message["id"] == s.rpc)
            .context("unrecognized Codex response ID")?;
        let sent = &mut self.pending[index];
        ensure!(
            !sent.accepted
                && message.get("error").is_none()
                && message["result"]["turnId"] == self.turn,
            "Codex did not accept steer for this turn"
        );
        sent.accepted = true;
        self.confirm(index, output)
    }

    pub(super) fn echo(&mut self, event: &Value, output: &mut impl Write) -> Result<()> {
        let item = &event["params"]["item"];
        let index = self
            .pending
            .iter()
            .position(|s| item["clientId"] == s.client_id)
            .context("unrecognized Codex user message ID")?;
        let sent = &mut self.pending[index];
        ensure!(
            !sent.echoed && item["content"] == json!([{"type":"text","text":sent.reply}]),
            "unexpected Codex reply echo"
        );
        capture(output, event)?;
        sent.echoed = true;
        self.confirm(index, output)
    }

    fn confirm(&mut self, index: usize, output: &mut impl Write) -> Result<()> {
        let sent = &self.pending[index];
        if sent.accepted && sent.echoed {
            let mut params = self.scope();
            params["itemId"] = json!(sent.item);
            params["clientUserMessageId"] = json!(sent.client_id);
            capture(
                output,
                &json!({"method":"evalMagic/delivered","params":params}),
            )?;
            self.pending.remove(index);
        }
        Ok(())
    }

    pub(super) fn record_misses(&self, output: &mut impl Write) -> Result<bool> {
        let waiting = self
            .worker
            .as_ref()
            .map(Worker::pending)
            .unwrap_or_default();
        for item in self.pending.iter().map(|s| &s.item).chain(waiting.iter()) {
            let mut params = self.scope();
            params["itemId"] = json!(item);
            capture(
                output,
                &json!({"method":"evalMagic/missed","params":params}),
            )?;
        }
        Ok(!self.pending.is_empty() || !waiting.is_empty())
    }
}
