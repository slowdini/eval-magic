//! Confirm each reply against its original request. Async replies are located
//! at Codex's user echo, blocking replies at the successful RPC response write.

use super::{Audit, PositionedRecord, Projection, blocking::Blocking, text};
use crate::adapters::{codex::questions::Record, interaction::DecisionReason};
use crate::core::{
    CoverageGapReason::{self, Malformed, Uncorrelated},
    ObservationActor,
    ObservationKind::{Question, Reply, UserMessage},
    ObservationOutcome,
};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::Duration;

#[derive(Default)]
pub(super) struct Deliveries {
    decisions: Vec<(Record, Option<String>)>,
    request_ids: HashSet<Value>,
    echoes: BTreeMap<String, Vec<(u32, String, String)>>,
    confirmations: BTreeSet<String>,
    missed: Vec<String>,
    blocking: Blocking,
    active: Option<(String, i64)>,
}

impl Deliveries {
    pub(super) fn timing(&self) -> (Duration, Duration) {
        let (mut waited, mut overlap) = (Duration::ZERO, Duration::ZERO);
        for (record, _) in &self.decisions {
            let elapsed = Duration::from_millis(record.responder_ms);
            if self.blocking.finished(&record.id) && !self.missed.contains(&record.id) {
                waited = waited.saturating_add(elapsed);
            } else {
                overlap = overlap.saturating_add(elapsed);
            }
        }
        (waited, overlap)
    }

    // The worker consults one responder at a time. Queued questions do not count.
    fn start(&mut self, p: &Value, requests: &BTreeSet<String>) -> Option<()> {
        let id = text(&p["itemId"])?;
        let started = p["startedAtMs"].as_i64().filter(|&ms| ms >= 0)?;
        if self.active.is_some()
            || !requests.contains(id)
            || self.decisions.iter().any(|(r, _)| r.id == id)
        {
            return None;
        }
        self.active = Some((id.into(), started));
        Some(())
    }

    /// Only a cutoff needs a wall-clock estimate. A settled decision already
    /// carries the worker's monotonic measurement, even if steering failed.
    pub(super) fn open_time(&self, ended_ms: i64) -> Duration {
        let Some((_, started)) = self.active else {
            return Duration::ZERO;
        };
        super::elapsed(started, ended_ms)
    }

    fn decision(&mut self, p: &Value, requests: &BTreeSet<String>, round: u32) -> Result<()> {
        let record: Record = serde_json::from_value(p["record"].clone())?;
        let client = text(&p["clientUserMessageId"]).map(str::to_owned);
        ensure!(
            record.round == round && requests.contains(&record.id),
            "no request for decision"
        );
        let consistent = match record.reason {
            DecisionReason::ScriptedAnswer => record.reply.is_some() && record.responder.is_none(),
            DecisionReason::ResponderAnswer => record.reply.is_some() && record.responder.is_some(),
            DecisionReason::NoScriptedAnswer
            | DecisionReason::QuestionMismatch
            | DecisionReason::ReplyLimitReached
            | DecisionReason::ResponderCannotAnswer => record.reply.is_none(),
            _ => false,
        };
        ensure!(consistent, "contradictory Codex question decision");
        if !self.blocking.decision(p, &record.id)? {
            ensure!(
                record.reply.is_some() == client.is_some(),
                "inconsistent reply identity"
            );
        }
        ensure!(
            !self
                .decisions
                .iter()
                .any(|(r, id)| record.id == r.id || (client.is_some() && *id == client)),
            "duplicate decision"
        );
        ensure!(
            !client
                .as_ref()
                .is_some_and(|id| self.echoes.contains_key(id)),
            "echo before decision"
        );
        if let Some((id, _)) = &self.active {
            ensure!(
                record.id == *id && record.responder.is_some(),
                "wrong responder decision"
            );
            self.active = None;
        }
        self.decisions.push((record, client));
        Ok(())
    }

    pub(super) fn echo(&mut self, line: u32, item: &Value) -> Option<()> {
        let id = text(&item["clientId"])?;
        let [content] = item["content"].as_array()?.as_slice() else {
            return None;
        };
        if content["type"] != "text" {
            return None;
        }
        self.echoes.entry(id.to_owned()).or_default().push((
            line,
            text(&item["id"])?.into(),
            content["text"].as_str()?.into(),
        ));
        Some(())
    }

    fn confirm(&mut self, p: &Value) -> Option<()> {
        if p.get("requestId").is_some() {
            return self.blocking.confirm(p);
        }
        let client = text(&p["clientUserMessageId"])?;
        let question = text(&p["itemId"])?;
        let (_, _, words) = self.echoes.get(client)?.first()?;
        let found = self.decisions.iter().any(|(r, c)| {
            r.id == question && c.as_deref() == Some(client) && r.reply.as_ref() == Some(words)
        });
        (found && self.confirmations.insert(client.into())).then_some(())
    }
}

