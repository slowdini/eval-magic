//! Unit tests for the generic descriptor-backed adapter.

mod role_commands;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use crate::adapters::harness::{CliDispatchContext, CliManifestContext, TokenUsageAggregation};
use crate::adapters::registry::adapter_for;
use crate::core::{AvailableSkill, Harness, SessionMode};

fn empty_env() -> &'static BTreeMap<String, String> {
    static EMPTY: LazyLock<BTreeMap<String, String>> = LazyLock::new(BTreeMap::new);
    &EMPTY
}

fn skill(name: &str, description: &str) -> AvailableSkill {
    AvailableSkill {
        name: name.into(),
        path: format!("/x/{name}/SKILL.md"),
        description: description.into(),
    }
}

fn adapter_from(toml_src: &str) -> super::DescriptorAdapter {
    super::DescriptorAdapter::from_descriptor(
        crate::adapters::descriptor::load_descriptor(toml_src, "test.toml").unwrap(),
    )
}

#[test]
fn exec_template_alone_yields_generic_dispatch_recipes() {
    use crate::adapters::harness::{CliManifestContext, HarnessAdapter};
    let adapter = adapter_from(
        "label = \"cool-custom-harness\"\n\n[dispatch]\nexec_template = \"cool-cli run <dispatch_prompt_path>{model_arg}\"\n",
    );
    let next = adapter.cli_next_steps(CliDispatchContext {
        guard: false,
        target_args: " --skill-dir /s --skill x",
        iteration: 3,
        agent_model: None,
        agent_env: empty_env(),
    });
    assert!(next.contains("cool-cli run"), "{next}");
    assert!(
        next.contains(
            "ingest --skill-dir /s --skill x --iteration 3 --harness cool-custom-harness"
        ),
        "{next}"
    );
    let manifest = adapter
        .cli_manifest_section(CliManifestContext {
            guard: false,
            agent_model: None,
            agent_env: empty_env(),
        })
        .expect("an exec template earns a generic manifest recipe")
        .join("\n");
    assert!(manifest.contains("cool-cli run"), "{manifest}");
    assert!(manifest.contains("configured transcript"), "{manifest}");
}

#[test]
fn descriptor_exposes_declared_live_source_isolation() {
    use crate::adapters::harness::HarnessAdapter;

    let default =
        adapter_from("label = \"default-shadow\"\n\n[shadow]\npreflight = \"claude-plugins\"\n");
    assert!(!default.isolates_live_sources());

    let isolated = adapter_from(
        "label = \"isolated-shadow\"\n\n[shadow]\npreflight = \"claude-plugins\"\n\
             isolates_live_sources = true\n",
    );
    assert!(isolated.isolates_live_sources());
}

#[test]
fn built_in_harnesses_render_native_resume_commands() {
    for harness in [
        Harness::resolve("antigravity").unwrap(),
        Harness::resolve("claude-code").unwrap(),
        Harness::resolve("codex").unwrap(),
        Harness::resolve("opencode").unwrap(),
    ] {
        let adapter = adapter_for(harness);
        assert!(
            adapter.has_conversation_resume(),
            "{} should support scripted follow-up turns",
            adapter.label()
        );
        let command = adapter
            .cli_resume_command(false, Some("test-model"), empty_env())
            .expect("built-in resume command");
        assert!(command.contains("<eval-root>"), "{command}");
        assert!(command.contains("<outputs_dir>"), "{command}");
        assert!(command.contains("{session_arg}"), "{command}");
        assert!(command.contains("{prompt_arg}"), "{command}");
        assert!(command.contains("test-model"), "{command}");
        assert!(!command.contains("{mode_args}"), "{command}");
    }
}

#[test]
fn codex_uses_last_cumulative_conversation_tokens_while_other_builtins_sum() {
    for name in ["antigravity", "codex"] {
        assert_eq!(
            adapter_for(Harness::resolve(name).unwrap()).conversation_token_usage_aggregation(),
            TokenUsageAggregation::Last,
            "{name}"
        );
    }
    for name in ["claude-code", "opencode"] {
        assert_eq!(
            adapter_for(Harness::resolve(name).unwrap()).conversation_token_usage_aggregation(),
            TokenUsageAggregation::Sum,
            "{name}"
        );
    }
}

#[test]
fn agent_dispatch_recipes_clear_inherited_git_routing_state() {
    let prelude = "unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY \
                       GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_COMMON_DIR GIT_CEILING_DIRECTORIES \
                       GIT_CONFIG GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS GIT_GRAFT_FILE \
                       GIT_IMPLICIT_WORK_TREE GIT_NO_REPLACE_OBJECTS GIT_PREFIX \
                       GIT_REPLACE_REF_BASE GIT_SHALLOW_FILE";
    for harness in [
        Harness::resolve("antigravity").unwrap(),
        Harness::resolve("claude-code").unwrap(),
        Harness::resolve("codex").unwrap(),
        Harness::resolve("opencode").unwrap(),
    ] {
        let adapter = adapter_for(harness);
        let exec = adapter.cli_exec_command(false, None, empty_env()).unwrap();
        assert!(exec.starts_with(prelude), "{exec}");
        let resume = adapter
            .cli_resume_command(false, None, empty_env())
            .unwrap();
        assert!(resume.starts_with(prelude), "{resume}");
        // The manifest quotes the same exec command, so it inherits the
        // prelude rather than carrying an indented copy of its own.
        let manifest = adapter
            .cli_manifest_section(CliManifestContext {
                guard: false,
                agent_model: None,
                agent_env: empty_env(),
            })
            .unwrap()
            .join("\n");
        assert!(manifest.contains(prelude), "{manifest}");
    }
}

