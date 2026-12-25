//! Blocking questions use server-owned RPC IDs. A resolution can mean
//! cancellation, so it only confirms an answer after a successful write.

use std::io::Write;

use anyhow::Result;
use serde_json::{Value, json};

use super::{Client, RoundConfig, capture};
use crate::adapters::codex::questions::{Record, blocking_answers};

pub(super) struct Blocking {
    pub request_id: Value,
    pub item: String,
    pub questions: Vec<String>,
    pub state: State,
}

#[derive(PartialEq)]
pub(super) enum State {
    Waiting,
    Answered,
    Declined,
}

impl Blocking {
    pub(super) fn params(&self, mut scope: Value) -> Value {
        scope["itemId"] = json!(self.item);
        scope["requestId"] = self.request_id.clone();
        scope
    }

    pub(super) fn respond(
        &mut self,
        scope: Value,
        config: &RoundConfig,
        record: Record,
        client: &mut Client,
        output: &mut impl Write,
    ) -> Result<()> {
        let mut params = self.params(scope);
        let mut decision = params.clone();
        decision["record"] = json!(record);
        capture(
            output,
            &json!({"method":"evalMagic/decision","params":decision}),
        )?;

        // Validate the entire group before emitting a single RPC response.
        let (answers, status, state) = if let Some(reply) = record.reply {
            (
                blocking_answers(&self.questions, &reply)?,
                "answer",
                State::Answered,
            )
        } else {
            (json!({}), "decline", State::Declined)
        };
        config.check_attempt()?;
        client.send(json!({"id":self.request_id,"result":{"answers":answers}}))?;
        params["decision"] = json!(status);
        params["answers"] = answers;
        capture(
            output,
            &json!({"method":"evalMagic/serverReplySent","params":params}),
        )?;
        self.state = state;
        Ok(())
    }
}
