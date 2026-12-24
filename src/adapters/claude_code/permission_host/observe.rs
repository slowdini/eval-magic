//! What a task's decision log adds to its run record.
//!
//! The transcript shows that the agent asked or presented something, and an error or a tool result.
//! Only the log says what was decided and who decided it, so the two are joined by call ID: an
//! event of the log takes the position of the transcript line that shows it.

use std::path::Path;

use super::launch::log_path;
use super::log::{Exchange, LoggedDecision, read};
use crate::adapters::PermissionDenial;
use crate::adapters::capture_capabilities::serialized_name;
use crate::adapters::interaction::DecisionReason;
use crate::adapters::observations::{LocatedObservation, ObservationGap, RoundObservations};
use crate::core::{
    CoverageGapReason, ObservationActor, ObservationKind, ObservationOutcome, ObservationScope,
    ObservationTimestamp, PlanSignal,
};
use crate::sandbox::install::iso_millis;

/// The signals the log is the source of.
pub(crate) const LOGGED_KINDS: [ObservationKind; 3] = [
    ObservationKind::Reply,
    ObservationKind::PlanPresented,
    ObservationKind::PlanApproved,
];

/// The decision log of one task, as evidence. `None` when it could not be read back in full.
#[derive(Debug)]
pub(crate) struct InteractionLog(Option<Vec<Exchange>>);

impl InteractionLog {
    pub(crate) fn of_cell(cell: &Path) -> Self {
        Self(read(&log_path(cell)).ok())
    }

    /// Add what the host received and decided in `round` to that round's native observations.
    pub(crate) fn observe(&self, round: u32, native: &mut RoundObservations) {
        let Some(exchanges) = &self.0 else {
            for kind in LOGGED_KINDS {
                native.add_gap(kind, gap(CoverageGapReason::Missing, None));
            }
            return;
        };
        for exchange in exchanges.iter().filter(|exchange| exchange.round == round) {
            observe_exchange(exchange, native);
        }
        native
            .events
            .sort_by_key(|item| (item.event.line, item.event.block));
    }

    /// Whether the policy itself declined this question or plan in `round`. A hook denies a call
    /// before the host hears of it, so such a denial is not in the log. A repeated ID vouches for
    /// neither denial: only one of them can be the policy's, and nothing says which.
    pub(crate) fn turned_down(&self, round: u32, denial: &PermissionDenial) -> bool {
        let Some(id) = &denial.call_id else {
            return false;
        };
        let mut requests = self.0.iter().flatten().filter(|exchange| {
            exchange.round == round && exchange.tool_use_id.as_ref() == Some(id)
        });
        let (Some(exchange), None) = (requests.next(), requests.next()) else {
            return false;
        };
        exchange.tool.as_deref() == Some(denial.tool.as_str())
            && exchange.decision.as_ref().is_some_and(|decision| {
                reviewed(decision.reason) == Some(ObservationOutcome::Rejected)
            })
    }
}

/// Add one question or plan and what became of it.
fn observe_exchange(exchange: &Exchange, native: &mut RoundObservations) {
    use ObservationKind::{PlanApproved, PlanPresented, Question, Reply, ToolCall, ToolResult};

    let decision = exchange.decision.as_ref();
    let outcome = decision.map(|decision| reviewed(decision.reason));
    // Only a question or a plan has its input in the log.
    let (Some(id), Some(_), None | Some(Some(_))) =
        (&exchange.tool_use_id, &exchange.input, outcome)
    else {
        return;
    };
    let is_plan = exchange.plan().is_some();
    let answers: &[ObservationKind] = match outcome.flatten() {
        Some(ObservationOutcome::Approved) => &[PlanApproved],
        Some(_) => &[Reply],
        None if is_plan => &[Reply, PlanApproved],
        None => &[Reply],
    };

    let call = find(native, ToolCall, id).map(|call| at(call, id, exchange.requested_ms));
    if is_plan {
        match &call {
            Some(call) => {
                let mut presented = call.clone();
                presented.event.kind = PlanPresented;
                presented.event.scope = Some(ObservationScope::Plan);
                presented.event.name = Some(serialized_name(PlanSignal::ExitPlanMode));
                native.events.push(presented);
            }
            None => native.add_gap(PlanPresented, gap(CoverageGapReason::Uncorrelated, None)),
        }
    }
    for question in native.events.iter_mut().filter(|item| {
        item.event.kind == Question && item.event.call_id.as_deref() == Some(id.as_str())
    }) {
        question.event.interaction_id = Some(id.clone());
    }

    let answer = decision
        .zip(outcome.flatten())
        .and_then(|(decision, outcome)| {
            // A denial reaches the agent as an error and anything else as a success. Another result
            // means that the agent read something the host did not send.
            let sent = match outcome {
                ObservationOutcome::Rejected => ObservationOutcome::Failed,
                _ => ObservationOutcome::Succeeded,
            };
            let result = find(native, ToolResult, id)
                .filter(|result| call.is_some() && result.event.outcome == Some(sent))?;
            let mut answer = at(result, id, decision.decided_ms);
            answer.event.kind = answers[0];
            answer.event.actor = decided_by(decision);
            answer.event.name = Some(serialized_name(decision.reason));
            answer.event.text = decision.users_words().map(str::to_owned);
            answer.event.outcome = Some(outcome);
            if outcome == ObservationOutcome::Approved {
                answer.event.scope = Some(ObservationScope::Plan);
            }
            Some(answer)
        });
    match answer {
        Some(answer) => native.events.push(answer),
        None => {
            let reason = if decision.is_some() {
                CoverageGapReason::Uncorrelated
            } else {
                CoverageGapReason::Missing
            };
            for &kind in answers {
                native.add_gap(kind, gap(reason, call.as_ref()));
            }
        }
    }
}

