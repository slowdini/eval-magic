use super::*;

use std::fs;

fn framed_treatment_opts<'a>() -> DispatchTaskOpts<'a> {
    DispatchTaskOpts {
        staged_skill_slug: Some("foo"),
        staged_skill_path: Some("/x/foo/SKILL.md"),
        files: vec!["src/a.rs".to_string()],
        eval_root: Some("/tmp/env"),
        available_skills: vec![skill("foo", "the foo skill")],
        plan_text: Some("PLAN-TEXT"),
        ..base_opts()
    }
}

fn condition_skill(name: &str) -> ConditionSkill {
    ConditionSkill {
        name: name.into(),
        skill_path: format!("/x/{name}/SKILL.md"),
        staged_skill_slug: Some(name.into()),
        staged_skill_path: Some(format!("/e/.claude/skills/{name}/SKILL.md")),
    }
}

#[test]
fn neutral_prompt_omits_framing_overlay_list_and_identifier_for_every_harness() {
    for harness in Harness::known() {
        let prompt = build_dispatch_task(&DispatchTaskOpts {
            neutral_prompt: true,
            harness,
            ..framed_treatment_opts()
        })
        .unwrap()
        .dispatch_prompt;

        for omitted in [
            "skill evaluation framework",
            "do NOT optimize",
            "Codebase overlay files",
            "src/a.rs",
            "registered under the identifier",
            "read the skill from",
            "No skill is loaded",
        ] {
            assert!(
                !prompt.contains(omitted),
                "{harness:?} neutral prompt still has {omitted:?}:\n{prompt}"
            );
        }
        for kept in [
            "the foo skill",
            "Task environment: /tmp/env",
            "Instructions:",
            "PLAN-TEXT",
            "User request:\ndo the thing",
        ] {
            assert!(
                prompt.contains(kept),
                "{harness:?} neutral prompt lost {kept:?}:\n{prompt}"
            );
        }
    }
}

#[test]
fn default_prompt_still_carries_framing_overlay_list_and_identifier() {
    let prompt = build_dispatch_task(&DispatchTaskOpts {
        bootstrap_content: Some("BOOT"),
        ..framed_treatment_opts()
    })
    .unwrap()
    .dispatch_prompt;

    for kept in [
        "skill evaluation framework",
        "Codebase overlay files:\n  - src/a.rs",
        "registered under the identifier",
        "read the skill from",
        "<session-start-context>\nBOOT\n</session-start-context>",
    ] {
        assert!(
            prompt.contains(kept),
            "default prompt lost {kept:?}:\n{prompt}"
        );
    }
}

#[test]
fn neutral_skill_free_arm_with_no_inventory_starts_at_the_task_environment() {
    let prompt = build_dispatch_task(&DispatchTaskOpts {
        staged_skill_slug: None,
        eval_root: Some("/tmp/env"),
        neutral_prompt: true,
        ..base_opts()
    })
    .unwrap()
    .dispatch_prompt;

    assert!(
        prompt.starts_with("Task environment: /tmp/env\n"),
        "unexpected start:\n{prompt}"
    );
    assert!(!prompt.contains("No skill is loaded"), "{prompt}");
    assert!(!prompt.contains("\n\n\n"), "doubled blank line:\n{prompt}");
}

#[test]
fn neutral_prompt_keeps_the_inlined_skill_for_no_stage() {
    let tmp = tempfile::TempDir::new().unwrap();
    let skill_dir = tmp.path().join("foo");
    fs::create_dir_all(&skill_dir).unwrap();
    let skill_file = skill_dir.join("SKILL.md");
    fs::write(&skill_file, "---\nname: foo\n---\nINLINE-BODY\n").unwrap();
    let skill_file = skill_file.to_string_lossy().into_owned();

    let prompt = build_dispatch_task(&DispatchTaskOpts {
        skill_path: Some(&skill_file),
        staged_skill_slug: None,
        eval_root: Some("/tmp/env"),
        neutral_prompt: true,
        ..base_opts()
    })
    .unwrap()
    .dispatch_prompt;

    assert!(
        prompt.starts_with("The following skill is loaded into your operating guidelines."),
        "unexpected start:\n{prompt}"
    );
    assert!(prompt.contains("<skill name=\"foo\">"), "{prompt}");
    assert!(
        prompt.contains("</skill>\n\nTask environment: /tmp/env"),
        "{prompt}"
    );
}

#[test]
fn neutral_prompt_list_treatment_names_no_identifiers() {
    let roster = [condition_skill("a"), condition_skill("b")];
    let list_opts = |neutral_prompt| DispatchTaskOpts {
        skills: Some(&roster),
        staged_skill_slug: None,
        eval_root: Some("/tmp/env"),
        neutral_prompt,
        ..base_opts()
    };

    let neutral = build_dispatch_task(&list_opts(true))
        .unwrap()
        .dispatch_prompt;
    assert!(
        !neutral.contains("registered under the identifier"),
        "{neutral}"
    );
    assert!(!neutral.contains("read the skill from"), "{neutral}");

    let framed = build_dispatch_task(&list_opts(false))
        .unwrap()
        .dispatch_prompt;
    assert_eq!(
        framed.matches("registered under the identifier").count(),
        2,
        "{framed}"
    );
}

#[test]
fn neutral_bootstrap_keeps_the_tags_and_the_content_only() {
    let prompt = build_dispatch_task(&DispatchTaskOpts {
        bootstrap_content: Some("BOOT-LOADED\n"),
        neutral_prompt: true,
        ..framed_treatment_opts()
    })
    .unwrap()
    .dispatch_prompt;

    assert!(
        prompt.starts_with("<session-start-context>\nBOOT-LOADED\n</session-start-context>\n"),
        "unexpected start:\n{prompt}"
    );
    assert!(!prompt.contains("loaded at session start"), "{prompt}");
    assert!(!prompt.contains("SessionStart hook"), "{prompt}");
}
