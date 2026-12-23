//! `expect: absent`: the check passes when its evidence is not found, and is
//! unverifiable — never a pass — when the run record cannot show absence.

use super::tests::{check, inv};
use super::*;
use crate::adapters::ToolVocabulary;
use crate::core::{ConversationStatus, TranscriptExpectation};
use serde_json::json;

fn absent(check_kind: &str, pattern: &str) -> AssertionTranscriptCheck {
    AssertionTranscriptCheck {
        check: check_kind.to_string(),
        expect: Some(TranscriptExpectation::Absent),
        ..check(Some(pattern))
    }
}

fn assistant(ordinal: u32, round: u32, text: &str) -> ConversationEvent {
    ConversationEvent::AssistantMessage {
        ordinal,
        round,
        text: text.into(),
    }
}

fn user(ordinal: u32, round: u32) -> ConversationEvent {
    ConversationEvent::UserMessage {
        ordinal,
        round,
        text: "go".into(),
        origin: None,
        mode: None,
    }
}

fn conversation(
    status: ConversationStatus,
    delivered_followups: u32,
    events: Vec<ConversationEvent>,
) -> ConversationRecord {
    ConversationRecord {
        status,
        delivered_followups,
        stop_reason: None,
        stopped_before_followup: None,
        timed_out_in_round: None,
        duration_ms: None,
        responder_ms: None,
        events,
        responder_outcome: None,
        plan: None,
    }
}

fn run(conversation: Option<ConversationRecord>) -> RunRecord {
    let mut run: RunRecord = serde_json::from_value(json!({
        "eval_id": "e", "condition": "c", "skill_path": null, "prompt": "p",
        "files": [], "final_message": "done", "tool_invocations": [],
        "total_tokens": null, "duration_ms": null,
    }))
    .unwrap();
    run.conversation = conversation;
    run
}

fn grade(
    assertion: &AssertionTranscriptCheck,
    invocations: &[ToolInvocation],
    conversation: Option<&ConversationRecord>,
) -> AssertionResult {
    grade_transcript_check_with_context(
        assertion,
        invocations,
        conversation,
        &ToolNaming::without_aliases(&EMPTY_TOOL_VOCABULARY),
    )
}

#[test]
fn absent_tool_check_passes_when_no_invocation_matches() {
    let invs = [inv("Read", json!({"file_path": "/x"}), 0)];
    let r = grade(
        &absent("tool_invocation_matches", "ExitPlanMode"),
        &invs,
        None,
    );
    assert!(r.passed, "{}", r.evidence);
    assert!(r.evidence.contains("not found"), "{}", r.evidence);
}

#[test]
fn absent_tool_check_passes_for_a_run_with_no_tool_calls() {
    let r = grade(&absent("tool_invocation_matches", "git stash"), &[], None);
    assert!(r.passed, "{}", r.evidence);
}

#[test]
fn absent_tool_check_fails_naming_the_matching_invocation() {
    let invs = [
        inv("Read", json!({"file_path": "/x"}), 0),
        inv("Bash", json!({"command": "git stash"}), 1),
    ];
    let r = grade(&absent("tool_invocation_matches", "git stash"), &invs, None);
    assert!(!r.passed);
    assert!(r.evidence.contains("ordinal 1"), "{}", r.evidence);
    assert!(r.evidence.contains("git stash"), "{}", r.evidence);
}

#[test]
fn absent_tool_check_sees_a_match_made_through_a_portable_alias() {
    let active = ToolVocabulary {
        shell_tools: vec!["command_execution".into()],
        ..Default::default()
    };
    let aliases = ToolVocabulary {
        shell_tools: vec!["Bash".into(), "command_execution".into()],
        ..Default::default()
    };
    let invs = [inv("command_execution", json!({"command": "ls"}), 0)];
    let r = grade_transcript_check_with_context(
        &absent("tool_invocation_matches", "^Bash "),
        &invs,
        None,
        &ToolNaming::new(&active, &aliases),
    );
    assert!(!r.passed, "{}", r.evidence);
}

#[test]
fn absent_message_check_passes_when_no_assistant_message_matches() {
    let convo = conversation(
        ConversationStatus::Completed,
        0,
        vec![user(0, 1), assistant(1, 1, "All set.")],
    );
    let r = grade(
        &absent("assistant_message_matches", "(?i)sorry"),
        &[],
        Some(&convo),
    );
    assert!(r.passed, "{}", r.evidence);
}

#[test]
fn absent_message_check_fails_when_any_assistant_message_matches() {
    let convo = conversation(
        ConversationStatus::Completed,
        1,
        vec![
            user(0, 1),
            assistant(1, 1, "Sorry, which file?"),
            user(2, 2),
            assistant(3, 2, "All set."),
        ],
    );
    let r = grade(
        &absent("assistant_message_matches", "(?i)sorry"),
        &[],
        Some(&convo),
    );
    assert!(!r.passed);
    assert!(r.evidence.contains("ordinal 1"), "{}", r.evidence);
}

