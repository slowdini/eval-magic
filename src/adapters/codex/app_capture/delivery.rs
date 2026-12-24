//! Compare the recorded decision, the client's successful steer confirmation,
//! and the user input Codex actually echoed. Only the echo locates the reply.

use super::{Projection, text};
use crate::adapters::codex::questions::Record;
use crate::core::{
    CoverageGapReason::Uncorrelated,
    ObservationActor,
    ObservationKind::{Question, Reply, UserMessage},
    ObservationOutcome,
};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

#[derive(Default)]
pub(super) struct Deliveries {
    pub(super) decisions: Vec<(Record, Option<String>)>,
    echoes: BTreeMap<String, Vec<(u32, String, String)>>,
    confirmations: BTreeSet<String>,
    pub(super) missed: Vec<String>,
    active: Option<(String, i64)>,
}

impl Deliveries {
    // The worker consults one responder at a time. Queued questions do not count.
    pub(super) fn start(&mut self, p: &Value, requests: &BTreeSet<String>) -> Option<()> {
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
        Duration::from_millis(u64::try_from(ended_ms.saturating_sub(started)).unwrap_or(0))
    }

    pub(super) fn decision(
        &mut self,
        p: &Value,
        requests: &BTreeSet<String>,
        round: u32,
    ) -> Result<()> {
        let record: Record = serde_json::from_value(p["record"].clone())?;
        let client = text(&p["clientUserMessageId"]).map(str::to_owned);
        ensure!(
            record.round == round && requests.contains(&record.id),
            "no request for decision"
        );
        ensure!(
            record.reply.is_some() == client.is_some(),
            "inconsistent reply identity"
        );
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

    pub(super) fn confirm(&mut self, p: &Value) -> Option<()> {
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
    pub(super) fn finish_deliveries(&mut self) {
        let deliveries = std::mem::take(&mut self.deliveries);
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
                    let event = self.event(*line, Reply, Some(id));
                    event.text = Some(words.clone());
                    event.interaction_id = Some(record.id.clone());
                    event.outcome = Some(ObservationOutcome::Completed);
                    event.actor = if record.responder.is_some() {
                        ObservationActor::Responder
                    } else {
                        ObservationActor::User
                    };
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

    pub(super) fn validate(self, attempt: &str, round: u32) -> Result<Vec<Record>> {
        ensure!(
            self.extra.capture_identity == Some((attempt.to_owned(), round)),
            "stale Codex transcript"
        );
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
        let deliveries = self.deliveries;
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
        Ok(deliveries
            .decisions
            .into_iter()
            .map(|(record, _)| record)
            .collect())
    }
}
