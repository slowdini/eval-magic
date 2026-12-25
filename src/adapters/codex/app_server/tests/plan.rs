//! Suite-selected collaboration modes and blocking questions.

use super::*;
use crate::adapters::codex::questions::Session;
use crate::core::{InteractionAnswer, InteractionPolicy};

fn plan(answer: Option<&str>) -> Server {
    let mut server = Server::new(1);
    server.config.plan = true;
    server.config.interaction = Some(Session {
        policy: InteractionPolicy {
            answers: answer
                .into_iter()
                .map(|s| InteractionAnswer {
                    reply: s.into(),
                    question_matches: None,
                })
                .collect(),
            ..Default::default()
        },
        prior: vec![],
        responder: None,
    });
    server
}

fn question(id: &str) -> Value {
    json!({"id":id,"header":"Scope","question":"Which scope?","isOther":true,"isSecret":false,
        "options":[{"label":"Narrow","description":"One."},{"label":"Wide","description":"Two."}]})
}

fn blocking() -> Value {
    json!({"id":0,"method":"item/tool/requestUserInput","params":{"threadId":"thread","turnId":"turn",
        "itemId":"q","isBlocking":true,"autoResolutionMs":null,"questions":[question("scope")]}})
}

fn resolved(id: Value) -> Value {
    json!({"method":"serverRequest/resolved","params":{"threadId":"thread","requestId":id}})
}

fn settings(mode: &str) -> Value {
    json!({"method":"thread/settings/updated","params":{"threadId":"thread","threadSettings":{
        "collaborationMode":{"mode":mode,"settings":{"developer_instructions":"omitted"}}}}})
}

#[test]
fn only_explicit_mode_requests_change_collaboration_without_changing_permissions() {
    for (round, plan, reset, mode) in [
        (1, false, false, "default"),
        (1, true, false, "plan"),
        (2, true, false, "plan"),
        (2, false, true, "default"),
    ] {
        let mut server = Server::new(round);
        server.config.plan = plan;
        server.config.reset_to_default = reset;
        server.script[2][0]["result"]["reasoningEffort"] = json!("high");
        if plan || reset {
            server.script[3].insert(0, settings(mode));
        }
        server.replay().unwrap();
        let requests = server.requests();
        assert_eq!(requests[2]["params"]["sandbox"], "workspace-write");
        assert_eq!(requests[2]["params"]["approvalPolicy"], "never");
        let params = &requests[3]["params"];
        assert_eq!(lines(&server.output)[0]["params"]["mode"], mode);
        if plan || reset {
            assert_eq!(
                params["collaborationMode"],
                json!({"mode":mode,"settings":{
                "model":"model","reasoning_effort":"high","developer_instructions":null}})
            );
            assert_eq!(
                lines(&server.output)[1]["params"]["threadSettings"],
                json!({"collaborationMode":{"mode":mode}})
            );
        } else {
            assert!(params.get("collaborationMode").is_none());
        }
    }
    let mut spoof = plan(None);
    spoof.script[3].insert(0, settings("default"));
    assert!(spoof.replay().is_err());
    let mut conflicting = plan(None);
    conflicting.config.reset_to_default = true;
    assert!(conflicting.replay().is_err());
}