#[test]
fn baseline_descriptor_yields_the_generic_handoff() {
    use crate::adapters::harness::{CliManifestContext, HarnessAdapter};
    let adapter = adapter_from("label = \"cool-custom-harness\"\n");
    let next = adapter.cli_next_steps(CliDispatchContext {
        guard: false,
        target_args: " --skill x",
        iteration: 1,
        agent_model: None,
        agent_env: empty_env(),
    });
    assert!(next.contains("not runner-ready"), "{next}");
    assert!(next.contains("[transcript]"), "{next}");
    assert!(
        next.contains("ingest --skill x --iteration 1 --harness cool-custom-harness"),
        "{next}"
    );
    assert!(
        adapter
            .cli_manifest_section(CliManifestContext {
                guard: false,
                agent_model: None,
                agent_env: empty_env(),
            })
            .is_none(),
        "the manifest's generic header already covers the no-recipe baseline"
    );
}

/// The command the runner spawns, not the hand-off text: `cli_next_steps`
/// names `eval-magic dispatch` now, so model and guard rendering is only
/// observable on the exec command itself.
fn exec_command(harness: Harness, guard: bool, agent_model: Option<&str>) -> String {
    adapter_for(harness)
        .cli_exec_command(guard, agent_model, empty_env())
        .expect("a built-in harness declares an exec template")
}

#[test]
fn exec_recipe_includes_model_only_when_declared() {
    let harness = Harness::resolve("claude-code").unwrap();
    let with = exec_command(harness, false, Some("opus"));
    assert!(with.contains("--model opus"), "{with}");
    let without = exec_command(harness, false, None);
    assert!(!without.contains("--model "), "{without}");
}

#[test]
fn codex_recipes_gate_hook_trust_on_guard() {
    let harness = Harness::resolve("codex").unwrap();
    let guarded = exec_command(harness, true, Some("gpt-5-mini"));
    assert!(
            guarded.contains(
                "codex --ask-for-approval never exec --skip-git-repo-check --cd <eval-root> --sandbox workspace-write --dangerously-bypass-hook-trust -m gpt-5-mini --json \\"
            ),
            "{guarded}"
        );
    let unguarded = exec_command(harness, false, None);
    assert!(
        !unguarded.contains("--dangerously-bypass-hook-trust"),
        "{unguarded}"
    );
}

#[test]
fn opencode_exec_recipe_carries_dir_build_agent_auto_and_the_model_flag() {
    let harness = Harness::resolve("opencode").unwrap();
    let with = exec_command(harness, false, Some("opencode/gpt-5-nano"));
    assert!(
            with.contains(
                "opencode run --dir <eval-root> --format json --agent build --auto -m opencode/gpt-5-nano \\"
            ),
            "{with}"
        );
    let without = exec_command(harness, false, None);
    assert!(
        without.contains("opencode run --dir <eval-root> --format json --agent build --auto \\"),
        "{without}"
    );
    assert!(!without.contains(" -m "), "{without}");
}

#[test]
fn claude_code_fills_mode_args_per_session_mode() {
    let adapter = adapter_for(Harness::resolve("claude-code").unwrap());
    let plan = adapter
        .cli_exec_command_in_mode(SessionMode::Plan, false, None, empty_env())
        .expect("claude-code declares plan mode");
    assert!(
        plan.contains("--verbose --permission-mode plan \\"),
        "{plan}"
    );
    let act = adapter
        .cli_exec_command_in_mode(SessionMode::Act, false, None, empty_env())
        .unwrap();
    assert!(
        act.contains("--verbose --permission-mode bypassPermissions \\"),
        "{act}"
    );
    assert_eq!(
        adapter.cli_exec_command(false, None, empty_env()).unwrap(),
        act,
        "the mode-less command is the act command every judge and probe dispatch uses"
    );
    let resume_plan = adapter
        .cli_resume_command_in_mode(SessionMode::Plan, false, None, empty_env())
        .unwrap();
    assert!(
        resume_plan.contains("--permission-mode plan"),
        "{resume_plan}"
    );
    let resume_act = adapter
        .cli_resume_command_in_mode(SessionMode::Act, false, None, empty_env())
        .unwrap();
    assert!(
        resume_act.contains("--permission-mode bypassPermissions"),
        "{resume_act}"
    );
    assert_eq!(
        adapter
            .cli_resume_command(false, None, empty_env())
            .unwrap(),
        resume_act
    );
    for command in [&plan, &act, &resume_plan, &resume_act] {
        assert!(!command.contains("{mode_args}"), "{command}");
    }
}

