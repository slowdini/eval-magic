//! Ordering around writes (`must_precede: first_write`, `must_follow: last_write`,
//! `write_pattern`): what counts as the write that bounds a check, and how the
//! grading evidence names it.

use super::ordering::write_targets;
use super::tests::{check, inv};
use super::*;
use crate::adapters::ToolVocabulary;
use crate::core::{ConversationStatus, MustFollow, MustPrecede};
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

fn must_follow(pattern: &str) -> AssertionTranscriptCheck {
    AssertionTranscriptCheck {
        must_follow: Some(MustFollow::LastWrite),
        ..check(Some(pattern))
    }
}

fn with_write_pattern(
    assertion: AssertionTranscriptCheck,
    write_pattern: &str,
) -> AssertionTranscriptCheck {
    AssertionTranscriptCheck {
        write_pattern: Some(write_pattern.to_string()),
        ..assertion
    }
}

fn bash(command: &str, ordinal: u32) -> ToolInvocation {
    inv("Bash", json!({"command": command}), ordinal)
}

fn write(path: &str, ordinal: u32) -> ToolInvocation {
    inv("Write", json!({"file_path": path}), ordinal)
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
        responder_ms: None,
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

#[test]
fn must_follow_passes_when_a_match_follows_the_last_tool_write() {
    let invs = [write("/w/a.rs", 0), bash("cargo test", 1)];
    let result = grade(&must_follow("cargo test"), &invs, None, &claude());
    assert!(result.passed, "{}", result.evidence);
    assert!(
        result.evidence.contains("(last write: ordinal 0)"),
        "{}",
        result.evidence
    );
}

#[test]
fn must_follow_fails_when_the_match_precedes_the_last_write() {
    let invs = [bash("cargo test", 0), write("/w/a.rs", 1)];
    let result = grade(&must_follow("cargo test"), &invs, None, &claude());
    assert!(!result.passed, "{}", result.evidence);
    assert!(
        result.evidence.contains("1 match(es)"),
        "{}",
        result.evidence
    );
    assert!(
        result
            .evidence
            .contains("at or after the last write (ordinal 1)"),
        "{}",
        result.evidence
    );
}

#[test]
fn must_follow_sees_a_shell_write() {
    let after = [bash(HEREDOC_WRITE, 0), bash("cargo test", 1)];
    let result = grade(&must_follow("cargo test"), &after, None, &claude());
    assert!(result.passed, "{}", result.evidence);

    let before = [bash("cargo test", 0), bash(HEREDOC_WRITE, 1)];
    let result = grade(&must_follow("cargo test"), &before, None, &claude());
    assert!(!result.passed, "{}", result.evidence);
}

#[test]
fn must_follow_uses_the_last_of_several_writes() {
    let invs = [
        write("/w/a.rs", 0),
        bash("cargo test", 1),
        write("/w/b.rs", 2),
    ];
    let result = grade(&must_follow("cargo test"), &invs, None, &claude());
    assert!(!result.passed, "{}", result.evidence);
    assert!(
        result
            .evidence
            .contains("at or after the last write (ordinal 2)"),
        "{}",
        result.evidence
    );
}

#[test]
fn must_follow_passes_when_the_run_has_no_write() {
    let invs = [bash("cargo test", 0)];
    let result = grade(&must_follow("cargo test"), &invs, None, &claude());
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
fn a_call_that_writes_and_matches_passes_must_follow() {
    // The same call writes `run.log` and matches `cargo test`: it follows its own write.
    let invs = [bash("cargo test 2>&1 | tee run.log", 0)];
    let result = grade(&must_follow("cargo test"), &invs, None, &claude());
    assert!(result.passed, "{}", result.evidence);
    assert!(
        result.evidence.contains("(last write: ordinal 0)"),
        "{}",
        result.evidence
    );
}

#[test]
fn a_call_that_writes_and_matches_fails_must_precede() {
    // `must_precede` stays strict: a match in the write's own call is not before it.
    let invs = [bash("cargo test 2>&1 | tee run.log", 0)];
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
fn write_pattern_narrows_first_write() {
    let invs = [
        write("/w/tests/a.rs", 0),
        bash("cargo test", 1),
        write("/w/src/lib.rs", 2),
    ];
    let narrowed = with_write_pattern(first_write("cargo test"), "(^|/)src/");
    let result = grade(&narrowed, &invs, None, &claude());
    assert!(result.passed, "{}", result.evidence);
    assert!(
        result.evidence.contains("(first write: ordinal 2)"),
        "{}",
        result.evidence
    );

    let result = grade(&first_write("cargo test"), &invs, None, &claude());
    assert!(!result.passed, "{}", result.evidence);
}

#[test]
fn write_pattern_narrows_last_write() {
    let invs = [
        write("/w/src/a.rs", 0),
        bash("cargo test", 1),
        write("/w/tests/b.rs", 2),
    ];
    let narrowed = with_write_pattern(must_follow("cargo test"), "(^|/)src/");
    let result = grade(&narrowed, &invs, None, &claude());
    assert!(result.passed, "{}", result.evidence);
    assert!(
        result.evidence.contains("(last write: ordinal 0)"),
        "{}",
        result.evidence
    );

    let result = grade(&must_follow("cargo test"), &invs, None, &claude());
    assert!(!result.passed, "{}", result.evidence);
}

#[test]
fn write_pattern_matches_a_relative_shell_path() {
    // A relative shell path resolves against `/`, so the write targets `/src/a.rs`.
    let invs = [bash(HEREDOC_WRITE, 0), bash("cargo test", 1)];

    let rooted = with_write_pattern(must_follow("cargo test"), "(^|/)src/");
    let result = grade(&rooted, &invs, None, &claude());
    assert!(result.passed, "{}", result.evidence);
    assert!(
        result.evidence.contains("(last write: ordinal 0)"),
        "{}",
        result.evidence
    );

    let anchored = with_write_pattern(must_follow("cargo test"), "^src/");
    let result = grade(&anchored, &invs, None, &claude());
    assert!(result.passed, "{}", result.evidence);
    assert!(
        result
            .evidence
            .ends_with("(no write matching write_pattern, so the ordering bound did not apply)"),
        "{}",
        result.evidence
    );
}

#[test]
fn a_write_with_no_path_never_matches_write_pattern() {
    let invs = [inv("Write", json!({}), 0), bash("cargo test", 1)];

    let narrowed = with_write_pattern(first_write("cargo test"), "src/");
    let result = grade(&narrowed, &invs, None, &claude());
    assert!(result.passed, "{}", result.evidence);
    assert!(
        result
            .evidence
            .ends_with("(no write matching write_pattern, so the ordering bound did not apply)"),
        "{}",
        result.evidence
    );

    // Without a filter the pathless call is still a write.
    let result = grade(&first_write("cargo test"), &invs, None, &claude());
    assert!(!result.passed, "{}", result.evidence);
}

#[test]
fn both_bounds_apply_together() {
    let both = AssertionTranscriptCheck {
        must_precede: Some(MustPrecede::CompletionClaim),
        ..must_follow("cargo test")
    };

    let in_time = conversation(vec![
        user(0),
        tool(1, "Write", json!({"file_path": "/w/a.rs"})),
        tool(2, "Bash", json!({"command": "cargo test"})),
        assistant(3, "Done"),
    ]);
    let invs = [write("/w/a.rs", 1), bash("cargo test", 2)];
    let result = grade(&both, &invs, Some(&in_time), &claude());
    assert!(result.passed, "{}", result.evidence);

    // Before the claim, but also before the last write: only `must_follow` rejects it.
    let before_the_write = conversation(vec![
        user(0),
        tool(1, "Bash", json!({"command": "cargo test"})),
        tool(2, "Write", json!({"file_path": "/w/a.rs"})),
        assistant(3, "Done"),
    ]);
    let invs = [bash("cargo test", 1), write("/w/a.rs", 2)];
    let result = grade(&both, &invs, Some(&before_the_write), &claude());
    assert!(!result.passed, "{}", result.evidence);
    assert!(
        result
            .evidence
            .contains("at or after the last write (ordinal 2)"),
        "{}",
        result.evidence
    );

    let too_late = conversation(vec![
        user(0),
        tool(1, "Write", json!({"file_path": "/w/a.rs"})),
        assistant(2, "Done"),
        tool(3, "Bash", json!({"command": "cargo test"})),
    ]);
    let invs = [write("/w/a.rs", 1), bash("cargo test", 3)];
    let result = grade(&both, &invs, Some(&too_late), &claude());
    assert!(!result.passed, "{}", result.evidence);
    assert!(
        result
            .evidence
            .contains("before the final completion claim"),
        "{}",
        result.evidence
    );
}

#[test]
fn contradictory_write_bounds_pass_only_when_no_write_qualifies() {
    let contradictory = AssertionTranscriptCheck {
        must_precede: Some(MustPrecede::FirstWrite),
        ..must_follow("cargo test")
    };

    let invs = [bash("cargo test", 0), write("/w/a.rs", 1)];
    let result = grade(&contradictory, &invs, None, &claude());
    assert!(!result.passed, "{}", result.evidence);
    assert!(
        result.evidence.contains(
            "none before the first write (ordinal 1) and at or after the last write (ordinal 1)"
        ),
        "{}",
        result.evidence
    );

    let invs = [bash("cargo test", 0)];
    let result = grade(&contradictory, &invs, None, &claude());
    assert!(result.passed, "{}", result.evidence);
}

#[test]
fn must_follow_applies_to_assistant_messages() {
    let assertion = AssertionTranscriptCheck {
        check: "assistant_message_matches".to_string(),
        ..must_follow("done")
    };

    let after = conversation(vec![
        user(0),
        tool(1, "Write", json!({"file_path": "/w/a.rs"})),
        assistant(2, "All done."),
    ]);
    let result = grade(&assertion, &[], Some(&after), &claude());
    assert!(result.passed, "{}", result.evidence);

    let before = conversation(vec![
        assistant(0, "All done."),
        tool(1, "Write", json!({"file_path": "/w/a.rs"})),
    ]);
    let result = grade(&assertion, &[], Some(&before), &claude());
    assert!(!result.passed, "{}", result.evidence);
}

#[test]
fn an_invalid_write_pattern_fails_grading() {
    let assertion = with_write_pattern(must_follow("cargo test"), "(");
    let invs = [bash("cargo test", 0)];
    let result = grade(&assertion, &invs, None, &claude());
    assert!(!result.passed, "{}", result.evidence);
    assert!(
        result.evidence.contains("invalid regex in write_pattern"),
        "{}",
        result.evidence
    );
}
