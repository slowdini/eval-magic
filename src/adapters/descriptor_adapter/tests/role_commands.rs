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
