//! Wire-level cases for async delivery and responder consultations.

use crate::adapters::codex::questions::Session;
use crate::core::{InteractionAnswer, InteractionPolicy};

use super::*;

fn question(id: &str) -> Value {
    event(
        "item/completed",
        json!({"type":"agentMessage","id":id,
        "phase":"final_answer","text":"Switch to Plan?","delivery":"async",
        "questions":[{"title":"Switch to Plan?","options":["Yes","No"]}]}),
    )
}

fn accepted(id: u64) -> Value {
    json!({"id":id,"result":{"turnId":"turn"}})
}

fn echo(index: u64) -> Value {
    event(
        "item/completed",
        json!({"id":format!("echo{index}"),"type":"userMessage",
        "clientId":format!("attempt-1-{index}"),
        "content":[{"type":"text","text":"No","text_elements":[],"metadata":"private"}]}),
    )
}

fn scripted(count: usize) -> Server {
    let mut server = Server::new(1);
    server.config.interaction = Some(Session {
        policy: InteractionPolicy {
            answers: vec![
                InteractionAnswer {
                    reply: "No".into(),
                    question_matches: None
                };
                count
            ],
            ..Default::default()
        },
        responder: None,
        prior: Vec::new(),
    });
    server.script[3].pop();
    server.script[3].push(question("q"));
    server
}

fn methods(capture: &[Value]) -> Vec<&str> {
    capture
        .iter()
        .map(|msg| msg["method"].as_str().unwrap())
        .collect()
}

#[test]
fn scripted_steer_stays_in_the_current_turn_and_records_both_confirmations() {
    for echo_first in [false, true] {
        let mut server = scripted(1);
        let mut response = vec![accepted(4), echo(1)];
        if echo_first {
            response.reverse();
        }
        response.push(turn("turn/completed", "completed"));
        server.script.push(response);
        server.replay().unwrap();
        let requests = server.requests();
        assert_eq!(requests.len(), 5);
        assert_eq!(
            requests[4],
            json!({"id":4,"method":"turn/steer","params":{
            "threadId":"thread","expectedTurnId":"turn","clientUserMessageId":"attempt-1-1",
            "input":[{"type":"text","text":"No"}]}})
        );
        let events = lines(&server.output);
        assert_eq!(
            &methods(&events)[4..],
            [
                "evalMagic/decision",
                "item/completed",
                "evalMagic/delivered",
                "turn/completed"
            ]
        );
        let decision = &events[4]["params"];
        assert_eq!(decision["record"]["id"], "q");
        assert_eq!(decision["record"]["reply"], "No");
        assert_eq!(decision["record"]["reason"], "scripted_answer");
        assert_eq!(decision["clientUserMessageId"], "attempt-1-1");
        assert_eq!(
            events[5]["params"]["item"],
            json!({"id":"echo1","type":"userMessage",
            "clientId":"attempt-1-1","content":[{"type":"text","text":"No"}]})
        );
        assert_eq!(
            events[6]["params"],
            json!({"threadId":"thread","turnId":"turn",
            "itemId":"q","clientUserMessageId":"attempt-1-1"})
        );
    }
}

#[test]
fn repeated_text_has_distinct_links_even_when_echoes_arrive_in_reverse() {
    let mut server = scripted(2);
    server.script.push(vec![question("q2")]);
    server.script.push(vec![
        accepted(4),
        echo(2),
        accepted(5),
        echo(1),
        turn("turn/completed", "completed"),
    ]);
    server.replay().unwrap();
    let events = lines(&server.output);
    let delivered: Vec<_> = events
        .iter()
        .filter(|e| e["method"] == "evalMagic/delivered")
        .map(|e| (&e["params"]["itemId"], &e["params"]["clientUserMessageId"]))
        .collect();
    assert_eq!(
        delivered,
        vec![
            (&json!("q2"), &json!("attempt-1-2")),
            (&json!("q"), &json!("attempt-1-1"))
        ]
    );
}

#[test]
fn incomplete_or_wrong_confirmation_fails_without_a_followup() {
    let mut bad_echo = echo(1);
    bad_echo["params"]["item"]["content"][0]["text"] = json!("tampered");
    for mut response in [
        vec![json!({"id":4,"error":{"code":-32600,"message":"turn ended"}})],
        vec![accepted(4)],
        vec![echo(1)],
        vec![json!({"id":4,"result":{"turnId":"different"}}), echo(1)],
        vec![accepted(4), bad_echo],
        vec![accepted(4), echo(2)],
        vec![],
    ] {
        let mut server = scripted(1);
        response.push(turn("turn/completed", "completed"));
        server.script.push(response);
        assert!(server.replay().is_err());
        let events = lines(&server.output);
        let order = methods(&events);
        assert!(order.contains(&"evalMagic/missed"), "{order:?}");
        assert!(!order.contains(&"evalMagic/delivered"));
        assert!(!events.iter().any(|e| e.to_string().contains("tampered")));
        let sent = server.requests();
        assert_eq!(sent.len(), 5);
        assert_eq!(sent[4]["method"], "turn/steer");
    }
}

#[test]
fn policy_declines_do_not_send_or_count_as_misses() {
    let mut server = scripted(0);
    let mut plain = question("plain");
    plain["params"]["item"]["delivery"] = Value::Null;
    let mut started = question("q");
    started["method"] = json!("item/started");
    server.script[3].insert(4, started);
    server.script[3].insert(4, plain);
    server.script[3].push(turn("turn/completed", "completed"));
    server.replay().unwrap();
    assert_eq!(server.requests().len(), 4);
    let events = lines(&server.output);
    assert_eq!(
        &methods(&events)[6..],
        ["evalMagic/decision", "turn/completed"]
    );
    assert!(events[6]["params"]["record"]["reply"].is_null());
    assert!(events[6]["params"].get("clientUserMessageId").is_none());
}

