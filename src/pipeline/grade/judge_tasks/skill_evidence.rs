use crate::adapters::{SkillEvidenceSignature, ToolRole, ToolVocabulary};
use crate::core::{SkillUseVia, ToolInvocation};

/// True when the transcript shows the harness's skill tool invoked with the
/// staged slug: the invocation named `skill_tool` whose `skill_arg` argument
/// equals the slug (Claude Code's `Skill`/`skill`, OpenCode's
/// `skill`/`name`).
pub fn check_skill_invoked_from_transcript(
    invocations: &[ToolInvocation],
    staged_slug: Option<&str>,
    skill_tool: &str,
    skill_arg: &str,
) -> bool {
    let Some(slug) = staged_slug else {
        return false;
    };
    invocations.iter().any(|inv| {
        inv.name == skill_tool
            && inv
                .args
                .as_ref()
                .and_then(|a| a.get(skill_arg))
                .and_then(|v| v.as_str())
                == Some(slug)
    })
}

pub(super) fn check_skill_evidence_from_transcript(
    invocations: &[ToolInvocation],
    staged_slug: Option<&str>,
    staged_skill_path: Option<&str>,
    signature: &SkillEvidenceSignature,
) -> bool {
    match signature {
        SkillEvidenceSignature::Invocation { tool, arg } => {
            check_skill_invoked_from_transcript(invocations, staged_slug, tool, arg)
        }
        SkillEvidenceSignature::StagedPathAccess {
            tool,
            command_arg,
            exit_code_arg,
            read_commands,
        } => {
            let Some(staged_path) = staged_skill_path else {
                return false;
            };
            invocations.iter().any(|inv| {
                if inv.name != *tool {
                    return false;
                }
                let Some(args) = inv.args.as_ref() else {
                    return false;
                };
                let succeeded = args
                    .get(exit_code_arg)
                    .is_some_and(|code| code.as_i64() == Some(0) || code.as_u64() == Some(0));
                succeeded
                    && args
                        .get(command_arg)
                        .and_then(|command| command.as_str())
                        .is_some_and(|command| {
                            crate::sandbox::command_reads_literal_path(
                                command,
                                staged_path,
                                read_commands,
                            )
                        })
            })
        }
        SkillEvidenceSignature::StagedFileRead { tools } => {
            let Some(staged_path) = staged_skill_path else {
                return false;
            };
            let expected = crate::core::fs::normalize_separators(staged_path);
            invocations.iter().any(|inv| {
                if !tools.iter().any(|tool| tool == &inv.name) {
                    return false;
                }
                let succeeded = inv.result.as_ref().is_some_and(|result| {
                    !result
                        .as_object()
                        .is_some_and(|obj| obj.contains_key("error"))
                });
                succeeded
                    && inv
                        .args
                        .as_ref()
                        .and_then(crate::sandbox::path_arg)
                        .is_some_and(|path| crate::core::fs::normalize_separators(path) == expected)
            })
        }
    }
}

/// How a transcript showed a skill in use.
pub(super) struct SkillUse {
    pub via: SkillUseVia,
    pub tool: String,
    pub ordinal: u32,
}

/// The first invocation that shows the skill in use, and how.
///
/// The harness's declared `signature` is tried first, so a run that called the
/// skill tool reports [`SkillUseVia::Signature`] even when it also read the
/// file. Only when nothing matches does a best-effort scan look for a read of
/// the staged `SKILL.md` (needs `staged_skill_path`): a shell command that
/// reads the file or a file-read tool aimed at it, each from a tool the run's
/// own `vocabulary` gives that role. A read counts only when its call has a
/// result, and, when `signature` is an exit-code-bearing
/// `StagedPathAccess`, only when the command exited 0. Sibling files never
/// count.
pub(super) fn skill_use_from_transcript(
    invocations: &[ToolInvocation],
    staged_slug: Option<&str>,
    staged_skill_path: Option<&str>,
    signature: &SkillEvidenceSignature,
    vocabulary: &ToolVocabulary,
) -> Option<SkillUse> {
    let skill_use = |via, inv: &ToolInvocation| SkillUse {
        via,
        tool: inv.name.clone(),
        ordinal: inv.ordinal,
    };
    if let Some(inv) = invocations.iter().find(|inv| {
        check_skill_evidence_from_transcript(
            std::slice::from_ref(*inv),
            staged_slug,
            staged_skill_path,
            signature,
        )
    }) {
        return Some(skill_use(SkillUseVia::Signature, inv));
    }
    let staged_path = staged_skill_path?;
    let exit_code_arg = match signature {
        SkillEvidenceSignature::StagedPathAccess { exit_code_arg, .. } => {
            Some(exit_code_arg.as_str())
        }
        _ => None,
    };
    invocations
        .iter()
        .find(|inv| invocation_reads_staged_skill(inv, staged_path, vocabulary, exit_code_arg))
        .map(|inv| skill_use(SkillUseVia::StagedRead, inv))
}

