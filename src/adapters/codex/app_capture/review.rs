//! A review belongs to one completed Plan turn. The runner's next instruction
//! to implement the proposal is separate from the policy decision.

use super::{PositionedRecord, Projection, text};
use crate::adapters::{codex::questions::Record, interaction::DecisionReason};
use crate::core::{
    CoverageGapReason::{self, Malformed, Uncorrelated},
    ObservationActor,
    ObservationKind::{ModeChange, PlanApproved, PlanPresented, Reply},
    ObservationOutcome,
};

#[derive(Debug)]
pub(crate) struct Review {
    pub proposal: String,
    pub record: Record,
}

impl Projection {
    pub(super) fn review_plan(
        &mut self,
        review: Option<&PositionedRecord>,
    ) -> Result<(), CoverageGapReason> {
        let mut plans = self
            .extra
            .events
            .iter()
            .map(|e| &e.event)
            .filter(|e| e.kind == PlanPresented);
        let candidate = plans.next().filter(|_| {
            self.planning
                && plans.next().is_none()
                && !self.extra.gaps.contains_key(&PlanPresented)
                && self
                    .actions
                    .records
                    .last()
                    .is_some_and(|r| r.object["type"] == "turn.completed")
        });
        // The client emits no review when there is no unique native proposal.
        // Once there is one, a missing review would silently lose a policy decision.
        let (plan, row) = match (candidate, review) {
            (None, None) => return Ok(()),
            (Some(plan), Some(row)) => (plan, row),
            _ => return Err(Uncorrelated),
        };
        self.validate_deliveries(plan.round)
            .map_err(|_| Uncorrelated)?;
        let line = row.line;
        let p = row.object.get("params").ok_or(Malformed)?;
        if self.thread.as_deref() != text(&p["threadId"])
            || self.turn.as_deref() != text(&p["turnId"])
            || self.extra.gaps.contains_key(&ModeChange)
            || self
                .extra
                .events
                .iter()
                .any(|e| e.event.kind == ModeChange && e.event.mode.as_deref() != Some("plan"))
        {
            return Err(Uncorrelated);
        }
        let record: Record = serde_json::from_value(p["record"].clone()).map_err(|_| Malformed)?;
        if plan.plan_id.as_ref() != Some(&record.id)
            || plan.round != record.round
            || self.requests.contains(&record.id)
        {
            return Err(Uncorrelated);
        }
        let proposal = plan.text.clone().ok_or(Malformed)?;
        let (kind, outcome) = match (record.reason, record.reply.as_deref()) {
            (DecisionReason::PlanApproved, None) => (PlanApproved, ObservationOutcome::Approved),
            (DecisionReason::PlanRevisionRequested, Some(s)) if !s.trim().is_empty() => {
                (Reply, ObservationOutcome::Rejected)
            }
            (
                DecisionReason::PlanRefused
                | DecisionReason::ReplyLimitReached
                | DecisionReason::ResponderCannotAnswer,
                None,
            ) => (Reply, ObservationOutcome::Rejected),
            _ => return Err(Malformed),
        };
        let event = self.event(line, kind, Some(&record.id));
        event.actor = if record.responder.is_some() {
            ObservationActor::Responder
        } else {
            ObservationActor::User
        };
        event.plan_id = Some(record.id.clone());
        event.outcome = Some(outcome);
        event.text.clone_from(&record.reply);
        event.name = Some(crate::adapters::capture_capabilities::serialized_name(
            record.reason,
        ));
        self.review = Some(Review { proposal, record });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::codex::app_capture::{audit, read, summary};
    use crate::adapters::observations::read_positioned_jsonl;
    use serde_json::{Value, json};
    use std::io::Write;

    fn reviewed() -> Vec<Value> {
        vec![
            json!({"method":"thread/started","params":{"attemptId":"attempt","round":1,"thread":{"id":"t"},"mode":"plan"}}),
            json!({"method":"turn/started","params":{"threadId":"t","turn":{"id":"v"}}}),
            json!({"method":"item/completed","params":{"threadId":"t","turnId":"v","item":{"type":"plan","id":"p","text":"Test first"}}}),
            json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":"v","status":"completed"}}}),
            json!({"method":"evalMagic/planReview","params":{"threadId":"t","turnId":"v",
                "record":{"id":"p","reason":"plan_approved","round":1,"responder_ms":0}}}),
        ]
    }

    fn capture(rows: &[Value]) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        for row in rows {
            writeln!(file, "{row}").unwrap();
        }
        file
    }

