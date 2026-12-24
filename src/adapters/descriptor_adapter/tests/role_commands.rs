//! Role-specific dispatch commands: which template a judge, a responder, and an eval agent run.

use super::{adapter_from, empty_env};
use crate::adapters::harness::HarnessAdapter;
use crate::adapters::registry::adapter_for;
use crate::core::{DispatchRole, Harness};
use std::collections::BTreeMap;

#[test]
fn role_commands_fall_back_to_the_exec_template() {
    let adapter = adapter_from(
        "label = \"demo\"\n\n[model]\nflag = \"--model\"\n\n[dispatch]\n\
             exec_template = \"demo run <eval-root>{model_arg} <outputs_dir>\"\n",
    );
    let expected = adapter
        .cli_exec_command(false, Some("m"), empty_env())
        .expect("exec_template renders");
    for role in [
        DispatchRole::Agent,
        DispatchRole::Judge,
        DispatchRole::Responder,
    ] {
        assert_eq!(
            adapter
                .cli_exec_command_for_role(role, Some("m"), empty_env())
                .as_deref(),
            Some(expected.as_str()),
            "{role:?} runs the exec template when it declares no role template"
        );
    }
}

#[test]
fn a_role_template_replaces_exec_template_for_its_own_role_only() {
    let adapter = adapter_from(
        "label = \"demo\"\n\n[dispatch]\n\
             exec_template = \"agent-run <eval-root>{model_arg}\"\n\
             judge_exec_template = \"judge-run <eval-root> <dispatch_prompt_path> > <outputs_dir>/e.jsonl\"\n",
    );
    let render = |role| {
        adapter
            .cli_exec_command_for_role(role, None, empty_env())
            .expect("a command renders")
    };
    let judge = render(DispatchRole::Judge);
    assert!(judge.contains("judge-run"), "{judge}");
    assert!(!judge.contains("agent-run"), "{judge}");
    for role in [DispatchRole::Responder, DispatchRole::Agent] {
        let command = render(role);
        assert!(command.contains("agent-run"), "{role:?}: {command}");
        assert!(!command.contains("judge-run"), "{role:?}: {command}");
    }
}

#[test]
fn role_commands_fill_the_model_and_act_mode_slots_and_keep_the_environment() {
    let adapter = adapter_from(
        r#"
label = "demo"
skills_dir = ".demo/skills"
config_dirs = [".demo"]

[tools]
write = ["file_change"]
shell = ["command_execution"]

[transcript]
events_filename = "demo-events.jsonl"
parser = "codex-items"

[model]
flag = "--model"

[dispatch]
exec_template = "demo{mode_args} <eval-root> <outputs_dir>"
responder_exec_template = "demo-responder{model_arg}{mode_args} <eval-root> <dispatch_prompt_path> <outputs_dir>"

[dispatch.env]
FOO = "1"

[conversation]
resume_exec_template = "demo resume{mode_args} --cd <eval-root> {session_arg} {prompt_arg} > <outputs_dir>/demo-events.jsonl"

[plan_mode]
plan_args = " --plan"
act_args = " --act"
"#,
    );
    let env = BTreeMap::from([("FOO".to_string(), "1".to_string())]);
    let command = adapter
        .cli_exec_command_for_role(DispatchRole::Responder, Some("small"), &env)
        .expect("the responder template renders");
    assert!(
        command.contains("demo-responder --model small --act"),
        "{command}"
    );
    for absent in ["--plan", "{mode_args}", "{guard_args}"] {
        assert!(!command.contains(absent), "{absent} in: {command}");
    }
    assert!(command.starts_with("(\nunset "), "{command}");
    assert!(command.contains("export FOO=1"), "{command}");
}

/// The flags that narrow a judge or responder session to one prompt-file read and one file write:
/// built-in tools `Read` and `Write` only, no skills, no MCP tools.
const LEAN_FLAGS: [&str; 3] = [
    "--tools=Read,Write",
    "--disable-slash-commands",
    "--strict-mcp-config",
];

#[test]
fn claude_code_judge_and_responder_commands_are_lean() {
    let adapter = adapter_for(Harness::resolve("claude-code").unwrap());
    let env = BTreeMap::from([(
        "ENABLE_CLAUDEAI_MCP_SERVERS".to_string(),
        "false".to_string(),
    )]);
    for role in [DispatchRole::Judge, DispatchRole::Responder] {
        let command = adapter
            .cli_exec_command_for_role(role, Some("opus"), &env)
            .expect("claude-code declares a command for every role");
        for expected in LEAN_FLAGS.into_iter().chain([
            " --permission-mode bypassPermissions",
            " --model opus",
            "<outputs_dir>/claude-events.jsonl",
            "export ENABLE_CLAUDEAI_MCP_SERVERS=false",
        ]) {
            assert!(
                command.contains(expected),
                "{role:?} lacks {expected}: {command}"
            );
        }
        assert!(!command.contains("{guard_args}"), "{role:?}: {command}");
    }
    let agent = adapter
        .cli_exec_command_for_role(DispatchRole::Agent, Some("opus"), &env)
        .expect("claude-code declares an agent command");
    for flag in LEAN_FLAGS {
        assert!(
            !agent.contains(flag),
            "the eval agent must keep {flag} off: {agent}"
        );
    }
}

