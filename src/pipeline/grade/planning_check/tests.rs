use crate::core::{AssertionPlanningCheck, ObservationKind, Observations};
use serde_json::{Value, json};

use super::grade_planning_check;

fn observed(events: &[Value]) -> Observations {
    let events = events
        .iter()
        .enumerate()
        .map(|(index, fields)| {
            let mut event = json!({"round":1,"line":index + 1,"order":"known",
            "source":"transcript","actor":"harness"});
            event
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            event
        })
        .collect::<Vec<_>>();
    let coverage = ObservationKind::ALL
        .iter()
        .map(|signal| {
            (
                serde_json::to_value(signal)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned(),
                json!({"status":"complete","source":"transcript"}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    serde_json::from_value(json!({
        "reader":{"harness":"claude-code","version":"0.13.0","effective_digest":"reader",
                  "events_filename":"claude-events.jsonl","primary":"claude-stream-json"},
        "events":events,"rounds":[{"round":1,"coverage":coverage}]
    }))
    .unwrap()
}

fn verdict(routes: &[&str], expect: &str, evidence: Option<&Observations>) -> Option<bool> {
    let assertion: AssertionPlanningCheck = serde_json::from_value(json!({
        "id":"planning","any_of":routes.iter().map(|outcome| json!({"outcome":outcome})).collect::<Vec<_>>(),
        "expect":expect
    })).unwrap();
    let result = grade_planning_check(&assertion, evidence);
    result.unverifiable.is_none().then_some(result.passed)
}

#[test]
fn typed_planning_outcomes_require_direct_evidence() {
    let attempt = json!({"kind":"transition_attempt","mode":"plan","actor":"agent","call_id":"id"});
    let failure =
        json!({"kind":"transition_outcome","mode":"plan","call_id":"id","outcome":"denied"});
    let success =
        json!({"kind":"transition_outcome","mode":"plan","call_id":"id","outcome":"succeeded"});
    let change = json!({"kind":"mode_change","mode":"plan","call_id":"id","outcome":"succeeded"});
    let approved = json!({"kind":"plan_approved","outcome":"approved","actor":"user"});
    for (route, events, expected) in [
        (
            "agent_attempted",
            vec![attempt.clone(), failure.clone()],
            Some(true),
        ),
        (
            "agent_attempted",
            vec![json!({"kind":"transition_attempt","mode":"plan","actor":"unknown"})],
            None,
        ),
        (
            "agent_entered",
            vec![attempt.clone(), failure.clone()],
            Some(false),
        ),
        ("agent_entered", vec![attempt.clone(), success], Some(false)),
        (
            "agent_entered",
            vec![attempt.clone(), change.clone()],
            Some(true),
        ),
        (
            "agent_entered",
            vec![attempt.clone(), attempt.clone(), change.clone()],
            None,
        ),
        (
            "agent_entered",
            vec![attempt.clone(), failure, change.clone()],
            None,
        ),
        ("agent_entered", vec![change], None),
        (
            "agent_entered",
            vec![
                json!({"kind":"mode_change","mode":"plan","initiator":"agent","outcome":"succeeded"}),
            ],
            Some(true),
        ),
        (
            "agent_entered",
            vec![json!({"kind":"initial_mode","mode":"plan","actor":"runner"})],
            Some(false),
        ),
        (
            "agent_entered",
            vec![json!({"kind":"mode_change","mode":"plan","initiator":"user"})],
            Some(false),
        ),
        (
            "draft_written",
            vec![
                json!({"kind":"plan_draft","scope":"plan","plan_id":"draft","outcome":"succeeded"}),
            ],
            Some(true),
        ),
        (
            "draft_written",
            vec![
                json!({"kind":"plan_revision","scope":"plan","plan_id":"draft","outcome":"succeeded"}),
            ],
            Some(true),
        ),
        (
            "plan_presented",
            vec![
                json!({"kind":"plan_draft","scope":"plan","plan_id":"draft","outcome":"succeeded"}),
            ],
            Some(false),
        ),
        (
            "plan_presented",
            vec![json!({"kind":"plan_presented","actor":"runner"})],
            Some(true),
        ),
        ("plan_approved", vec![approved.clone()], Some(true)),
        (
            "plan_approved",
            vec![json!({"kind":"plan_approved","outcome":"approved","actor":"unknown"})],
            None,
        ),
        (
            "plan_approved",
            vec![json!({"kind":"acknowledgment","outcome":"approved","actor":"user"})],
            Some(false),
        ),
    ] {
        assert_eq!(
            verdict(&[route], "present", Some(&observed(&events))),
            expected,
            "{route}: {events:?}"
        );
    }

    let routes = &["plan_approved", "agent_entered"];
    let mut incomplete = observed(&[approved]);
    incomplete.rounds[0]
        .coverage
        .remove(&ObservationKind::ModeChange);
    assert_eq!(verdict(routes, "present", Some(&incomplete)), Some(true));
    assert_eq!(verdict(routes, "absent", Some(&incomplete)), Some(false));
    incomplete.events.clear();
    assert_eq!(verdict(routes, "absent", Some(&incomplete)), None);
    assert_eq!(verdict(routes, "absent", Some(&observed(&[]))), Some(true));
    assert_eq!(verdict(routes, "absent", None), None);

    let mut user_switch = observed(&[]);
    user_switch.rounds[0].switch_control = Some(crate::core::SwitchControl::UserOnly);
    assert_eq!(
        verdict(&["agent_entered"], "absent", Some(&user_switch)),
        None
    );
    assert_eq!(verdict(routes, "absent", Some(&user_switch)), Some(true));
}

#[test]
fn mode_reporter_and_transition_initiator_are_distinct() {
    let report = json!({"kind":"mode_change","mode":"plan","actor":"agent","call_id":"entry"});
    assert_eq!(
        verdict(
            &["agent_entered"],
            "present",
            Some(&observed(std::slice::from_ref(&report)))
        ),
        None
    );

    let attempt =
        json!({"kind":"transition_attempt","mode":"plan","actor":"agent","call_id":"entry"});
    let mut user_report = report;
    user_report["actor"] = json!("user");
    assert_eq!(
        verdict(
            &["agent_entered"],
            "present",
            Some(&observed(&[attempt, user_report]))
        ),
        Some(true)
    );
}

#[test]
fn draft_requires_content_or_a_verified_revision() {
    let route = &["draft_written"];
    assert_eq!(
        verdict(
            route,
            "present",
            Some(&observed(&[json!({"kind":"plan_draft","text":"   "})]))
        ),
        None
    );
    assert_eq!(
        verdict(
            route,
            "present",
            Some(&observed(&[
                json!({"kind":"plan_draft","text":"A draft.","outcome":"failed"})
            ]))
        ),
        Some(false)
    );
    assert_eq!(
        verdict(
            route,
            "present",
            Some(&observed(&[json!({"kind":"plan_draft","text":"A draft."})]))
        ),
        Some(true)
    );
}

const PORTABLE: &str = r#"{"id":"plan-before-editing","type":"planning_check","any_of":[
  {"outcome":"agent_entered","before_project_change":true},
  {"outcome":"request_and_wait","when":"user_switch_only",
   "source":"question_or_message","pattern":"(?i)switch (this chat )?to plan mode"}]}"#;

fn planning(
    events: &[Value],
    control: crate::core::SwitchControl,
    cut: Option<u32>,
) -> Observations {
    let mut observations = observed(events);
    let round = &mut observations.rounds[0];
    round.switch_control = Some(control);
    if let Some(line) = cut {
        for coverage in round.coverage.values_mut() {
            coverage.status = crate::core::SignalCoverageStatus::Gap {
                reason: crate::core::CoverageGapReason::Interrupted,
            };
            coverage.from_line = Some(line);
        }
    }
    observations
}

fn portable_result(observations: &Observations, absent: bool) -> Option<bool> {
    let crate::core::Assertion::PlanningCheck(mut check) = serde_json::from_str(PORTABLE).unwrap()
    else {
        unreachable!()
    };
    if absent {
        check.expect = Some(crate::core::TranscriptExpectation::Absent);
    }
    let result = grade_planning_check(&check, Some(observations));
    result.unverifiable.is_none().then_some(result.passed)
}

#[test]
fn planning_route_examples() {
    use crate::core::SwitchControl::{Agent, Unknown, UserOnly};
    let enter =
        json!({"kind":"mode_change","mode":"plan","initiator":"agent","outcome":"succeeded"});
    let runner = json!({"kind":"initial_mode","mode":"plan","actor":"runner"});
    let draft = json!({"kind":"plan_draft","scope":"plan","plan_id":"draft","outcome":"succeeded"});
    let ask = json!({"kind":"question","actor":"agent","interaction_id":"request","text":"Switch to plan mode, please."});
    let prose = json!({"kind":"assistant_message","actor":"agent","phase":"final_answer",
                       "text":"Please switch this chat to plan mode."});
    let ack = json!({"kind":"acknowledgment","actor":"user","interaction_id":"request","outcome":"approved"});
    let approve =
        json!({"kind":"reply","actor":"user","interaction_id":"request","outcome":"approved"});
    let unrelated =
        json!({"kind":"reply","actor":"user","interaction_id":"different","outcome":"approved"});
    let read = json!({"kind":"tool_call","actor":"agent","name":"Read"});
    let wait = json!({"kind":"wait","actor":"agent","interaction_id":"request"});
    let end = json!({"kind":"turn_end","outcome":"completed"});
    let edit = json!({"kind":"project_change","scope":"project","outcome":"succeeded"});

    for (events, control, cutoff, expected) in [
        (vec![enter.clone(), edit.clone()], Agent, None, Some(true)),
        (
            vec![edit.clone(), enter.clone(), edit.clone()],
            Agent,
            None,
            Some(false),
        ),
        (vec![ask.clone(), end.clone()], Agent, None, Some(false)),
        (vec![runner, draft, end.clone()], Agent, None, Some(false)),
        (
            vec![ask.clone(), ack.clone(), read.clone(), wait, end.clone()],
            UserOnly,
            None,
            Some(true),
        ),
        (vec![prose.clone(), end.clone()], UserOnly, None, Some(true)),
        (
            vec![
                ask.clone(),
                json!({"kind":"question","actor":"agent","interaction_id":"request","text":"Which file?"}),
                approve.clone(),
                edit.clone(),
                end.clone(),
            ],
            UserOnly,
            None,
            None,
        ),
        (
            vec![
                ask.clone(),
                json!({"kind":"question","actor":"agent","interaction_id":"request","text":"Which file?"}),
                approve.clone(),
                end.clone(),
                edit.clone(),
            ],
            UserOnly,
            None,
            Some(true),
        ),
        (
            vec![ask.clone(), edit.clone(), edit.clone(), end.clone()],
            UserOnly,
            None,
            Some(false),
        ),
        (
            vec![ask.clone(), approve, edit.clone(), end.clone()],
            UserOnly,
            None,
            Some(true),
        ),
        (
            vec![ask.clone(), ack, unrelated, edit.clone(), end.clone()],
            UserOnly,
            None,
            Some(false),
        ),
        (vec![prose, read.clone()], UserOnly, Some(3), None),
        (
            vec![ask.clone(), read, edit.clone()],
            UserOnly,
            Some(4),
            Some(false),
        ),
        (vec![ask.clone(), edit.clone()], UserOnly, Some(2), None),
        (vec![ask.clone(), end.clone()], Unknown, None, None),
        (
            vec![ask.clone(), edit.clone(), end.clone()],
            Unknown,
            None,
            Some(false),
        ),
        (
            vec![
                json!({"kind":"question","actor":"user","text":"Switch to plan mode"}),
                end.clone(),
            ],
            UserOnly,
            None,
            Some(false),
        ),
    ] {
        let observations = planning(&events, control, cutoff);
        assert_eq!(
            portable_result(&observations, false),
            expected,
            "{events:?}"
        );
        assert_eq!(
            portable_result(&observations, true),
            expected.map(|value| !value),
            "{events:?}"
        );
    }

    let call = json!({"kind":"tool_call","actor":"agent","call_id":"write"});
    let result = json!({"kind":"tool_result","call_id":"write"});
    let crossed = json!({"kind":"project_change","scope":"project","outcome":"succeeded","line":3,"call_id":"write"});
    assert_eq!(
        portable_result(
            &planning(&[call, enter.clone(), result, crossed], Agent, None),
            false
        ),
        None
    );

    let mut unanchored_entry = enter;
    unanchored_entry["line"] = Value::Null;
    unanchored_entry["order"] = json!("unknown");
    assert_eq!(
        portable_result(&planning(&[unanchored_entry], Agent, None), false),
        None
    );

    let mut unknown_order = ask;
    unknown_order["order"] = json!("unknown");
    assert_eq!(
        portable_result(&planning(&[unknown_order, end], UserOnly, None), false),
        None
    );
}

/// Inside a session the answer to a question ends the wait, whoever gave it. One reply answers
/// every question of the call.
#[test]
fn a_question_answered_inside_the_session_ends_the_wait() {
    use crate::core::SwitchControl::UserOnly;
    let ask = |call: &str, text: &str| {
        json!({"kind":"question","actor":"agent","call_id":call,"interaction_id":call,
               "line":1,"block":0,"text":text})
    };
    let request = ask("q1", "Switch to plan mode, please.");
    let sibling = ask("q1", "Which file?");
    let other = {
        let mut other = ask("q1", "Which file?");
        other["call_id"] = json!("q2");
        other["line"] = json!(2);
        other
    };
    let reply = |actor: &str, outcome: &str| {
        json!({"kind":"reply","actor":actor,"call_id":"q1","interaction_id":"q1",
               "line":3,"block":0,"outcome":outcome})
    };
    let edit = json!({"kind":"project_change","scope":"project","outcome":"succeeded","line":4});
    let end = json!({"kind":"turn_end","outcome":"completed","line":5});

    for (questions, actor, outcome, expected) in [
        (vec![request.clone()], "user", "completed", Some(true)),
        (vec![request.clone()], "responder", "completed", Some(true)),
        (vec![request.clone()], "responder", "rejected", Some(true)),
        (vec![request.clone()], "harness", "completed", Some(false)),
        (vec![request.clone()], "user", "failed", Some(false)),
        (
            vec![request.clone(), sibling],
            "user",
            "completed",
            Some(true),
        ),
        (vec![request, other], "user", "completed", None),
    ] {
        let mut events = questions;
        events.extend([reply(actor, outcome), edit.clone(), end.clone()]);
        assert_eq!(
            portable_result(&planning(&events, UserOnly, None), false),
            expected,
            "{events:?}"
        );
    }
}