#[test]
fn blocking_answer_matches_both_the_request_id_and_every_question_id() {
    for (reply, extra, expected) in [
        ("Narrow", false, json!({"scope":{"answers":["Narrow"]}})),
        (
            "[\"Narrow\",\"No\"]",
            true,
            json!({"scope":{"answers":["Narrow"]},"other":{"answers":["No"]}}),
        ),
    ] {
        let mut server = plan(Some(reply));
        let mut request = blocking();
        if extra {
            request["params"]["questions"]
                .as_array_mut()
                .unwrap()
                .push(question("other"));
        }
        let terminal = server.script[3].pop().unwrap();
        server.script[3].push(request);
        server.script.push(vec![resolved(json!(0)), terminal]);
        server.replay().unwrap();
        assert_eq!(
            server.requests()[4],
            json!({"id":0,"result":{"answers":expected}})
        );
        let events = lines(&server.output);
        let methods: Vec<_> = events[3..]
            .iter()
            .map(|e| e["method"].as_str().unwrap())
            .collect();
        assert_eq!(
            methods,
            [
                "item/tool/requestUserInput",
                "evalMagic/decision",
                "evalMagic/serverReplySent",
                "serverRequest/resolved",
                "evalMagic/delivered",
                "turn/completed"
            ]
        );
        for i in [4, 5, 7] {
            let p = &events[i]["params"];
            assert_eq!(p["itemId"], "q");
            assert_eq!(p["requestId"], 0);
        }
        assert_eq!(events[4]["params"]["record"]["reply"], reply);
        assert!(events[4]["params"].get("clientUserMessageId").is_none());
    }
}

#[test]
fn deliberate_decline_writes_an_empty_group_without_answer_delivery() {
    let mut server = plan(None);
    let terminal = server.script[3].pop().unwrap();
    server.script[3].push(blocking());
    server.script.push(vec![resolved(json!(0)), terminal]);
    server.replay().unwrap();
    assert_eq!(
        server.requests()[4],
        json!({"id":0,"result":{"answers":{}}})
    );
    let events = lines(&server.output);
    assert_eq!(events[5]["params"]["decision"], "decline");
    assert!(
        !events
            .iter()
            .any(|e| e["method"] == "evalMagic/delivered" || e["method"] == "evalMagic/missed")
    );
}

#[test]
fn invalid_groups_cannot_send_an_answer_or_report_delivery() {
    for case in [
        "blank",
        "secret",
        "duplicate",
        "nonblocking",
        "short",
        "extra",
        "empty",
        "scalar",
    ] {
        let reply = match case {
            "short" => "[\"A\"]",
            "extra" => "[\"A\",\"B\",\"C\"]",
            "empty" => "[\"A\",\" \"]",
            "scalar" => "A",
            _ => "[\"A\",\"B\"]",
        };
        let mut server = plan(Some(reply));
        let mut input = blocking();
        let params = &mut input["params"];
        params["questions"]
            .as_array_mut()
            .unwrap()
            .push(question("other"));
        match case {
            "blank" => params["questions"][0]["id"] = json!(" "),
            "secret" => params["questions"][0]["isSecret"] = json!(true),
            "duplicate" => params["questions"][1]["id"] = json!("scope"),
            "nonblocking" => params["isBlocking"] = json!(false),
            _ => {}
        }
        server.script[3].pop();
        server.script[3].push(input);
        server.script.push(vec![
            resolved(json!(0)),
            turn("turn/completed", "completed"),
        ]);
        assert!(server.replay().is_err(), "{case}");
        let messages = server.requests();
        for message in &messages[4..] {
            assert!(
                message["method"] == "turn/interrupt" || message["result"] == json!({"answers":{}}),
                "{message}"
            );
        }
        assert!(
            !lines(&server.output)
                .iter()
                .any(|e| e["method"] == "evalMagic/delivered")
        );
    }
}

#[test]
fn cancellation_or_missing_resolution_does_not_deliver_a_blocking_reply() {
    for case in ["early", "absent", "wrong"] {
        let mut server = plan(Some("Narrow"));
        let terminal = server.script[3].pop().unwrap();
        server.script[3].push(blocking());
        match case {
            "early" => {
                server.script[3].extend([resolved(json!(0)), turn("turn/completed", "interrupted")])
            }
            "absent" => server.script.push(vec![terminal]),
            _ => server.script.push(vec![resolved(json!("0")), terminal]),
        }
        assert!(server.replay().is_err(), "{case}");
        let events = lines(&server.output);
        assert!(!events.iter().any(|e| e["method"] == "evalMagic/delivered"));
        let miss = events
            .iter()
            .find(|e| e["method"] == "evalMagic/missed")
            .unwrap();
        assert_eq!(miss["params"]["itemId"], "q");
        assert_eq!(miss["params"]["requestId"], 0);
    }
}