/// The plan agent asks before edits and headless asks are auto-rejected,
/// which is the read-only phase; `--auto` would approve them, so it is an
/// act-only argument.
#[test]
fn opencode_plan_phase_selects_the_plan_agent_without_auto() {
    let adapter = adapter_for(Harness::resolve("opencode").unwrap());
    let plan = adapter
        .cli_exec_command_in_mode(SessionMode::Plan, false, None, empty_env())
        .expect("opencode declares plan mode");
    assert!(plan.contains("--format json --agent plan \\"), "{plan}");
    assert!(!plan.contains("--auto"), "{plan}");
    let resume_plan = adapter
        .cli_resume_command_in_mode(SessionMode::Plan, false, None, empty_env())
        .unwrap();
    assert!(resume_plan.contains("--agent plan"), "{resume_plan}");
    assert!(!resume_plan.contains("--auto"), "{resume_plan}");
    let resume_act = adapter
        .cli_resume_command_in_mode(SessionMode::Act, false, None, empty_env())
        .unwrap();
    assert!(resume_act.contains("--agent build --auto"), "{resume_act}");
}

#[test]
fn plan_mode_capability_and_plan_file_follow_the_descriptor() {
    let claude = adapter_for(Harness::resolve("claude-code").unwrap());
    assert!(claude.has_plan_mode());
    let plan_file = claude
        .plan_file()
        .expect("Claude Code writes the plan it presents to a file");
    assert_eq!(plan_file.root, "~/.claude/plans");
    assert_eq!(plan_file.content_field, "content");

    let opencode = adapter_for(Harness::resolve("opencode").unwrap());
    assert!(opencode.has_plan_mode());
    assert!(opencode.plan_file().is_none());

    for label in ["codex", "cline"] {
        let adapter = adapter_for(Harness::resolve(label).unwrap());
        assert!(!adapter.has_plan_mode(), "{label}");
        assert!(adapter.plan_file().is_none(), "{label}");
        assert!(
            adapter
                .cli_exec_command_in_mode(SessionMode::Plan, false, None, empty_env())
                .is_none(),
            "{label} has no plan-mode command to render"
        );
        assert_eq!(
            adapter.cli_exec_command_in_mode(SessionMode::Act, false, None, empty_env()),
            adapter.cli_exec_command(false, None, empty_env()),
            "{label}: act mode is the only mode, so it is the plain command"
        );
    }
}

#[test]
fn skills_blocks_render_each_harness_native_shape() {
    let skills = vec![skill("zebra", "z skill"), skill("alpha", "a skill")];

    let claude = adapter_for(Harness::resolve("claude-code").unwrap())
        .render_available_skills_block(&skills);
    assert!(
        claude.starts_with("The following skills are available for use with the Skill tool:"),
        "{claude}"
    );
    assert!(claude.contains("\n- alpha: a skill"), "{claude}");

    let codex =
        adapter_for(Harness::resolve("codex").unwrap()).render_available_skills_block(&skills);
    assert!(codex.starts_with("## Skills"), "{codex}");
    assert!(
        codex.contains("- alpha: a skill (file: /x/alpha/SKILL.md)"),
        "{codex}"
    );

    let opencode =
        adapter_for(Harness::resolve("opencode").unwrap()).render_available_skills_block(&skills);
    assert!(opencode.starts_with("<available_skills>"), "{opencode}");
    assert!(opencode.ends_with("\n</available_skills>"), "{opencode}");
    assert!(opencode.contains("<name>alpha</name>"), "{opencode}");
    assert!(
        opencode.contains("<description>a skill</description>"),
        "{opencode}"
    );

    // Sorted by name in every shape, and empty renders empty.
    for harness in Harness::known() {
        let block = adapter_for(harness).render_available_skills_block(&skills);
        assert!(
            block.find("alpha").unwrap() < block.find("zebra").unwrap(),
            "{harness:?} sorts by name: {block}"
        );
        assert_eq!(adapter_for(harness).render_available_skills_block(&[]), "");
    }
}

#[test]
fn opencode_stage_name_rules_match_the_old_validator() {
    let adapter = adapter_for(Harness::resolve("opencode").unwrap());
    assert!(adapter.validate_stage_name("valid-name-2").is_ok());
    for invalid in [
        "Invalid_Name",
        "double--hyphen",
        "-leading",
        "trailing-",
        "",
    ] {
        let err = adapter
            .validate_stage_name(invalid)
            .expect_err("name should be rejected");
        assert!(
            err.contains(&format!("OpenCode skill name \"{invalid}\" is invalid")),
            "{err}"
        );
    }
    assert!(adapter.validate_stage_name(&"a".repeat(64)).is_ok());
    assert!(adapter.validate_stage_name(&"a".repeat(65)).is_err());
}
