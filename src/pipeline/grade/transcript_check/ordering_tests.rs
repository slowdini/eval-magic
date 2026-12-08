//! `must_precede: first_write`: what counts as the write that bounds a check, and
//! how the grading evidence names it.

use super::ordering::write_targets;
use super::tests::{check, inv};
use super::*;
use crate::adapters::ToolVocabulary;
use crate::core::{ConversationStatus, MustPrecede};
use serde_json::json;

const HEREDOC_WRITE: &str = "cat > src/a.rs <<EOF\nx\nEOF";

fn claude() -> ToolVocabulary {
    ToolVocabulary {
        write_tools: vec!["Write".into(), "Edit".into()],
        patch_tools: vec!["apply_patch".into()],
        shell_tools: vec!["Bash".into()],
        read_tools: vec!["Read".into()],
    }
}

fn first_write(pattern: &str) -> AssertionTranscriptCheck {
    AssertionTranscriptCheck {
        must_precede: Some(MustPrecede::FirstWrite),
        ..check(Some(pattern))
    }
}

fn grade(
    assertion: &AssertionTranscriptCheck,
    invocations: &[ToolInvocation],
    conversation: Option<&ConversationRecord>,
    active: &ToolVocabulary,
) -> AssertionResult {
    grade_transcript_check_with_context(
        assertion,
        invocations,
        conversation,
        &ToolNaming::without_aliases(active),
    )
}

fn assistant(ordinal: u32, text: &str) -> ConversationEvent {
    ConversationEvent::AssistantMessage {
        ordinal,
        round: 1,
        text: text.into(),
    }
}

fn user(ordinal: u32) -> ConversationEvent {
    ConversationEvent::UserMessage {
        ordinal,
        round: 1,
        text: "go".into(),
        origin: None,
        mode: None,
    }
}

fn tool(ordinal: u32, name: &str, args: serde_json::Value) -> ConversationEvent {
    ConversationEvent::ToolInvocation {
        ordinal,
        round: 1,
        name: name.into(),
        args: Some(args),
        result: None,
    }
}

fn conversation(events: Vec<ConversationEvent>) -> ConversationRecord {
    ConversationRecord {
        status: ConversationStatus::Completed,
        delivered_followups: 0,
        stop_reason: None,
        stopped_before_followup: None,
        timed_out_in_round: None,
        duration_ms: None,
        events,
        responder_outcome: None,
        plan: None,
    }
}

#[test]
fn first_write_sees_a_shell_heredoc_write() {
    let invs = [
        inv("Bash", json!({"command": HEREDOC_WRITE}), 0),
        inv("Bash", json!({"command": "cargo test"}), 1),
    ];
    let result = grade(&first_write("cargo test"), &invs, None, &claude());
    assert!(!result.passed, "{}", result.evidence);
    assert!(
        result
            .evidence
            .contains("none before the first write (ordinal 0)"),
        "{}",
        result.evidence
    );
}

#[test]
fn first_write_passes_when_the_match_precedes_a_shell_write() {
    let invs = [
        inv("Bash", json!({"command": "cargo test"}), 0),
        inv("Bash", json!({"command": "sed -i s/a/b/ f.rs"}), 1),
    ];
    let result = grade(&first_write("cargo test"), &invs, None, &claude());
    assert!(result.passed, "{}", result.evidence);
    assert!(
        result.evidence.contains("(first write: ordinal 1)"),
        "{}",
        result.evidence
    );
}

#[test]
fn first_write_note_says_when_no_write_was_recognized() {
    let invs = [
        inv("Bash", json!({"command": "cargo test"}), 0),
        inv("Bash", json!({"command": "git status"}), 1),
    ];
    let result = grade(&first_write("cargo test"), &invs, None, &claude());
    assert!(result.passed, "{}", result.evidence);
    assert!(
        result
            .evidence
            .ends_with("(no write recognized, so the ordering bound did not apply)"),
        "{}",
        result.evidence
    );
}

#[test]
fn first_write_counts_a_shell_write_in_a_recorded_conversation() {
    let record = conversation(vec![
        user(0),
        tool(1, "Bash", json!({"command": HEREDOC_WRITE})),
        assistant(2, "tests pass"),
    ]);
    let assertion = AssertionTranscriptCheck {
        check: "assistant_message_matches".to_string(),
        ..first_write("tests pass")
    };
    let result = grade(&assertion, &[], Some(&record), &claude());
    assert!(!result.passed, "{}", result.evidence);
    assert!(
        result
            .evidence
            .contains("none before the first write (ordinal 1)"),
        "{}",
        result.evidence
    );
}

#[test]
fn a_tool_the_run_does_not_declare_is_not_a_write() {
    // This descriptor declares no shell tool, so its `Bash` is not a shell call and
    // its heredoc is not read as a write: classification is descriptor-only.
    let active = ToolVocabulary {
        write_tools: vec!["Write".into()],
        ..Default::default()
    };
    let invs = [
        inv("Bash", json!({"command": HEREDOC_WRITE}), 0),
        inv("Bash", json!({"command": "cargo test"}), 1),
    ];
    let result = grade(&first_write("cargo test"), &invs, None, &active);
    assert!(result.passed, "{}", result.evidence);
}

#[test]
fn write_targets_reads_the_path_each_role_exposes() {
    let active = claude();
    let naming = ToolNaming::without_aliases(&active);
    let targets =
        |name: &str, args: Option<serde_json::Value>| write_targets(name, args.as_ref(), &naming);

    assert_eq!(
        targets("Write", Some(json!({"file_path": "/w/a.rs"}))),
        Some(vec!["/w/a.rs".to_string()])
    );
    assert_eq!(targets("Write", Some(json!({}))), Some(Vec::new()));
    assert_eq!(
        targets(
            "apply_patch",
            Some(json!({"patchText": "*** Add File: b.rs"}))
        ),
        Some(vec!["b.rs".to_string()])
    );
    assert_eq!(
        targets("Bash", Some(json!({"command": "cp a b"}))),
        Some(vec!["/b".to_string()])
    );
    assert_eq!(targets("Bash", Some(json!({"command": "ls"}))), None);
    assert_eq!(targets("Read", Some(json!({"file_path": "/w/a.rs"}))), None);
    assert_eq!(targets("Mystery", Some(json!({}))), None);
    assert_eq!(targets("Bash", None), None);
}