#[test]
fn only_one_resolution_matches_the_exact_typed_request_id() {
    for exit in ["normal", "wrong", "duplicate"] {
        let mut server = plan(Some("Narrow"));
        let mut request = blocking();
        request["id"] = json!("0");
        let terminal = server.script[3].pop().unwrap();
        server.script[3].push(request);
        let mut messages = vec![resolved(json!("0")), terminal];
        match exit {
            "wrong" => messages.insert(0, resolved(json!(0))),
            "duplicate" => messages.insert(1, resolved(json!("0"))),
            _ => {}
        }
        server.script.push(messages);
        assert_eq!(server.replay().is_ok(), exit == "normal", "{exit}");
        let sent = server.requests();
        assert_eq!(sent[4]["id"], "0");
        let events = lines(&server.output);
        assert_eq!(events[5]["params"]["answers"], sent[4]["result"]["answers"]);
    }
}

#[test]
fn review_only_one_typed_plan_after_a_successful_turn() {
    let proposal = |id: &str| {
        event(
            "item/completed",
            json!({"type":"plan","id":id,"text":"Test first"}),
        )
    };
    for (items, status, approved) in [
        (vec![proposal("p")], "completed", true),
        (vec![], "completed", false),
        (vec![proposal("p"), proposal("v2")], "completed", false),
        (vec![proposal("p")], "interrupted", false),
    ] {
        let mut server = plan(None);
        server.script[3].pop();
        server.script[3].extend(items);
        server.script[3].push(turn("turn/completed", status));
        let result = server.replay();
        assert_eq!(result.is_ok(), status == "completed");
        let events = lines(&server.output);
        let reviews: Vec<_> = events
            .iter()
            .filter(|e| e["method"] == "evalMagic/planReview")
            .collect();
        assert_eq!(reviews.len(), usize::from(approved));
        if approved {
            assert_eq!(reviews[0]["params"]["record"]["id"], "p");
            assert_eq!(reviews[0]["params"]["record"]["reason"], "plan_approved");
            assert_eq!(events[events.len() - 2]["method"], "turn/completed");
        }
    }
}

#[test]
fn a_revision_spends_one_reply_and_approval_names_the_second_proposal() {
    use crate::adapters::codex::app_capture;
    use crate::adapters::interaction::DecisionReason;
    use crate::core::PlanPolicy;
    let mut prior = Vec::new();
    for (round, expected) in [
        (1, DecisionReason::PlanRevisionRequested),
        (2, DecisionReason::PlanApproved),
    ] {
        let mut server = Server::new(round);
        server.config.plan = true;
        server.config.interaction = Some(Session {
            policy: InteractionPolicy {
                max_replies: Some(1),
                plan: PlanPolicy::ReviseOnce {
                    feedback: "Add tests.".into(),
                },
                ..Default::default()
            },
            responder: None,
            prior,
        });
        let id = format!("proposal-{round}");
        let proposal = format!("Draft {round}");
        server.script[3].pop();
        server.script[3].push(event(
            "item/completed",
            json!({"type":"plan","id":id,"text":proposal}),
        ));
        server.script[3].push(turn("turn/completed", "completed"));
        server.replay().unwrap();
        let path = server.dir.path().join("capture.jsonl");
        std::fs::write(&path, &server.output).unwrap();
        let audit = app_capture::audit(&path, "attempt", round).unwrap();
        assert!(audit.records.is_empty());
        let review = audit.review.unwrap();
        assert_eq!(review.record.reason, expected);
        assert_eq!(review.record.id, id);
        assert_eq!(review.proposal, proposal);
        assert_eq!(
            review.record.reply.as_deref(),
            (round == 1).then_some("Add tests.")
        );
        prior = server.config.interaction.take().unwrap().prior;
        prior.push(review.record);
    }
}