/// What a decision said about the question or plan. `None` when the policy never got as far as
/// reviewing the request.
fn reviewed(reason: DecisionReason) -> Option<ObservationOutcome> {
    use DecisionReason::*;
    match reason {
        ScriptedAnswer | ResponderAnswer => Some(ObservationOutcome::Completed),
        PlanApproved => Some(ObservationOutcome::Approved),
        QuestionMismatch
        | NoScriptedAnswer
        | PlanRevisionRequested
        | PlanRefused
        | ReplyLimitReached
        | ResponderCannotAnswer => Some(ObservationOutcome::Rejected),
        UnsupportedTool | DuplicateRequest | MalformedRequest => None,
    }
}

/// The eval's own policy stands for the user.
fn decided_by(decision: &LoggedDecision) -> ObservationActor {
    if decision.responder.is_some() || decision.reason == DecisionReason::ResponderCannotAnswer {
        ObservationActor::Responder
    } else {
        ObservationActor::User
    }
}

/// The one native event of `kind` for call `id`.
fn find<'a>(
    native: &'a RoundObservations,
    kind: ObservationKind,
    id: &str,
) -> Option<&'a LocatedObservation> {
    let mut matches = native
        .events
        .iter()
        .filter(|item| item.event.kind == kind && item.event.call_id.as_deref() == Some(id));
    matches.next().filter(|_| matches.next().is_none())
}

/// A copy of a native event for the log's event at the same place, `ms` being the log's time.
fn at(anchor: &LocatedObservation, id: &str, ms: i64) -> LocatedObservation {
    let mut copy = anchor.clone();
    copy.event.interaction_id = Some(id.to_owned());
    copy.event.timestamp = Some(ObservationTimestamp::String(iso_millis(ms)));
    copy.event.mode = None;
    copy.event.outcome = None;
    copy
}

