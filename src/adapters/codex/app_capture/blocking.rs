//! A resolution can also be a cancellation. Only a matching response write
//! followed by resolution and confirmation links a reply to a blocking request.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{Projection, text};
use crate::adapters::codex::questions::{Record, blocking_answers, blocking_questions};
use crate::core::{
    CoverageGapReason::{self, Malformed, Uncorrelated},
    ObservationKind::Reply,
};

#[derive(Default)]
pub(super) struct Blocking {
    groups: BTreeMap<String, Group>,
}

struct Group {
    rpc: Value,
    questions: Vec<String>,
    line: u32,
    state: State,
}

enum State {
    Pending,
    Sent { line: u32, answered: bool },
    Resolved(u32),
    Delivered(u32),
    Declined,
    Invalid,
}

impl Blocking {
    pub(super) fn request(
        &mut self,
        line: u32,
        item: &str,
        rpc: &Value,
        params: &Value,
    ) -> Result<(), CoverageGapReason> {
        if params["isBlocking"] != true {
            return Err(Malformed);
        }
        let (_, questions) = blocking_questions(&params["questions"]).map_err(|_| Malformed)?;
        self.groups.insert(
            item.into(),
            Group {
                rpc: rpc.clone(),
                questions,
                line,
                state: State::Pending,
            },
        );
        Ok(())
    }

    pub(super) fn decision(&self, p: &Value, id: &str) -> anyhow::Result<bool> {
        let Some(group) = self.groups.get(id) else {
            anyhow::ensure!(p.get("requestId").is_none(), "unexpected request ID");
            return Ok(false);
        };
        anyhow::ensure!(
            p["itemId"] == id
                && p["requestId"] == group.rpc
                && p.get("clientUserMessageId").is_none(),
            "wrong blocking decision identity"
        );
        Ok(true)
    }

    pub(super) fn sent(
        &mut self,
        line: u32,
        p: &Value,
        decisions: &[(Record, Option<String>)],
    ) -> Result<(), CoverageGapReason> {
        // A permission denial also has a send receipt, without a question group.
        if p.get("itemId").is_none()
            && p.get("answers").is_none()
            && !self.groups.values().any(|g| g.rpc == p["requestId"])
        {
            return Ok(());
        }
        let id = text(&p["itemId"]).ok_or(Malformed)?;
        let group = self.groups.get_mut(id).ok_or(Uncorrelated)?;
        let (record, _) = decisions
            .iter()
            .find(|(r, _)| r.id == id)
            .ok_or(Uncorrelated)?;
        if p["requestId"] != group.rpc || !matches!(group.state, State::Pending) {
            group.state = State::Invalid;
            return Err(Uncorrelated);
        }
        let answered = if let Some(reply) = &record.reply {
            let answers = blocking_answers(&group.questions, reply).map_err(|_| Malformed)?;
            if p["decision"] != "answer" || p["answers"] != answers {
                return Err(Uncorrelated);
            }
            true
        } else {
            if p["decision"] != "decline" || !p["answers"].as_object().is_some_and(|m| m.is_empty())
            {
                return Err(Uncorrelated);
            }
            false
        };
        group.state = State::Sent { line, answered };
        Ok(())
    }

    pub(super) fn resolve(&mut self, p: &Value) -> Result<(), CoverageGapReason> {
        let rpc = p.get("requestId").ok_or(Malformed)?;
        let Some(group) = self.groups.values_mut().find(|g| g.rpc == *rpc) else {
            // Resolutions of unrelated approval requests have the same shape.
            return Ok(());
        };
        group.state = match group.state {
            State::Sent {
                line,
                answered: true,
            } => State::Resolved(line),
            State::Sent {
                answered: false, ..
            } => State::Declined,
            _ => State::Invalid,
        };
        Ok(())
    }

    pub(super) fn confirm(&mut self, p: &Value) -> Option<()> {
        let group = self.groups.get_mut(text(&p["itemId"])?)?;
        if let State::Resolved(line) = group.state
            && group.rpc == p["requestId"]
            && p.get("clientUserMessageId").is_none()
        {
            group.state = State::Delivered(line);
            return Some(());
        }
        group.state = State::Invalid;
        None
    }

    pub(super) fn finished(&self, id: &str) -> bool {
        self.groups
            .get(id)
            .is_some_and(|g| matches!(g.state, State::Delivered(_) | State::Declined))
    }

    pub(super) fn project(
        &self,
        capture: &mut Projection,
        decisions: &[(Record, Option<String>)],
        missed: &[String],
    ) {
        for (item, group) in &self.groups {
            if !self.finished(item) || missed.contains(item) {
                capture.gap(&[Reply], Uncorrelated, group.line);
            } else if let State::Delivered(line) = group.state
                && let Some((record, _)) = decisions.iter().find(|(record, _)| record.id == *item)
            {
                capture.reply(line, item, record);
            }
        }
    }
}
