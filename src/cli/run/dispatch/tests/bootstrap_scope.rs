//! `run --bootstrap-scope treatment`: only a condition that loads the treatment skill set
//! receives the `--bootstrap` file. A skill-free arm reads exactly as it would without one.

use super::*;

use std::fs;

use crate::core::BootstrapScope;

fn skill_free_prompt(bootstrap: Option<&str>, scope: BootstrapScope, neutral: bool) -> String {
    build_dispatch_task(&DispatchTaskOpts {
        condition: "without_skill",
        staged_skill_slug: None,
        eval_root: Some("/tmp/env"),
        bootstrap_content: bootstrap,
        bootstrap_scope: scope,
        neutral_prompt: neutral,
        ..base_opts()
    })
    .unwrap()
    .dispatch_prompt
}

#[test]
fn treatment_scope_leaves_a_skill_free_arm_as_if_no_bootstrap_was_given() {
    for neutral in [false, true] {
        let scoped = skill_free_prompt(Some("BOOT-LOADED"), BootstrapScope::Treatment, neutral);
        let unbootstrapped = skill_free_prompt(None, BootstrapScope::All, neutral);
        assert_eq!(scoped, unbootstrapped, "neutral={neutral}");
        assert!(!scoped.contains("<session-start-context>"), "{scoped}");
        assert!(!scoped.contains("BOOT-LOADED"), "{scoped}");
    }
}

#[test]
fn all_scope_still_reaches_a_skill_free_arm() {
    let prompt = skill_free_prompt(Some("BOOT-LOADED"), BootstrapScope::All, false);
    assert!(
        prompt.starts_with("<session-start-context>"),
        "unexpected start:\n{prompt}"
    );
    assert!(prompt.contains("BOOT-LOADED"), "{prompt}");
}

#[test]
fn treatment_scope_still_reaches_the_staged_treatment_arm() {
    let prompt = build_dispatch_task(&DispatchTaskOpts {
        bootstrap_content: Some("BOOT-LOADED"),
        bootstrap_scope: BootstrapScope::Treatment,
        ..base_opts()
    })
    .unwrap()
    .dispatch_prompt;
    assert!(
        prompt.starts_with("<session-start-context>"),
        "unexpected start:\n{prompt}"
    );
    assert!(prompt.contains("BOOT-LOADED"), "{prompt}");
}

#[test]
fn treatment_scope_reaches_an_inlined_no_stage_treatment_arm() {
    let tmp = tempfile::TempDir::new().unwrap();
    let skill_file = tmp.path().join("foo").join("SKILL.md");
    fs::create_dir_all(skill_file.parent().unwrap()).unwrap();
    fs::write(&skill_file, "---\nname: foo\n---\nINLINE-BODY\n").unwrap();
    let skill_file = skill_file.to_string_lossy().into_owned();

    let prompt = build_dispatch_task(&DispatchTaskOpts {
        skill_path: Some(&skill_file),
        staged_skill_slug: None,
        bootstrap_content: Some("BOOT-LOADED"),
        bootstrap_scope: BootstrapScope::Treatment,
        ..base_opts()
    })
    .unwrap()
    .dispatch_prompt;
    assert!(prompt.contains("BOOT-LOADED"), "{prompt}");
    assert!(prompt.contains("INLINE-BODY"), "{prompt}");
}

#[test]
fn treatment_scope_skips_the_empty_multi_skill_control_and_reaches_the_treatment() {
    let names = ["a".to_string(), "b".to_string()];
    let roster = [
        ConditionSkill {
            name: "a".into(),
            skill_path: "/x/a/SKILL.md".into(),
            staged_skill_slug: Some("a".into()),
            staged_skill_path: None,
        },
        ConditionSkill {
            name: "b".into(),
            skill_path: "/x/b/SKILL.md".into(),
            staged_skill_slug: Some("b".into()),
            staged_skill_path: None,
        },
    ];
    let prompt = |skills: &[ConditionSkill], bootstrap, scope| {
        build_dispatch_task(&DispatchTaskOpts {
            staged_skill_slug: None,
            skills: Some(skills),
            treatment_names: Some(&names),
            bootstrap_content: bootstrap,
            bootstrap_scope: scope,
            ..base_opts()
        })
        .unwrap()
        .dispatch_prompt
    };

    let control = prompt(&[], Some("BOOT-LOADED"), BootstrapScope::Treatment);
    assert_eq!(control, prompt(&[], None, BootstrapScope::All));
    assert!(!control.contains("<session-start-context>"), "{control}");

    let treatment = prompt(&roster, Some("BOOT-LOADED"), BootstrapScope::Treatment);
    assert!(treatment.contains("BOOT-LOADED"), "{treatment}");
}