/// Whether `inv` opened the staged `SKILL.md`, judged by the role `vocabulary`
/// declares for its tool. Claude Code and OpenCode carry no success flag in
/// their transcripts, so a shell read there is credited on its command and a
/// present result alone; a failed `cat` is indistinguishable from a good one.
fn invocation_reads_staged_skill(
    inv: &ToolInvocation,
    staged_path: &str,
    vocabulary: &ToolVocabulary,
    exit_code_arg: Option<&str>,
) -> bool {
    let (Some(args), Some(result)) = (inv.args.as_ref(), inv.result.as_ref()) else {
        return false;
    };
    match vocabulary.role_of(&inv.name) {
        Some(ToolRole::Shell) => {
            let exited_zero = exit_code_arg.is_none_or(|name| {
                args.get(name)
                    .is_some_and(|code| code.as_i64() == Some(0) || code.as_u64() == Some(0))
            });
            exited_zero
                && crate::sandbox::command_arg(args).is_some_and(|command| {
                    crate::sandbox::command_reads_staged_path(command, staged_path)
                })
        }
        Some(ToolRole::Read) => {
            !result
                .as_object()
                .is_some_and(|object| object.contains_key("error"))
                && crate::sandbox::path_arg(args).is_some_and(|path| {
                    crate::core::fs::normalize_separators(path)
                        == crate::core::fs::normalize_separators(staged_path)
                })
        }
        Some(ToolRole::Write | ToolRole::Patch) | None => false,
    }
}

/// Evidence text for a skill credited from a staged `SKILL.md` read.
pub(super) fn staged_read_evidence(skill_name: &str, used: &SkillUse) -> String {
    format!(
        "Skill '{skill_name}' read from its staged SKILL.md ({}, transcript ordinal {}); the \
         declared invocation signal did not match. Best-effort read evidence, weaker than a \
         host-reported invocation.",
        used.tool, used.ordinal
    )
}