impl Projection {
    pub(super) fn delivery(
        &mut self,
        row: &PositionedRecord,
        method: &str,
        p: &Value,
    ) -> Result<(), CoverageGapReason> {
        let line = row.line;
        match method {
            "item/tool/requestUserInput"
            | "item/commandExecution/requestApproval"
            | "item/fileChange/requestApproval"
            | "item/permissions/requestApproval" => {
                let rpc = row
                    .object
                    .get("id")
                    .filter(|id| id.is_i64() || text(id).is_some_and(|s| s.len() <= 256))
                    .ok_or(Malformed)?;
                // Approval and question resolutions share a typed request ID namespace.
                if !self.deliveries.request_ids.insert(rpc.clone()) {
                    return Err(Uncorrelated);
                }
                if method == "item/tool/requestUserInput" {
                    let item = text(&p["itemId"]).ok_or(Malformed)?;
                    if self.requests.contains(item) {
                        return Err(Uncorrelated);
                    }
                    self.deliveries.blocking.request(line, item, rpc, p)?;
                    self.questions(line, item, &p["questions"], Some(rpc), None)?;
                }
            }
            "evalMagic/responderStarted" => self
                .deliveries
                .start(p, &self.requests)
                .ok_or(Uncorrelated)?,
            "evalMagic/decision" => self
                .deliveries
                .decision(
                    p,
                    &self.requests,
                    self.extra.capture_identity.as_ref().ok_or(Uncorrelated)?.1,
                )
                .map_err(|_| Uncorrelated)?,
            "evalMagic/serverReplySent" => {
                self.deliveries
                    .blocking
                    .sent(line, p, &self.deliveries.decisions)?
            }
            "serverRequest/resolved" => self.deliveries.blocking.resolve(p)?,
            "evalMagic/delivered" => self.deliveries.confirm(p).ok_or(Uncorrelated)?,
            "evalMagic/missed" => {
                self.deliveries
                    .missed
                    .push(text(&p["itemId"]).ok_or(Malformed)?.into());
                self.gap(&[Reply], Uncorrelated, line);
            }
            _ => return Err(Malformed),
        }
        Ok(())
    }

    pub(super) fn reply(&mut self, line: u32, id: &str, record: &Record) {
        let event = self.event(line, Reply, Some(id));
        event.text = record.reply.clone();
        event.interaction_id = Some(record.id.clone());
        event.outcome = Some(ObservationOutcome::Completed);
        event.actor = if record.responder.is_some() {
            ObservationActor::Responder
        } else {
            ObservationActor::User
        };
    }

    pub(super) fn finish_deliveries(&mut self) {
        let deliveries = std::mem::take(&mut self.deliveries);
        deliveries
            .blocking
            .project(self, &deliveries.decisions, &deliveries.missed);
        for (client, echoes) in &deliveries.echoes {
            let linked = deliveries
                .decisions
                .iter()
                .find(|(_, id)| id.as_ref() == Some(client));
            for (line, id, words) in echoes {
                if let Some((record, _)) = linked
                    && echoes.len() == 1
                    && deliveries.confirmations.contains(client)
                {
                    self.reply(*line, id, record);
                } else {
                    let event = self.event(*line, UserMessage, Some(id));
                    event.text = Some(words.clone());
                    event.actor = ObservationActor::Unknown;
                    self.gap(&[Reply], Uncorrelated, *line);
                }
            }
        }
        self.deliveries = deliveries;
    }

    pub(super) fn validate_deliveries(&self, round: u32) -> Result<()> {
        ensure!(
            self.deliveries.missed.is_empty(),
            "Codex round {round} missed delivery for {}",
            self.deliveries.missed.join(", ")
        );
        ensure!(
            self.ended
                && self
                    .actions
                    .records
                    .last()
                    .is_some_and(|r| r.object["type"] == "turn.completed"),
            "Codex turn did not complete"
        );
        ensure!(
            self.actions.gap.is_none()
                && !self.extra.gaps.contains_key(&Question)
                && !self.extra.gaps.contains_key(&Reply),
            "incomplete Codex interaction evidence"
        );
        let deliveries = &self.deliveries;
        ensure!(
            self.requests.len() == deliveries.decisions.len(),
            "missing Codex decision or missed delivery"
        );
        for (record, client) in &deliveries.decisions {
            if let Some(client) = client {
                ensure!(
                    deliveries.confirmations.contains(client),
                    "Codex reply for {} was not confirmed",
                    record.id
                );
            }
        }
        Ok(())
    }

    pub(super) fn validate(self, attempt: &str, round: u32) -> Result<Audit> {
        ensure!(
            self.extra.capture_identity == Some((attempt.to_owned(), round)),
            "stale Codex transcript"
        );
        self.validate_deliveries(round)?;
        let deliveries = self.deliveries;
        let (waited, overlap) = deliveries.timing();
        Ok(Audit {
            review: self.review,
            records: deliveries
                .decisions
                .into_iter()
                .map(|(record, _)| record)
                .collect(),
            waited,
            overlap,
        })
    }
}
