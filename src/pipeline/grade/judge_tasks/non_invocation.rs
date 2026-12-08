//! The non-invocation check for `skill_should_trigger: false` evals.

use serde_json::{Value, json};

use crate::adapters::{SkillEvidenceSignature, ToolVocabulary};
use crate::core::{
    AssertionTranscriptCheck, CheckUnverifiable, RunRecord, SKILL_NOT_INVOKED_META_ID, SkillUseVia,
};
use crate::pipeline::grade::absence_unverifiable;

use super::skill_evidence::{SkillUse, skill_use_from_transcript};

/// One treatment member of a negative eval's run, with the facts the check needs about it.
pub(super) struct NonInvocationMember<'a> {
    pub name: &'a str,
    pub staged_slug: Option<&'a str>,
    pub staged_path: Option<&'a str>,
    /// Whether the run exposes a deterministic target for this member (a staged slug for an
    /// invocation signature, a staged path for the others).
    pub target_available: bool,
    pub multi_skill: bool,
}

pub(super) struct NonInvocationOutcome {
    /// The `judge-responses/__skill_not_invoked[__skill-N].json` body.
    pub response: Value,
    /// `Some` exactly when the response carries `unverifiable`.
    pub unverifiable_reason: Option<String>,
}

/// Check one treatment member of a negative eval's run for use of its skill.
///
/// Use is conclusive, so it is looked for first and fails the run even when the trace is
/// incomplete. Only then do gaps matter: a transcript that cannot show absence, or a run with
/// no deterministic target to look for, is unverifiable rather than a pass.
pub(super) fn non_invocation_outcome(
    run: &RunRecord,
    member: &NonInvocationMember<'_>,
    signature: Option<&SkillEvidenceSignature>,
    vocabulary: &ToolVocabulary,
) -> NonInvocationOutcome {
    let name = member.name;
    let Some(signature) = signature.filter(|_| member.target_available) else {
        return unverifiable(
            member,
            format!(
                "this run exposes no deterministic skill signal for '{name}' (the harness \
                 declares none, or no staged SKILL.md was recorded for the run)."
            ),
        );
    };

    let used = skill_use_from_transcript(
        &run.tool_invocations,
        member.staged_slug,
        member.staged_path,
        signature,
        vocabulary,
    );
    if let Some(SkillUse { via, tool, ordinal }) = used {
        let evidence = match via {
            SkillUseVia::Signature => format!(
                "Skill '{name}' was used on an eval marked skill_should_trigger: false \
                 (declared signal: {tool}, transcript ordinal {ordinal})."
            ),
            SkillUseVia::StagedRead => format!(
                "Skill '{name}' was used on an eval marked skill_should_trigger: false \
                 (its staged SKILL.md was read: {tool}, transcript ordinal {ordinal}; \
                 best-effort read evidence)."
            ),
        };
        let mut response = verdict(false, evidence, member);
        response["via"] = json!(via);
        return NonInvocationOutcome {
            response,
            unverifiable_reason: None,
        };
    }

    if let Some(reason) = transcript_gap(run) {
        return unverifiable(member, reason);
    }
    NonInvocationOutcome {
        response: verdict(
            true,
            format!(
                "No invocation or staged SKILL.md read of skill '{name}' across {} transcript \
                 invocation(s); transcript complete.",
                run.tool_invocations.len()
            ),
            member,
        ),
        unverifiable_reason: None,
    }
}

/// Why this run's transcript cannot show a skill was never used, or `None` when it is complete.
fn transcript_gap(run: &RunRecord) -> Option<String> {
    // The completeness rule is the one `expect: absent` uses, so a negative eval and an
    // absence assertion agree on which runs can show that something did not happen. The probe
    // is built through serde so assertion fields added elsewhere need no edit here.
    let probe: AssertionTranscriptCheck = serde_json::from_value(json!({
        "id": SKILL_NOT_INVOKED_META_ID,
        "check": "tool_invocation_matches",
        "expect": "absent",
    }))
    .expect("a static probe assertion deserializes");
    absence_unverifiable(&probe, Some(run))
}