#[test]
fn absent_check_with_an_invalid_regex_still_fails() {
    let r = grade(&absent("tool_invocation_matches", "(unclosed"), &[], None);
    assert!(!r.passed);
    assert!(r.evidence.contains("invalid regex"), "{}", r.evidence);
}

#[test]
fn present_expectation_keeps_the_default_behavior() {
    let assertion = AssertionTranscriptCheck {
        expect: Some(TranscriptExpectation::Present),
        ..check(Some("ls"))
    };
    let invs = [inv("Bash", json!({"command": "ls"}), 0)];
    assert!(grade(&assertion, &invs, None).passed);
}

#[test]
fn a_missing_run_record_cannot_show_absence() {
    let reason = absence_unverifiable(&absent("tool_invocation_matches", "x"), None);
    assert!(reason.unwrap().contains("run.json"));
}

#[test]
fn a_complete_one_shot_record_can_show_absence() {
    let one_shot = run(Some(conversation(
        ConversationStatus::Completed,
        0,
        vec![user(0, 1), assistant(1, 1, "Done.")],
    )));
    assert_eq!(
        absence_unverifiable(&absent("tool_invocation_matches", "x"), Some(&one_shot)),
        None
    );
}

#[test]
fn a_record_without_a_conversation_cannot_show_absence() {
    for kind in ["tool_invocation_matches", "assistant_message_matches"] {
        let reason = absence_unverifiable(&absent(kind, "x"), Some(&run(None)));
        assert!(reason.unwrap().contains("no conversation record"), "{kind}");
    }
}

#[test]
fn a_timed_out_run_cannot_show_absence() {
    let timed_out = run(Some(conversation(
        ConversationStatus::TimedOut,
        0,
        vec![user(0, 1), assistant(1, 1, "Working.")],
    )));
    let reason = absence_unverifiable(&absent("tool_invocation_matches", "x"), Some(&timed_out));
    assert!(reason.unwrap().contains("timed out"));
}

#[test]
fn a_round_with_no_recorded_transcript_cannot_show_absence() {
    // Round 2 was delivered, but no assistant or tool event came back for it.
    let partial = run(Some(conversation(
        ConversationStatus::Completed,
        1,
        vec![user(0, 1), assistant(1, 1, "Which?"), user(2, 2)],
    )));
    let reason = absence_unverifiable(&absent("tool_invocation_matches", "x"), Some(&partial));
    assert!(reason.unwrap().contains("round 2"));
}

#[test]
fn presence_checks_never_report_unverifiable_absence() {
    let timed_out = run(Some(conversation(
        ConversationStatus::TimedOut,
        0,
        vec![user(0, 1)],
    )));
    assert_eq!(
        absence_unverifiable(&check(Some("x")), Some(&timed_out)),
        None
    );
    assert_eq!(absence_unverifiable(&check(Some("x")), None), None);
}

#[test]
fn an_unverifiable_absence_result_carries_the_typed_marker() {
    let result = unverifiable_absence("x", "reason");
    assert!(!result.passed);
    assert_eq!(
        result.unverifiable,
        Some(crate::core::CheckUnverifiable::EvidenceIncomplete)
    );
    assert!(
        result.evidence.starts_with("unverifiable:"),
        "{}",
        result.evidence
    );
}

#[test]
fn an_ordinary_failed_check_carries_no_marker() {
    assert_eq!(fail("x", "it failed".to_string()).unverifiable, None);
}

#[test]
fn diagnostics_only_round_cannot_establish_absence() {
    use crate::adapters::codex::transcript::parse_codex_events_full;
    use std::fs;

    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    fs::write(
        &path,
        concat!(
            r#"{"type":"item.completed","item":{"type":"error","message":"hook warning"}}"#,
            "\n",
            r#"{"type":"item.completed","item":{"type":"warning","message":"notice"}}"#,
            "\n",
        ),
    )
    .unwrap();
    let diagnostics = parse_codex_events_full(&path).unwrap();
    assert!(diagnostics.events.is_empty());
    assert!(diagnostics.tool_invocations.is_empty());
    let mut convo = conversation(
        ConversationStatus::Completed,
        1,
        vec![user(0, 1), assistant(1, 1, "Earlier answer."), user(2, 2)],
    );
    let assertion = absent("tool_invocation_matches", "good");
    let record = run(Some(convo.clone()));
    assert!(
        absence_unverifiable(&assertion, Some(&record))
            .unwrap()
            .contains("round 2")
    );

    convo.events.push(ConversationEvent::ToolInvocation {
        ordinal: 3,
        round: 2,
        name: "command_execution".into(),
        args: Some(json!({"command":"good"})),
        result: Some(json!("ok")),
    });
    let record = run(Some(convo.clone()));
    assert!(absence_unverifiable(&assertion, Some(&record)).is_none());
    let invocations = [inv("command_execution", json!({"command":"good"}), 3)];
    assert!(!grade(&assertion, &invocations, Some(&convo)).passed);
}