#[test]
fn subject_stdin_does_not_change_role_or_resume_templates() {
    use crate::adapters::descriptor::InitialSubjectStdin;
    use crate::core::SessionMode;

    let adapter = adapter_from(
        r#"
label = "demo"

[tools]
write = ["file_change"]
shell = ["command_execution"]

[transcript]
events_filename = "demo-events.jsonl"
parser = "codex-items"

[model]
flag = "--model"

[dispatch]
exec_template = "base{mode_args}{model_arg}{guard_args} <dispatch_prompt_path> > <outputs_dir>/demo-events.jsonl"
responder_exec_template = "respond{mode_args}{model_arg} <eval-root> <dispatch_prompt_path> > <outputs_dir>/demo-events.jsonl"
guard_args = " --guard"

[dispatch.initial_subject]
stdin = "text"
exec_template = "inline{mode_args}{model_arg}{guard_args} > <outputs_dir>/demo-events.jsonl 2> <outputs_dir>/stderr.log"

[conversation]
resume_exec_template = "resume{mode_args}{model_arg}{guard_args} --cd <eval-root> {session_arg} {prompt_arg} > <outputs_dir>/demo-events.jsonl"

[plan_mode]
plan_args = " --plan"
act_args = " --act"
"#,
    );
    let env = BTreeMap::from([("FOO".into(), "subject".into())]);
    assert_eq!(
        adapter.initial_subject_stdin(),
        Some(InitialSubjectStdin::Text)
    );
    let inline = adapter
        .initial_subject_command(SessionMode::Plan, false, true, Some("small"), &env)
        .unwrap();
    for expected in [
        "export FOO=subject",
        "inline --plan --model small --guard",
        "> <outputs_dir>/demo-events.jsonl",
        "2> <outputs_dir>/stderr.log",
    ] {
        assert!(inline.contains(expected), "{inline}");
    }
    let probe = adapter.cli_exec_command(true, Some("small"), &env).unwrap();
    assert!(
        probe.contains("base --act --model small --guard <dispatch_prompt_path>"),
        "{probe}"
    );
    for (role, template) in [
        (DispatchRole::Agent, "base"),
        (DispatchRole::Judge, "base"),
        (DispatchRole::Responder, "respond"),
    ] {
        let command = adapter
            .cli_exec_command_for_role(role, Some("small"), &env)
            .unwrap();
        assert!(command.contains(" --act --model small"), "{command}");
        assert!(command.contains("<dispatch_prompt_path>"), "{command}");
        assert!(
            !command.contains("inline") && !command.contains("--guard"),
            "{command}"
        );
        assert!(command.contains(template), "{command}");
    }
    let resume = adapter
        .cli_resume_command_in_mode(SessionMode::Act, true, Some("small"), &env)
        .unwrap();
    assert!(
        resume.contains("resume --act --model small --guard"),
        "{resume}"
    );
    assert!(resume.contains("{session_arg} {prompt_arg}"), "{resume}");
}