fn unverifiable(member: &NonInvocationMember<'_>, reason: String) -> NonInvocationOutcome {
    let mut response = verdict(
        false,
        format!("unverifiable: cannot confirm non-invocation — {reason}"),
        member,
    );
    response["unverifiable"] = json!(CheckUnverifiable::EvidenceIncomplete);
    NonInvocationOutcome {
        response,
        unverifiable_reason: Some(reason),
    }
}

/// The body every response shares: a code-checked verdict at full confidence, naming the
/// treatment member for a multi-skill run.
fn verdict(passed: bool, evidence: String, member: &NonInvocationMember<'_>) -> Value {
    let mut response = json!({
        "passed": passed,
        "evidence": evidence,
        "confidence": 1.0,
        "grader": "transcript_check",
    });
    if member.multi_skill {
        response["skill_name"] = json!(member.name);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLUG: &str = "slow-powers-eval-1-with_skill__target";
    const STAGED: &str = "/work/env/.claude/skills/slow-powers-eval-1-with_skill__target/SKILL.md";
    const RELATIVE: &str = ".claude/skills/slow-powers-eval-1-with_skill__target/SKILL.md";
    const NO_SIGNAL: &str = "this run exposes no deterministic skill signal for 'target' (the harness declares none, or no staged SKILL.md was recorded for the run).";

    fn complete_conversation() -> Value {
        json!({"status": "completed", "delivered_followups": 0, "events": [
            {"type": "user_message", "ordinal": 0, "round": 1, "text": "go"},
            {"type": "assistant_message", "ordinal": 1, "round": 1, "text": "done"}
        ]})
    }

    fn timed_out_conversation() -> Value {
        let mut conversation = complete_conversation();
        conversation["status"] = json!("timed_out");
        conversation["timed_out_in_round"] = json!(1);
        conversation
    }

    fn run(tool_invocations: Value, conversation: Option<Value>) -> RunRecord {
        let mut record = json!({
            "eval_id": "e", "condition": "c", "skill_path": null, "prompt": "p", "files": [],
            "final_message": "done", "tool_invocations": tool_invocations,
            "total_tokens": null, "duration_ms": null,
        });
        if let Some(conversation) = conversation {
            record["conversation"] = conversation;
        }
        serde_json::from_value(record).expect("a run record deserializes")
    }

    fn bash(command: &str, ordinal: u32) -> Value {
        json!({"name": "Bash", "args": {"command": command}, "result": "ok", "ordinal": ordinal})
    }

    fn skill_call(ordinal: u32) -> Value {
        json!({"name": "Skill", "args": {"skill": SLUG}, "result": "ok", "ordinal": ordinal})
    }

    fn member(target_available: bool, multi_skill: bool) -> NonInvocationMember<'static> {
        NonInvocationMember {
            name: "target",
            staged_slug: Some(SLUG),
            staged_path: Some(STAGED),
            target_available,
            multi_skill,
        }
    }

    fn outcome(run: &RunRecord, target_available: bool, multi_skill: bool) -> NonInvocationOutcome {
        let signature = SkillEvidenceSignature::Invocation {
            tool: "Skill".to_string(),
            arg: "skill".to_string(),
        };
        let vocabulary = ToolVocabulary {
            shell_tools: vec!["Bash".to_string()],
            read_tools: vec!["Read".to_string()],
            ..Default::default()
        };
        non_invocation_outcome(
            run,
            &member(target_available, multi_skill),
            Some(&signature),
            &vocabulary,
        )
    }

    #[test]
    fn negative_check_passes_when_the_trace_is_complete_and_the_skill_unused() {
        let record = run(json!([bash("ls", 0)]), Some(complete_conversation()));
        let outcome = outcome(&record, true, false);
        assert_eq!(
            outcome.response,
            json!({
                "passed": true,
                "evidence": "No invocation or staged SKILL.md read of skill 'target' across 1 transcript invocation(s); transcript complete.",
                "confidence": 1.0,
                "grader": "transcript_check",
            })
        );
        assert_eq!(outcome.unverifiable_reason, None);
    }

    #[test]
    fn negative_check_fails_with_signature_via_when_the_skill_tool_was_called() {
        let record = run(
            json!([bash("ls", 0), skill_call(2)]),
            Some(complete_conversation()),
        );
        let outcome = outcome(&record, true, false);
        assert_eq!(
            outcome.response,
            json!({
                "passed": false,
                "via": SkillUseVia::Signature,
                "evidence": "Skill 'target' was used on an eval marked skill_should_trigger: false (declared signal: Skill, transcript ordinal 2).",
                "confidence": 1.0,
                "grader": "transcript_check",
            })
        );
        assert_eq!(outcome.unverifiable_reason, None);
    }

    #[test]
    fn negative_check_fails_with_staged_read_via_when_the_file_was_read() {
        let record = run(
            json!([bash(&format!("cat {RELATIVE}"), 3)]),
            Some(complete_conversation()),
        );
        let outcome = outcome(&record, true, false);
        assert_eq!(outcome.response["passed"], json!(false));
        assert_eq!(outcome.response["via"], json!("staged_read"));
        assert_eq!(
            outcome.response["evidence"],
            json!(
                "Skill 'target' was used on an eval marked skill_should_trigger: false (its staged SKILL.md was read: Bash, transcript ordinal 3; best-effort read evidence)."
            )
        );
        assert!(outcome.response.get("unverifiable").is_none());
    }

    #[test]
    fn negative_check_is_conclusive_even_when_the_trace_timed_out() {
        let record = run(json!([skill_call(1)]), Some(timed_out_conversation()));
        let outcome = outcome(&record, true, false);
        assert_eq!(outcome.response["passed"], json!(false));
        assert_eq!(outcome.response["via"], json!("signature"));
        assert!(outcome.response.get("unverifiable").is_none());
        assert_eq!(outcome.unverifiable_reason, None);
    }

    #[test]
    fn negative_check_is_unverifiable_for_a_timed_out_trace_with_no_use() {
        let record = run(json!([bash("ls", 0)]), Some(timed_out_conversation()));
        let outcome = outcome(&record, true, false);
        assert_eq!(outcome.response["passed"], json!(false));
        assert_eq!(
            outcome.response["unverifiable"],
            json!("evidence_incomplete")
        );
        assert!(outcome.response.get("via").is_none());
        assert_eq!(outcome.response["confidence"], json!(1.0));
        assert_eq!(outcome.response["grader"], json!("transcript_check"));
        let reason = outcome.unverifiable_reason.expect("a reason");
        assert!(reason.contains("timed out"), "{reason}");
        assert_eq!(
            outcome.response["evidence"],
            json!(format!(
                "unverifiable: cannot confirm non-invocation — {reason}"
            ))
        );
    }

    #[test]
    fn negative_check_is_unverifiable_for_a_run_with_no_conversation_record() {
        let record = run(json!([bash("ls", 0)]), None);
        let outcome = outcome(&record, true, false);
        assert_eq!(outcome.response["passed"], json!(false));
        assert_eq!(
            outcome.response["unverifiable"],
            json!("evidence_incomplete")
        );
        let reason = outcome.unverifiable_reason.expect("a reason");
        assert!(reason.contains("no conversation record"), "{reason}");
    }

    #[test]
    fn negative_check_is_unverifiable_without_a_deterministic_target() {
        // Even a transcript that calls the skill proves nothing here: with no target there is
        // no signal to look for.
        let record = run(json!([skill_call(1)]), Some(complete_conversation()));
        let outcome = outcome(&record, false, false);
        assert_eq!(outcome.response["passed"], json!(false));
        assert_eq!(
            outcome.response["unverifiable"],
            json!("evidence_incomplete")
        );
        assert_eq!(outcome.unverifiable_reason.as_deref(), Some(NO_SIGNAL));
        assert_eq!(
            outcome.response["evidence"],
            json!(format!(
                "unverifiable: cannot confirm non-invocation — {NO_SIGNAL}"
            ))
        );
    }

    #[test]
    fn multi_skill_negative_response_names_the_member() {
        let record = run(json!([bash("ls", 0)]), Some(complete_conversation()));
        let multi = outcome(&record, true, true);
        assert_eq!(multi.response["skill_name"], json!("target"));
        let scalar = outcome(&record, true, false);
        assert!(scalar.response.get("skill_name").is_none());
    }
}