fn consulting(delay_ms: u64) -> Server {
    use crate::adapters::cli_command::shell_quote_arg;
    use crate::adapters::interaction::ResponderConfig;
    let mut server = scripted(0);
    let session = server.config.interaction.as_mut().unwrap();
    session.responder = Some(ResponderConfig {
        command: format!(
            "{} __fixture --sleep-ms {delay_ms} --write verdict.json --text '{}'",
            shell_quote_arg(&test_binary_path().to_string_lossy()),
            json!({"verdict":"answer","reply":"No"})
        ),
        iteration_dir: server.dir.path().join("eval/iteration-1"),
        capture_dir: server.dir.path().join("captures"),
        task_prompt: "Check the setup".into(),
        prior_replies: vec![],
        deadline_ms: None,
    });
    server
}

#[test]
fn review_consultation_starts_after_the_terminal_and_settles_once() {
    use crate::adapters::codex::app_capture;
    let mut server = consulting(10);
    server.config.plan = true;
    server.config.interaction.as_mut().unwrap().policy.plan =
        crate::core::PlanPolicy::AskResponder {};
    server.script[3].pop();
    server.script[3].extend([
        event(
            "item/completed",
            json!({"type":"plan","id":"proposal","text":"Test first"}),
        ),
        turn("turn/completed", "completed"),
    ]);
    server.replay().unwrap();
    let events = lines(&server.output);
    assert_eq!(
        &methods(&events)[4..],
        [
            "turn/completed",
            "evalMagic/responderStarted",
            "evalMagic/planReview"
        ]
    );
    let start = &events[5]["params"];
    assert_eq!(start["itemId"], "proposal");
    let end = start["startedAtMs"].as_i64().unwrap() + 9999;
    let path = server.dir.path().join("events.jsonl");
    fs::write(&path, &server.output).unwrap();
    let audit = app_capture::audit(&path, "attempt", 1).unwrap();
    let review = audit.review.unwrap().record;
    assert_eq!(review.reply.as_deref(), Some("No"));
    assert!(review.responder_ms >= 10);
    assert_eq!(
        app_capture::partial_responder_time(&path, "attempt", 1, end),
        (Duration::from_millis(review.responder_ms), Duration::ZERO)
    );
}

#[test]
fn consultation_does_not_block_interleaved_items_or_need_another_frame_to_wake() {
    let mut server = consulting(50);
    server.script[3].push(event(
        "item/started",
        json!({"type":"sleep","durationMs":10,"id":"sleep"}),
    ));
    server.script.push(vec![
        accepted(4),
        echo(1),
        turn("turn/completed", "completed"),
    ]);
    server.replay().unwrap();
    let events = lines(&server.output);
    assert_eq!(events[4]["method"], "evalMagic/responderStarted");
    assert_eq!(events[5]["params"]["item"]["type"], "sleep");
    assert_eq!(events[6]["params"]["record"]["reason"], "responder_answer");
    assert_eq!(events[8]["method"], "evalMagic/delivered");
    let path = server.dir.path().join("events.jsonl");
    fs::write(&path, &server.output).unwrap();
    let audit = crate::adapters::codex::app_capture::audit(&path, "attempt", 1).unwrap();
    assert!(audit.records[0].responder_ms >= 50);
}

#[test]
fn turn_ending_with_a_running_and_queued_responder_records_both_misses() {
    let mut server = consulting(30000);
    server.script[3].extend([question("another"), turn("turn/completed", "completed")]);
    let now = Instant::now();
    assert!(
        server
            .replay()
            .unwrap_err()
            .to_string()
            .contains("without delivering")
    );
    assert!(now.elapsed() < Duration::from_secs(5));
    let events = lines(&server.output);
    assert_eq!(
        &methods(&events)[4..],
        [
            "evalMagic/responderStarted",
            "item/completed",
            "evalMagic/missed",
            "evalMagic/missed",
            "turn/completed"
        ]
    );
    let start = &events[4]["params"];
    assert_eq!(start["itemId"], "q");
    assert_eq!(start["threadId"], "thread");
    assert_eq!(start["turnId"], "turn");
    let started_ms = start["startedAtMs"].as_i64().unwrap();
    assert!(started_ms > 0);
    let path = server.dir.path().join("events.jsonl");
    fs::write(&path, &server.output).unwrap();
    let elapsed = crate::adapters::codex::app_capture::partial_responder_time(
        &path,
        "attempt",
        1,
        started_ms + 25,
    );
    assert_eq!(elapsed, (Duration::ZERO, Duration::from_millis(25)));
    assert_eq!(events[6]["params"]["itemId"], "q");
    assert_eq!(events[7]["params"]["itemId"], "another");
    assert_eq!(server.requests().len(), 4);
}

#[test]
fn projecting_a_malformed_question_does_not_make_it_eligible_for_a_reply() {
    let mut server = scripted(1);
    server.script[3][4]["params"]["item"]["questions"][0]["options"] = json!("invalid");
    server.script.push(vec![
        accepted(4),
        echo(1),
        turn("turn/completed", "completed"),
    ]);
    assert!(server.replay().is_err());
    assert!(
        !server
            .requests()
            .iter()
            .any(|r| r["method"] == "turn/steer")
    );
}