#[test]
fn claude_opt_in_overlay_stays_on_initial_launch() {
    use crate::adapters::descriptor::{
        InitialSubjectStdin, finalize_descriptor, merge_descriptor_value, parse_descriptor_value,
    };
    use crate::adapters::registry::descriptor_value_for;
    use crate::core::{ObservationKind, SessionMode};

    let guide = include_str!("../../../../docs/guides/byoh.md");
    let stdin = guide
        .split_once("## Deliver the first subject prompt on stdin")
        .unwrap()
        .1;
    let overlays: Vec<_> = stdin
        .split("\n## ")
        .next()
        .unwrap()
        .split("```toml\n")
        .skip(1)
        .map(|block| block.split_once("```").unwrap().0)
        .collect();
    let [transport, opt_in] = overlays.as_slice() else {
        panic!("expected separate transport and self-entry overlays");
    };
    let harness = Harness::resolve("claude-code").unwrap();
    let base = adapter_for(harness);
    let layered = |overlay: &str| {
        let mut value = descriptor_value_for(harness).clone();
        merge_descriptor_value(
            &mut value,
            parse_descriptor_value(overlay, "byoh.md").unwrap(),
        );
        super::super::DescriptorAdapter::from_descriptor(
            finalize_descriptor(&value, "byoh.md").unwrap(),
        )
    };
    let transport = layered(transport);
    let opt_in = layered(opt_in);
    assert_eq!(base.initial_subject_stdin(), None);
    let env = empty_env();
    for (adapter, expected) in [(&transport, false), (&opt_in, true)] {
        assert_eq!(
            adapter.initial_subject_stdin(),
            Some(InitialSubjectStdin::ClaudeStreamJson)
        );
        assert!(
            adapter
                .observation_support()
                .kinds
                .contains(&ObservationKind::ModeChange)
        );
        for mode in [SessionMode::Act, SessionMode::Plan] {
            let command = adapter
                .initial_subject_command(mode, false, false, Some("opus"), env)
                .unwrap();
            assert_eq!(command.contains("--permission-prompt-tool stdio"), expected);
            assert_eq!(
                command.contains("--setting-sources project,local"),
                expected
            );
            for part in [
                "--input-format stream-json",
                "--permission-mode",
                "--model opus",
                "> <outputs_dir>/claude-events.jsonl",
                "2> <outputs_dir>/claude-stderr.log",
            ] {
                assert!(command.contains(part), "{command}");
            }
            assert_eq!(
                adapter.cli_resume_command_in_mode(mode, false, Some("opus"), env),
                base.cli_resume_command_in_mode(mode, false, Some("opus"), env),
            );
        }
        for role in [
            DispatchRole::Agent,
            DispatchRole::Judge,
            DispatchRole::Responder,
        ] {
            assert_eq!(
                adapter.cli_exec_command_for_role(role, None, env),
                base.cli_exec_command_for_role(role, None, env)
            );
        }
    }
    assert!(
        opt_in
            .initial_subject_command(SessionMode::Act, false, false, None, env)
            .unwrap()
            .contains(
                "--disallowed-tools ExitPlanMode AskUserQuestion SendToProject SendToProjectContext"
            )
    );
}

/// Only the agent under test has a user to ask, and only in an eval that opted in. Every other
/// Claude Code command keeps the text it had before the slot existed.
#[test]
fn claude_interaction_arguments_reach_only_the_agents_interactive_rounds() {
    use crate::core::SessionMode::{Act, Plan};

    let descriptor =
        crate::adapters::registry::descriptor_value_for(Harness::resolve("claude-code").unwrap());
    let adapter = super::super::DescriptorAdapter::from_descriptor(
        serde_json::from_value(descriptor.clone()).unwrap(),
    );
    let env = empty_env();
    let args = " --mcp-config <interaction_config> --permission-prompt-tool \
                mcp__eval-magic__decide --allow-dangerously-skip-permissions";

    for (mode, mode_args) in [
        (Act, " --permission-mode bypassPermissions"),
        (Plan, " --permission-mode plan"),
    ] {
        for (interactive, expected) in [(true, args), (false, "")] {
            let opening = format!("--verbose{mode_args}{expected} --model opus \\\n");
            for command in [
                adapter
                    .initial_subject_command(mode, interactive, false, Some("opus"), env)
                    .unwrap(),
                adapter
                    .resume_subject_command(mode, interactive, false, Some("opus"), env)
                    .unwrap(),
            ] {
                assert!(command.contains(&opening), "{mode:?}: {command}");
            }
        }
    }
    for role in [
        DispatchRole::Agent,
        DispatchRole::Judge,
        DispatchRole::Responder,
    ] {
        let command = adapter.cli_exec_command_for_role(role, None, env).unwrap();
        assert!(!command.contains("interaction"), "{command}");
        assert!(!command.contains("--mcp-config "), "{command}");
    }
}

#[test]
fn codex_plan_mode_requires_the_stock_interactive_subject_on_both_launches() {
    use crate::core::SessionMode::Plan;

    let descriptor =
        crate::adapters::registry::descriptor_value_for(Harness::resolve("codex").unwrap());
    let mut adapter = super::super::DescriptorAdapter::from_descriptor(
        serde_json::from_value(descriptor.clone()).unwrap(),
    );
    let env = empty_env();
    assert!(
        adapter
            .cli_exec_command_in_mode(Plan, false, None, env)
            .is_none()
    );
    let launches = |adapter: &super::super::DescriptorAdapter, interactive| {
        [
            adapter.initial_subject_command(Plan, interactive, false, None, env),
            adapter.resume_subject_command(Plan, interactive, false, None, env),
        ]
    };
    assert!(launches(&adapter, true).iter().all(Option::is_some));
    assert!(launches(&adapter, false).iter().all(Option::is_none));
    adapter.descriptor.dispatch.exec_template = Some("custom <eval-root>".into());
    assert!(launches(&adapter, true).iter().all(Option::is_none));
}
