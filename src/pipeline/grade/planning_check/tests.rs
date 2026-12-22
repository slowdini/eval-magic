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