    fn check(rows: &[Value], approved: bool) {
        let file = capture(rows);
        let projected = read(&read_positioned_jsonl(file.path()), 1);
        let event = projected
            .events
            .iter()
            .find(|entry| entry.event.kind == PlanApproved);
        assert_eq!(event.is_some(), approved, "{rows:?}");
        assert_eq!(
            audit(file.path(), "attempt", 1).is_ok(),
            approved,
            "{rows:?}"
        );
        let final_text = summary(file.path()).unwrap().final_text;
        if let Some(entry) = event {
            assert_eq!(final_text.as_deref(), Some("Test first"));
            assert_eq!(entry.event.line, Some(rows.len() as u32));
            assert_eq!(entry.event.plan_id.as_deref(), Some("p"));
            assert_eq!(entry.event.actor, ObservationActor::User);
        } else {
            assert_ne!(final_text.as_deref(), Some("Test first"));
            assert!(projected.gaps.contains_key(&PlanApproved), "{rows:?}");
        }
    }

    #[test]
    fn approvals_bind_to_the_reviewed_native_item_after_a_normal_end() {
        check(&reviewed(), true);
        for (index, field, value) in [
            (0, "/params/mode", json!("default")),
            (3, "/params/turn/status", json!("interrupted")),
            (4, "/params/record/id", json!("old")),
            (4, "/params/record/round", json!(2)),
            (4, "/params/threadId", json!("another")),
            (4, "/params/turnId", json!("another")),
            (2, "/params/item/text", json!(" ")),
        ] {
            let mut rows = reviewed();
            *rows[index].pointer_mut(field).unwrap() = value;
            check(&rows, false);
        }
    }

    #[test]
    fn duplicate_or_incomplete_reviews_cannot_authorize_implementation() {
        let mut rows = reviewed();
        rows.push(rows[4].clone());
        check(&rows, false);
        let mut rows = reviewed();
        rows.insert(2, rows[2].clone());
        check(&rows, false);
        let mut rows = reviewed();
        rows.remove(2);
        check(&rows, false);
        let mut rows = reviewed();
        rows.swap(3, 4);
        check(&rows, false);
        let mut rows = reviewed();
        rows.pop();
        check(&rows, false);
    }

    #[test]
    fn no_review_is_expected_without_a_unique_completed_proposal() {
        for count in [0, 2] {
            let mut rows = reviewed();
            rows.pop();
            let proposal = rows.remove(2);
            for _ in 0..count {
                rows.insert(2, proposal.clone());
            }
            let file = capture(&rows);
            let projected = read(&read_positioned_jsonl(file.path()), 1);
            assert!(projected.gaps.is_empty(), "{projected:?}");
            assert!(audit(file.path(), "attempt", 1).unwrap().review.is_none());
        }
    }

    #[test]
    fn reviews_require_consistent_mode_and_no_pending_async_answers() {
        for extra in [
            json!({"method":"thread/settings/updated","params":{"threadId":"t","threadSettings":{"collaborationMode":{"mode":"default"}}}}),
            json!({"method":"item/completed","params":{"threadId":"t","turnId":"v","item":{"id":"q","type":"agentMessage","delivery":"async","text":"Need scope","questions":[{"title":"Which scope?"}]}}}),
        ] {
            let mut rows = reviewed();
            rows.insert(2, extra);
            check(&rows, false);
        }
        let mut rows = reviewed();
        rows.insert(2, json!({"method":"item/completed","params":{"threadId":"t","turnId":"v","item":{"id":"q","type":"agentMessage","delivery":"async","text":"Need scope","questions":[{"title":"Which scope?"}]}}}));
        rows.insert(3, json!({"method":"evalMagic/decision","params":{"threadId":"t","turnId":"v","clientUserMessageId":"c","record":{"id":"q","round":1,"reason":"scripted_answer","reply":"Small","responder_ms":0}}}));
        check(&rows, false);
    }

    #[test]
    fn a_review_cannot_override_a_cancelled_or_unconfirmed_question() {
        let mut rows = reviewed();
        rows.splice(2..2, [
            json!({"method":"item/tool/requestUserInput","id":0,
                "params":{"threadId":"t","turnId":"v","itemId":"group","isBlocking":true,
                "questions":[{"id":"scope","question":"Which scope?","header":"Scope"}]}}),
            json!({"method":"evalMagic/decision","params":{"threadId":"t","turnId":"v","itemId":"group","requestId":0,
                "record":{"id":"group","round":1,"reason":"scripted_answer","reply":"Small","responder_ms":0}}}),
            json!({"method":"evalMagic/serverReplySent","params":{"threadId":"t","turnId":"v","itemId":"group","requestId":0,
                "decision":"answer","answers":{"scope":{"answers":["Small"]}}}}),
            json!({"method":"serverRequest/resolved","params":{"threadId":"t","requestId":0}}),
            json!({"method":"evalMagic/delivered","params":{"threadId":"t","turnId":"v","itemId":"group","requestId":0}}),
        ]);
        check(&rows, true);
        for index in 3..=6 {
            let mut incomplete = rows.clone();
            incomplete.remove(index);
            check(&incomplete, false);
        }
        let mut missed = rows.clone();
        missed.insert(7, json!({"method":"evalMagic/missed","params":{"threadId":"t","turnId":"v","itemId":"group","requestId":0}}));
        check(&missed, false);
        rows.remove(6);
        rows.drain(3..=4);
        check(&rows, false);
    }
}
