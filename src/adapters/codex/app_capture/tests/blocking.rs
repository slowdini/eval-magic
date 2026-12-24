use super::super::{audit, partial_responder_time};
use super::*;

fn blocking_group() -> Vec<Value> {
    vec![
        json!({"method":"item/tool/requestUserInput","id":0,
               "params":{"threadId":"t","turnId":"v","itemId":"group","isBlocking":true,
               "questions":[{"id":"scope","question":"Which scope?","header":"Scope"},
                            {"id":"tone","question":"Which tone?","header":"Tone"}]}}),
        json!({"method":"evalMagic/decision",
               "params":{"threadId":"t","turnId":"v","itemId":"group","requestId":0,
               "record":{"id":"group","round":2,"reason":"scripted_answer",
                         "reply":r#"["Small","Simple"]"#,"responder":null,"responder_ms":0}}}),
        json!({"method":"evalMagic/serverReplySent",
               "params":{"threadId":"t","turnId":"v","itemId":"group","requestId":0,"decision":"answer",
               "answers":{"scope":{"answers":["Small"]},"tone":{"answers":["Simple"]}}}}),
        json!({"method":"serverRequest/resolved","params":{"threadId":"t","requestId":0}}),
        json!({"method":"evalMagic/delivered","params":{"threadId":"t","turnId":"v","itemId":"group","requestId":0}}),
        end("completed"),
    ]
}

#[test]
fn blocking_reply_is_linked_once_at_the_response_write() {
    for rpc in [json!(0), json!("0")] {
        let mut rows = blocking_group();
        rows[0]["id"] = rpc.clone();
        for row in &mut rows[1..5] {
            row["params"]["requestId"] = rpc.clone();
        }
        let file = capture(&rows);
        let records = audit(file.path(), "a", 2).unwrap().records;
        assert_eq!(records.len(), 1);
        let observed = read(file.path());
        assert!(observed.gaps.is_empty(), "{observed:?}");
        let events: Vec<_> = observed.events.iter().map(|e| &e.event).collect();
        assert_eq!(
            events.iter().map(|e| e.kind).collect::<Vec<_>>(),
            [Question, Question, Reply, TurnEnd]
        );
        assert_eq!(events[0].source_id.as_deref(), Some("scope"));
        assert_eq!(events[1].source_id.as_deref(), Some("tone"));
        assert!(
            events[..3]
                .iter()
                .all(|e| e.interaction_id.as_deref() == Some("group"))
        );
        assert_eq!(events[2].line, Some(5));
        assert_eq!(events[2].text, records[0].reply);
        assert_eq!(events[2].actor, crate::core::ObservationActor::User);
        assert_eq!(events[2].outcome, Some(Completed));
    }
}

#[test]
fn blocking_delivery_rejects_missing_evidence_reordering_and_cancellation() {
    let reject = |rows: &[Value]| {
        let file = capture(rows);
        assert!(audit(file.path(), "a", 2).is_err(), "{rows:?}");
        let observations = read(file.path());
        assert!(
            !observations.events.iter().any(|e| e.event.kind == Reply),
            "{rows:?}"
        );
        assert!(observations.gaps.contains_key(&Reply), "{rows:?}");
    };
    for earlier in [
        question("group"),
        json!({"method":"item/commandExecution/requestApproval","id":0,
               "params":{"threadId":"t","turnId":"v","itemId":"other"}}),
    ] {
        let mut rows = blocking_group();
        rows.insert(0, earlier);
        reject(&rows);
    }
    let mut duplicate = blocking_group();
    duplicate.insert(1, question("group"));
    reject(&duplicate);
    let mut secret = blocking_group();
    secret[0]["params"]["questions"][0]["isSecret"] = true.into();
    reject(&secret);
    for index in 0..5 {
        let mut rows = blocking_group();
        rows.remove(index);
        reject(&rows);
    }
    for index in 1..4 {
        let mut rows = blocking_group();
        rows.swap(index, index + 1);
        reject(&rows);
    }
    let mut rows = blocking_group();
    rows.insert(2,json!({"method":"evalMagic/missed","params":{"threadId":"t","turnId":"v","itemId":"group","requestId":0}}));
    reject(&rows);
    for (index, field, value) in [
        (0, "/params/isBlocking", json!(false)),
        (0, "/params/questions/1/id", json!("scope")),
        (0, "/params/questions/0/id", Value::Null),
        (1, "/params/itemId", json!("another")),
        (1, "/params/requestId", json!("0")),
        (1, "/params/record/reply", json!("Single value")),
        (1, "/params/record/reason", json!("question_mismatch")),
        (1, "/params/record/reason", json!("responder_answer")),
        (2, "/params/requestId", json!(1)),
        (2, "/params/answers/tone/answers/0", json!("Small")),
        (2, "/params/answers", json!({"scope":{"answers":["Small"]}})),
        (2, "/params/decision", json!("decline")),
        (3, "/params/requestId", json!("0")),
        (4, "/params/itemId", json!("other")),
        (4, "/params/requestId", Value::Null),
    ] {
        let mut rows = blocking_group();
        *rows[index].pointer_mut(field).unwrap() = value;
        reject(&rows);
    }
}

#[test]
fn a_blocking_decline_needs_resolution_and_never_counts_as_a_reply() {
    let mut rows = blocking_group();
    rows[1]["params"]["record"]["reply"] = Value::Null;
    rows[1]["params"]["record"]["reason"] = json!("question_mismatch");
    rows[2]["params"]["decision"] = json!("decline");
    rows[2]["params"]["answers"] = json!({});
    rows.remove(4);
    let file = capture(&rows);
    let records = audit(file.path(), "a", 2).unwrap().records;
    assert_eq!(records.len(), 1);
    assert!(records[0].reply.is_none());
    assert!(
        !read(file.path())
            .events
            .iter()
            .any(|e| e.event.kind == Reply)
    );
    let mut reviewed = rows.clone();
    reviewed[1]["params"]["record"]["reason"] = "plan_approved".into();
    assert!(audit(capture(&reviewed).path(), "a", 2).is_err());
    rows.remove(3);
    assert!(audit(capture(&rows).path(), "a", 2).is_err());
}

#[test]
fn only_completed_blocking_consultations_subtract_time_from_the_agent() {
    use std::time::Duration;
    let mut rows = blocking_group();
    let decision = &mut rows[1]["params"]["record"];
    decision["reason"] = "responder_answer".into();
    decision["responder"] = json!({"capture":"turn-2-request-1"});
    decision["responder_ms"] = json!(19);
    let unconfirmed = capture(&rows[..3]);
    assert_eq!(
        partial_responder_time(unconfirmed.path(), "a", 2, 100),
        (Duration::ZERO, Duration::from_millis(19))
    );
    rows.pop();
    rows.push(question("q"));
    rows.push(
        json!({"method":"evalMagic/decision","params":{"threadId":"t","turnId":"v",
        "record":{"id":"q","round":2,"reason":"responder_cannot_answer","reply":null,
                  "responder":{"capture":"turn-2-request-2"},"responder_ms":11}}}),
    );
    rows.push(end("completed"));
    let file = capture(&rows);
    let audit = audit(file.path(), "a", 2).unwrap();
    let observed = read(file.path());
    let reply = observed
        .events
        .iter()
        .find(|e| e.event.kind == Reply)
        .unwrap();
    assert_eq!(reply.event.actor, crate::core::ObservationActor::Responder);
    assert_eq!(audit.waited, Duration::from_millis(19));
    assert_eq!(audit.overlap, Duration::from_millis(11));
    assert_eq!(
        partial_responder_time(file.path(), "a", 2, 100),
        (audit.waited, audit.overlap)
    );
    assert_eq!(
        partial_responder_time(file.path(), "wrong", 2, 100),
        (Duration::ZERO, Duration::ZERO)
    );
}

#[test]
fn a_permission_resolution_cannot_confirm_an_unrelated_blocking_question() {
    let mut rows = blocking_group();
    rows[0]["params"]["questions"].as_array_mut().unwrap().pop();
    rows[1]["params"]["record"]["reply"] = "Small".into();
    rows[2]["params"]["answers"]
        .as_object_mut()
        .unwrap()
        .remove("tone");
    rows.splice(3..3, [
        json!({"method":"item/commandExecution/requestApproval","id":"0","params":{"threadId":"t","turnId":"v","itemId":"other"}}),
        json!({"method":"evalMagic/serverReplySent","params":{"threadId":"t","turnId":"v","requestId":"0","decision":"decline"}}),
        json!({"method":"serverRequest/resolved","params":{"threadId":"t","requestId":"0"}}),
    ]);
    let file = capture(&rows);
    let accepted = audit(file.path(), "a", 2).unwrap();
    assert_eq!(accepted.records[0].reply.as_deref(), Some("Small"));
    rows.remove(6);
    let incomplete = capture(&rows);
    assert!(audit(incomplete.path(), "a", 2).is_err());
    assert!(
        !read(incomplete.path())
            .events
            .iter()
            .any(|e| e.event.kind == Reply)
    );
}