/// A gap from `call` on, or for the whole round when the call is unknown.
fn gap(reason: CoverageGapReason, call: Option<&LocatedObservation>) -> ObservationGap {
    ObservationGap {
        reason,
        line: call.and_then(|call| call.event.line),
        block: call.and_then(|call| call.event.block),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::{Value, json};
    use tempfile::TempDir;

    use ObservationKind::{PlanApproved, PlanPresented, Question, Reply};

    use super::*;
    use crate::adapters::adapter_for;
    use crate::adapters::observations::read_positioned_jsonl;
    use crate::core::Harness;

    /// A question or plan the agent sent, and the start of its result if it got one.
    fn call(id: &str, tool: &str, result: Option<bool>) -> Vec<Value> {
        let input = match tool {
            "AskUserQuestion" => json!({"questions": [{"question": "Which?"}]}),
            _ => json!({"plan": "1. Write it."}),
        };
        let mut lines = vec![json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": id, "name": tool, "input": input}]}})];
        lines.extend(result.map(|is_error| {
            json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "content": "", "is_error": is_error}]}})
        }));
        lines
    }

    fn request(id: &str, tool: &str) -> Value {
        json!({"event": "request", "timestamp": "2026-12-23T10:00:00.000Z", "round": 1,
            "tool_use_id": id, "tool": tool, "input_keys": [], "input": {"plan": "1. Write it."}})
    }

    fn decision(id: &str, behavior: &str, reason: &str, more: Value) -> Value {
        let mut decision = json!({"event": "decision", "timestamp": "2026-12-23T10:00:02.500Z",
            "round": 1, "tool_use_id": id, "behavior": behavior, "reason": reason});
        decision
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        decision
    }

    fn write_lines(path: &Path, lines: &[Value]) {
        let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    /// Round 1 of a transcript, read natively and joined with a log.
    fn observed(transcript: &[Value], log: Option<&[Value]>) -> RoundObservations {
        let cell = TempDir::new().unwrap();
        let events = cell.path().join("claude-events.jsonl");
        write_lines(&events, transcript);
        if let Some(log) = log {
            write_lines(&cell.path().join("interaction/decisions.jsonl"), log);
        }
        let mut native = adapter_for(Harness::resolve("claude-code").unwrap())
            .read_observations(&read_positioned_jsonl(&events), 1);
        InteractionLog::of_cell(cell.path()).observe(1, &mut native);
        native
    }

    fn events(native: &RoundObservations, kind: ObservationKind) -> Vec<Value> {
        native
            .events
            .iter()
            .filter(|item| item.event.kind == kind)
            .map(|item| serde_json::to_value(&item.event).unwrap())
            .collect()
    }

    fn gaps(native: &RoundObservations) -> Vec<(ObservationKind, Option<u32>)> {
        LOGGED_KINDS
            .into_iter()
            .filter_map(|kind| Some((kind, native.gaps.get(&kind)?.line)))
            .collect()
    }

    #[test]
    fn a_reply_is_linked_to_its_question_and_says_who_gave_it() {
        let note = json!({"message": "Hello.", "responder": {"capture": "turn-1-request-1"}});
        let native = observed(
            &call("q1", "AskUserQuestion", Some(false)),
            Some(&[
                request("q1", "AskUserQuestion"),
                decision("q1", "allow", "responder_answer", note),
            ]),
        );

        assert_eq!(events(&native, Question)[0]["interaction_id"], "q1");
        assert_eq!(
            events(&native, Reply),
            [
                json!({"round": 1, "source": "transcript", "order": "known", "kind": "reply",
                "actor": "responder", "line": 2, "block": 0, "call_id": "q1",
                "interaction_id": "q1", "timestamp": "2026-12-23T10:00:02.500Z",
                "name": "responder_answer", "text": "Hello.", "outcome": "completed"})
            ]
        );
        assert_eq!(gaps(&native), []);
    }

    #[test]
    fn a_plan_is_presented_when_it_reached_the_user_and_approved_when_they_said_so() {
        let native = observed(
            &call("p1", "ExitPlanMode", Some(false)),
            Some(&[
                request("p1", "ExitPlanMode"),
                decision("p1", "allow", "plan_approved", json!({})),
            ]),
        );

        assert_eq!(
            events(&native, PlanPresented),
            [json!({"round": 1, "source": "transcript", "order": "known",
                "kind": "plan_presented", "actor": "agent", "line": 1, "block": 0,
                "call_id": "p1", "interaction_id": "p1", "scope": "plan",
                "timestamp": "2026-12-23T10:00:00.000Z", "name": "exit_plan_mode"})]
        );
        assert_eq!(
            events(&native, PlanApproved),
            [json!({"round": 1, "source": "transcript", "order": "known",
                "kind": "plan_approved", "actor": "user", "line": 2, "block": 0,
                "call_id": "p1", "interaction_id": "p1", "scope": "plan",
                "timestamp": "2026-12-23T10:00:02.500Z", "name": "plan_approved",
                "outcome": "approved"})]
        );
        assert_eq!(events(&native, Reply), [json!(null); 0]);
    }

    /// The host's own wording is not something the user said.
    #[test]
    fn a_declined_request_is_a_rejection_without_the_hosts_words() {
        for (tool, reason) in [
            ("AskUserQuestion", "question_mismatch"),
            ("AskUserQuestion", "no_scripted_answer"),
            ("AskUserQuestion", "responder_cannot_answer"),
            ("ExitPlanMode", "plan_refused"),
            ("ExitPlanMode", "reply_limit_reached"),
        ] {
            let declined = decision(
                "c1",
                "deny",
                reason,
                json!({"message": "The user declined."}),
            );
            let native = observed(
                &call("c1", tool, Some(true)),
                Some(&[request("c1", tool), declined]),
            );
            let replies = events(&native, Reply);
            assert_eq!(replies.len(), 1, "{reason}");
            assert_eq!(replies[0]["outcome"], "rejected", "{reason}");
            assert_eq!(replies[0]["name"], reason);
            assert_eq!(replies[0]["text"], Value::Null, "{reason}");
            assert_eq!(events(&native, PlanApproved).len(), 0);
        }
    }

    /// A hook can deny the call before the host hears of it, and the host denies tools that ask
    /// the user nothing. Neither is a reply.
    #[test]
    fn a_call_the_policy_did_not_review_adds_nothing() {
        let mut transcript = call("p1", "ExitPlanMode", Some(true));
        transcript.extend(call("q1", "AskUserQuestion", Some(true)));
        transcript.extend(call("w1", "Write", Some(true)));
        let mut write = request("w1", "Write");
        write.as_object_mut().unwrap().remove("input");
        let native = observed(
            &transcript,
            Some(&[
                write,
                decision(
                    "w1",
                    "deny",
                    "unsupported_tool",
                    json!({"message": "Denied."}),
                ),
            ]),
        );

        for kind in LOGGED_KINDS {
            assert_eq!(events(&native, kind).len(), 0, "{kind:?}");
        }
        assert_eq!(events(&native, Question)[0]["interaction_id"], Value::Null);
        assert_eq!(gaps(&native), []);
    }

    /// The round ended while the plan was under review.
    #[test]
    fn a_request_without_a_decision_leaves_the_reply_open() {
        let native = observed(
            &call("p1", "ExitPlanMode", None),
            Some(&[request("p1", "ExitPlanMode")]),
        );

        assert_eq!(events(&native, PlanPresented).len(), 1);
        assert_eq!(events(&native, PlanApproved).len(), 0);
        assert_eq!(gaps(&native), [(Reply, Some(1)), (PlanApproved, Some(1))]);
    }

    /// The host decided, but the agent read an error instead.
    #[test]
    fn a_decision_that_did_not_reach_the_agent_is_a_gap() {
        for result in [Some(true), None] {
            let native = observed(
                &call("p1", "ExitPlanMode", result),
                Some(&[
                    request("p1", "ExitPlanMode"),
                    decision("p1", "allow", "plan_approved", json!({})),
                ]),
            );
            assert_eq!(events(&native, PlanApproved).len(), 0, "{result:?}");
            assert_eq!(gaps(&native), [(PlanApproved, Some(1))], "{result:?}");
        }
    }

    #[test]
    fn an_exchange_the_transcript_does_not_show_is_an_unplaced_gap() {
        let native = observed(
            &call("q1", "AskUserQuestion", Some(false)),
            Some(&[
                request("p9", "ExitPlanMode"),
                decision("p9", "allow", "plan_approved", json!({})),
            ]),
        );
        assert_eq!(gaps(&native), [(PlanPresented, None), (PlanApproved, None)]);
    }

    #[test]
    fn a_log_that_cannot_be_read_vouches_for_nothing() {
        let asked = call("q1", "AskUserQuestion", Some(false));
        let everything = LOGGED_KINDS.map(|kind| (kind, None));
        assert_eq!(gaps(&observed(&asked, None)), everything);
        assert_eq!(gaps(&observed(&asked, Some(&[json!({})]))), everything);
    }

    /// Two denials with one ID cannot be told apart, and the host's denial of a repeated request is
    /// not the policy's.
    #[test]
    fn a_denial_is_the_policys_only_if_its_id_was_requested_once() {
        let refused = [
            request("p1", "ExitPlanMode"),
            decision("p1", "deny", "plan_refused", json!({"message": "No."})),
        ];
        let repeated = [
            request("p1", "ExitPlanMode"),
            decision("p1", "deny", "duplicate_request", json!({"message": "No."})),
        ];
        let denial = PermissionDenial {
            tool: "ExitPlanMode".into(),
            call_id: Some("p1".into()),
            reason: None,
            input_keys: vec!["plan".into()],
            command: None,
        };
        let turned_down = |log: &[Value]| {
            let cell = TempDir::new().unwrap();
            write_lines(&cell.path().join("interaction/decisions.jsonl"), log);
            InteractionLog::of_cell(cell.path()).turned_down(1, &denial)
        };

        assert!(turned_down(&refused));
        assert!(!turned_down(&[refused, repeated].concat()));
    }

    #[test]
    fn another_rounds_exchanges_are_left_out() {
        let mut later = [
            request("q1", "AskUserQuestion"),
            decision("q1", "allow", "scripted_answer", json!({"message": "Hi."})),
        ];
        for line in &mut later {
            line["round"] = json!(2);
        }
        let native = observed(&call("q1", "AskUserQuestion", Some(false)), Some(&later));
        assert_eq!(events(&native, Reply).len(), 0);
        assert_eq!(gaps(&native), []);
    }
}