/// Behavioral-influence fallback for a run without usable deterministic
/// invocation/access evidence. This is deliberately weaker than the native
/// `__skill_invoked` contract and says so in the prompt.
pub(super) fn skill_invoked_rubric(skill_name: &str, skill_content: Option<&str>) -> String {
    let mut lines: Vec<String> = vec![
        format!(
            "This run exposes no usable deterministic skill invocation/access signal for the \
             **{skill_name}** skill. This behavioral-influence fallback asks whether the skill \
             appears to have influenced the run — separate from whether the response was \
             correct. A fallback PASS does not prove native invocation or access."
        ),
        String::new(),
    ];
    if let Some(content) = skill_content {
        lines.push("# Skill content".to_string());
        lines.push(String::new());
        lines.push("```markdown".to_string());
        lines.push(content.trim().to_string());
        lines.push("```".to_string());
        lines.push(String::new());
    }
    lines.extend(
        [
            "Evidence the skill DID influence behavior:",
            "- The agent cites the skill by name or refers to a distinctive heading from the supplied skill.",
            "- The agent's response uses distinctive vocabulary or phrasing taken from the skill content.",
            "- The agent's behavior follows a specific procedural step prescribed by the skill in a way that mirrors the skill's phrasing — not just generic best practice.",
            "- The agent explicitly acknowledges following the skill's guidance.",
            "",
            "Evidence the skill DID NOT observably influence behavior:",
            "- The response uses only generic best-practice language unrelated to the skill's specific framing.",
            "- No vocabulary, structure, or rules from the skill content appear anywhere in the response.",
            "- The response would read identically with or without the skill loaded.",
            "",
            "Compare the agent's `final_message`, conversation transcript, and tool invocation summary against the skill content. Look for stylistic and procedural fingerprints.",
            "",
            "PASS only as behavioral-influence evidence when the skill observably influenced the response.",
            "FAIL when there is no observable influence — the response is indistinguishable from baseline behavior.",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn invocation(command: String, exit_code: i64) -> ToolInvocation {
        ToolInvocation {
            name: "command_execution".to_string(),
            args: Some(json!({"command": command, "exit_code": exit_code})),
            result: None,
            ordinal: 0,
        }
    }

    #[test]
    fn exact_path_access_requires_a_successful_literal_match() {
        let staged = "/work/env/.agents/skills/target/SKILL.md";
        let signature = SkillEvidenceSignature::StagedPathAccess {
            tool: "command_execution".to_string(),
            command_arg: "command".to_string(),
            exit_code_arg: "exit_code".to_string(),
            read_commands: vec!["cat".to_string(), "sed".to_string()],
        };
        let check = |command: String, exit_code| {
            check_skill_evidence_from_transcript(
                &[invocation(command, exit_code)],
                Some("target"),
                Some(staged),
                &signature,
            )
        };

        assert!(check(
            format!("/usr/bin/zsh -lc \"sed -n '1,240p' {staged}\""),
            0
        ));
        for command in [
            "cat /work/live/target/SKILL.md".to_string(),
            "cat /work/env/.agents/skills/other/SKILL.md".to_string(),
            format!("cat {staged}.backup"),
            "cat $STAGED_SKILL_PATH".to_string(),
            format!("echo {staged}"),
            format!("echo \"cat {staged}\""),
            format!("cat {staged} || true"),
        ] {
            assert!(!check(command, 0));
        }
        assert!(!check(format!("cat {staged}"), 1));
    }

    #[test]
    fn fallback_rubric_uses_only_headings_from_the_supplied_skill() {
        for content in [None, Some("# Widget checks\nMeasure the width.")] {
            let rubric = skill_invoked_rubric("widget-audit", content);
            for heading in ["Iron Law", "Red Flags", "Gate Function"] {
                assert!(!rubric.contains(heading), "{rubric}");
            }
            assert_eq!(rubric.contains("# Widget checks"), content.is_some());
        }
    }

    #[test]
    fn fallback_rubric_labels_behavioral_influence_without_claiming_native_invocation() {
        let rubric = skill_invoked_rubric("mr-review", Some("# Review carefully"));
        assert!(rubric.contains("behavioral-influence fallback"), "{rubric}");
        assert!(
            rubric.contains("does not prove native invocation or access"),
            "{rubric}"
        );
        assert!(!rubric.contains("actually applied the skill"), "{rubric}");
    }

    #[test]
    fn exact_file_read_requires_a_successful_literal_path_match() {
        let staged = "/work/env/.agents/skills/target/SKILL.md";
        let signature = SkillEvidenceSignature::StagedFileRead {
            tools: vec!["read_file".to_string(), "view_file".to_string()],
        };
        let check = |name: &str, args: serde_json::Value, result: Option<serde_json::Value>| {
            check_skill_evidence_from_transcript(
                &[ToolInvocation {
                    name: name.to_string(),
                    args: Some(args),
                    result,
                    ordinal: 0,
                }],
                Some("target"),
                Some(staged),
                &signature,
            )
        };

        assert!(check(
            "read_file",
            json!({"path": staged}),
            Some(json!("---\nname: target\n---")),
        ));
        assert!(check(
            "view_file",
            json!({"file_path": staged}),
            Some(json!("ok")),
        ));
        assert!(check(
            "read_file",
            json!({"Path": staged}),
            Some(json!("ok")),
        ));
        assert!(check(
            "view_file",
            json!({"AbsolutePath": staged}),
            Some(json!("ok")),
        ));
        assert!(!check(
            "read_file",
            json!({"path": "/work/live/target/SKILL.md"}),
            Some(json!("ok")),
        ));
        assert!(!check(
            "read_file",
            json!({"path": staged}),
            Some(json!({"error": {"message": "not found"}})),
        ));
        assert!(!check("read_file", json!({"path": staged}), None));
        assert!(!check(
            "list_dir",
            json!({"path": staged}),
            Some(json!("ok"))
        ));
    }

    const SLUG: &str = "slow-powers-eval-1-with_skill__target";
    const STAGED_SKILL: &str =
        "/work/env/.claude/skills/slow-powers-eval-1-with_skill__target/SKILL.md";
    const RELATIVE_SKILL: &str = ".claude/skills/slow-powers-eval-1-with_skill__target/SKILL.md";

    fn vocabulary() -> ToolVocabulary {
        ToolVocabulary {
            shell_tools: vec!["Bash".to_string()],
            read_tools: vec!["Read".to_string()],
            ..Default::default()
        }
    }

    fn skill_tool_signature() -> SkillEvidenceSignature {
        SkillEvidenceSignature::Invocation {
            tool: "Skill".to_string(),
            arg: "skill".to_string(),
        }
    }

    fn call(
        name: &str,
        args: serde_json::Value,
        result: Option<serde_json::Value>,
        ordinal: u32,
    ) -> ToolInvocation {
        ToolInvocation {
            name: name.to_string(),
            args: Some(args),
            result,
            ordinal,
        }
    }

    fn bash(command: &str, ordinal: u32) -> ToolInvocation {
        call(
            "Bash",
            json!({"command": command}),
            Some(json!("---\nname: target")),
            ordinal,
        )
    }

    fn skill_use(
        invocations: &[ToolInvocation],
        signature: &SkillEvidenceSignature,
        vocabulary: &ToolVocabulary,
    ) -> Option<SkillUse> {
        skill_use_from_transcript(
            invocations,
            Some(SLUG),
            Some(STAGED_SKILL),
            signature,
            vocabulary,
        )
    }

    #[test]
    fn a_signature_match_is_reported_as_signature_even_when_a_read_also_exists() {
        let invocations = [
            bash(&format!("cat {RELATIVE_SKILL}"), 1),
            call("Skill", json!({"skill": SLUG}), Some(json!("ok")), 2),
        ];
        let used = skill_use(&invocations, &skill_tool_signature(), &vocabulary())
            .expect("the skill call counts");
        assert_eq!(used.via, SkillUseVia::Signature);
        assert_eq!(used.tool, "Skill");
        assert_eq!(used.ordinal, 2);
    }

    #[test]
    fn claude_shell_cat_of_the_staged_skill_is_a_staged_read() {
        let invocations = [
            bash("ls", 1),
            bash(&format!("git ls-files && cat {RELATIVE_SKILL}"), 3),
        ];
        let used = skill_use(&invocations, &skill_tool_signature(), &vocabulary())
            .expect("the cat counts as a read");
        assert_eq!(used.via, SkillUseVia::StagedRead);
        assert_eq!(used.tool, "Bash");
        assert_eq!(used.ordinal, 3);
    }

    #[test]
    fn claude_read_tool_of_the_exact_staged_path_is_a_staged_read() {
        let invocations = [call(
            "Read",
            json!({"file_path": STAGED_SKILL}),
            Some(json!("---\nname: target")),
            4,
        )];
        let used = skill_use(&invocations, &skill_tool_signature(), &vocabulary())
            .expect("the read counts");
        assert_eq!(used.via, SkillUseVia::StagedRead);
        assert_eq!(used.tool, "Read");
        assert_eq!(used.ordinal, 4);
    }

    #[test]
    fn a_read_of_a_sibling_reference_file_is_not_use() {
        let sibling =
            "/work/env/.claude/skills/slow-powers-eval-1-with_skill__target/references/x.md";
        let invocations = [
            call(
                "Read",
                json!({"file_path": sibling}),
                Some(json!("notes")),
                1,
            ),
            bash(&format!("cat {sibling}"), 2),
        ];
        assert!(skill_use(&invocations, &skill_tool_signature(), &vocabulary()).is_none());
    }

    #[test]
    fn a_file_tool_result_carrying_an_error_object_is_not_a_read() {
        let invocations = [call(
            "Read",
            json!({"file_path": STAGED_SKILL}),
            Some(json!({"error": {"message": "not found"}})),
            1,
        )];
        assert!(skill_use(&invocations, &skill_tool_signature(), &vocabulary()).is_none());
    }

    #[test]
    fn a_call_with_no_result_is_not_a_read() {
        let invocations = [
            call(
                "Bash",
                json!({"command": format!("cat {RELATIVE_SKILL}")}),
                None,
                1,
            ),
            call("Read", json!({"file_path": STAGED_SKILL}), None, 2),
        ];
        assert!(skill_use(&invocations, &skill_tool_signature(), &vocabulary()).is_none());
    }

    #[test]
    fn another_treatment_members_staged_path_is_not_use() {
        let other = ".claude/skills/slow-powers-eval-1-with_skill__other/SKILL.md";
        let invocations = [
            bash(&format!("cat {other}"), 1),
            call(
                "Read",
                json!({"file_path": format!("/work/env/{other}")}),
                Some(json!("---\nname: other")),
                2,
            ),
        ];
        assert!(skill_use(&invocations, &skill_tool_signature(), &vocabulary()).is_none());
    }

    #[test]
    fn antigravity_shell_cat_counts_when_its_file_read_signature_did_not_match() {
        let signature = SkillEvidenceSignature::StagedFileRead {
            tools: vec!["read_file".to_string()],
        };
        let antigravity = ToolVocabulary {
            shell_tools: vec!["run_command".to_string()],
            read_tools: vec!["read_file".to_string()],
            ..Default::default()
        };
        let invocations = [call(
            "run_command",
            json!({"CommandLine": format!("cat {RELATIVE_SKILL}")}),
            Some(json!("---\nname: target")),
            5,
        )];
        let used = skill_use(&invocations, &signature, &antigravity).expect("the cat counts");
        assert_eq!(used.via, SkillUseVia::StagedRead);
        assert_eq!(used.tool, "run_command");
        assert_eq!(used.ordinal, 5);
    }

    #[test]
    fn codex_relative_read_needs_exit_code_zero() {
        let signature = SkillEvidenceSignature::StagedPathAccess {
            tool: "command_execution".to_string(),
            command_arg: "command".to_string(),
            exit_code_arg: "exit_code".to_string(),
            read_commands: vec!["cat".to_string()],
        };
        let codex = ToolVocabulary {
            shell_tools: vec!["command_execution".to_string()],
            ..Default::default()
        };
        let read = |exit_code: i64| {
            [call(
                "command_execution",
                json!({"command": format!("cat {RELATIVE_SKILL}"), "exit_code": exit_code}),
                Some(json!("---\nname: target")),
                2,
            )]
        };

        // A relative path never satisfies the exact-path signature, so only the
        // loose scan can credit it.
        let used = skill_use(&read(0), &signature, &codex).expect("exit 0 counts");
        assert_eq!(used.via, SkillUseVia::StagedRead);
        assert!(skill_use(&read(1), &signature, &codex).is_none());
    }

    #[test]
    fn no_staged_path_means_no_read_scan() {
        let invocations = [bash(&format!("cat {RELATIVE_SKILL}"), 1)];
        assert!(
            skill_use_from_transcript(
                &invocations,
                Some(SLUG),
                None,
                &skill_tool_signature(),
                &vocabulary(),
            )
            .is_none()
        );
    }

    #[test]
    fn a_tool_with_no_declared_role_is_not_scanned() {
        let invocations = [call(
            "Mystery",
            json!({"command": format!("cat {RELATIVE_SKILL}")}),
            Some(json!("---\nname: target")),
            1,
        )];
        assert!(skill_use(&invocations, &skill_tool_signature(), &vocabulary()).is_none());
        let empty = ToolVocabulary::default();
        assert!(
            skill_use(
                &[bash(&format!("cat {RELATIVE_SKILL}"), 1)],
                &skill_tool_signature(),
                &empty
            )
            .is_none()
        );
    }

    #[test]
    fn staged_read_evidence_names_the_tool_ordinal_and_its_limit() {
        let used = SkillUse {
            via: SkillUseVia::StagedRead,
            tool: "Bash".to_string(),
            ordinal: 3,
        };
        assert_eq!(
            staged_read_evidence("hardening-plans", &used),
            "Skill 'hardening-plans' read from its staged SKILL.md (Bash, transcript ordinal 3); \
             the declared invocation signal did not match. Best-effort read evidence, weaker \
             than a host-reported invocation."
        );
    }
}
