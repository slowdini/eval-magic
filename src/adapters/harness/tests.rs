//! Unit tests for the harness adapter API.

use super::*;
use crate::adapters::registry::adapter_for;
use crate::core::Harness;

// Cross-method invariants (guard/banner lockstep, hook-matcher ⊆
// vocabulary, slug ↔ naming rules, …) are enforced at descriptor load
// time in `descriptor::validation`; only per-value pins live here.

#[test]
fn detect_shadowed_skills_defaults_to_none_for_harnesses_without_a_preflight() {
    // Every built-in harness declares a shadow preflight today; a
    // descriptor without [shadow] (the baseline BYOH shape) gets none.
    let descriptor = crate::adapters::descriptor::load_descriptor(
        "label = \"demo\"\nskills_dir = \".demo/skills\"\nconfig_dirs = [\".demo\"]\n",
        "test.toml",
    )
    .unwrap();
    let adapter =
        crate::adapters::descriptor_adapter::DescriptorAdapter::from_descriptor(descriptor);
    assert_eq!(
        adapter.detect_shadowed_skills(Path::new("/nonexistent"), &["any-skill"]),
        None
    );
}

#[test]
fn has_dispatch_recipes_matches_the_readme_support_table() {
    assert!(adapter_for(Harness::resolve("antigravity").unwrap()).has_dispatch_recipes());
    assert!(adapter_for(Harness::resolve("claude-code").unwrap()).has_dispatch_recipes());
    assert!(adapter_for(Harness::resolve("codex").unwrap()).has_dispatch_recipes());
    assert!(adapter_for(Harness::resolve("opencode").unwrap()).has_dispatch_recipes());
}

#[test]
fn skills_dir_is_harness_native() {
    let root = Path::new("/repo");
    assert_eq!(
        adapter_for(Harness::resolve("antigravity").unwrap()).skills_dir(root),
        Some(root.join(".agents").join("skills"))
    );
    assert_eq!(
        adapter_for(Harness::resolve("claude-code").unwrap()).skills_dir(root),
        Some(root.join(".claude").join("skills"))
    );
    assert_eq!(
        adapter_for(Harness::resolve("codex").unwrap()).skills_dir(root),
        Some(root.join(".agents").join("skills"))
    );
    assert_eq!(
        adapter_for(Harness::resolve("opencode").unwrap()).skills_dir(root),
        Some(root.join(".opencode").join("skills"))
    );
}

#[test]
fn project_skill_dirs_include_cross_harness_roots_declared_by_the_descriptor() {
    let root = Path::new("/repo");
    assert_eq!(
        adapter_for(Harness::resolve("antigravity").unwrap()).project_skill_dirs(root),
        vec![
            root.join(".agents/skills"),
            root.join(".agent/skills"),
            root.join("_agents/skills"),
            root.join("_agent/skills"),
        ]
    );
    assert_eq!(
        adapter_for(Harness::resolve("claude-code").unwrap()).project_skill_dirs(root),
        vec![root.join(".claude/skills")]
    );
    assert_eq!(
        adapter_for(Harness::resolve("opencode").unwrap()).project_skill_dirs(root),
        vec![
            root.join(".opencode/skills"),
            root.join(".claude/skills"),
            root.join(".agents/skills"),
        ]
    );
}

#[test]
fn framework_ignore_paths_cover_the_staged_skills_the_guard_file_and_what_the_framework_owns() {
    assert_eq!(
        adapter_for(Harness::resolve("antigravity").unwrap()).framework_ignore_paths(),
        vec![
            "/.eval-magic-outputs/".to_string(),
            "/tmp/".to_string(),
            "/.agents/skills/".to_string(),
            "/.agents/hooks.json".to_string(),
        ]
    );
    assert_eq!(
        adapter_for(Harness::resolve("claude-code").unwrap()).framework_ignore_paths(),
        vec![
            "/.eval-magic-outputs/".to_string(),
            "/tmp/".to_string(),
            "/.claude/skills/".to_string(),
            "/.claude/settings.local.json".to_string(),
        ]
    );
    // A plugin-engine harness contributes its plugin file, not a hooks file.
    assert_eq!(
        adapter_for(Harness::resolve("opencode").unwrap()).framework_ignore_paths(),
        vec![
            "/.eval-magic-outputs/".to_string(),
            "/tmp/".to_string(),
            "/.opencode/skills/".to_string(),
            "/.opencode/plugins/slow-powers-eval-guard.js".to_string(),
        ]
    );
    assert_eq!(
        adapter_for(Harness::resolve("codex").unwrap()).framework_ignore_paths(),
        vec![
            "/.eval-magic-outputs/".to_string(),
            "/tmp/".to_string(),
            "/.agents/skills/".to_string(),
            "/.codex/hooks.json".to_string(),
        ]
    );
}

#[test]
fn framework_ignore_paths_omit_what_a_bare_descriptor_never_stages() {
    let descriptor =
        crate::adapters::descriptor::load_descriptor("label = \"bare\"\n", "test.toml").unwrap();
    let adapter =
        crate::adapters::descriptor_adapter::DescriptorAdapter::from_descriptor(descriptor);

    assert_eq!(
        adapter.framework_ignore_paths(),
        vec!["/.eval-magic-outputs/".to_string(), "/tmp/".to_string()]
    );
}

#[test]
fn only_codex_and_opencode_rewrite_frontmatter() {
    assert!(adapter_for(Harness::resolve("antigravity").unwrap()).rewrites_frontmatter_name());
    assert!(!adapter_for(Harness::resolve("claude-code").unwrap()).rewrites_frontmatter_name());
    assert!(adapter_for(Harness::resolve("codex").unwrap()).rewrites_frontmatter_name());
    assert!(adapter_for(Harness::resolve("opencode").unwrap()).rewrites_frontmatter_name());
}

#[test]
fn skill_invocation_signatures_are_harness_native() {
    // (tool name, slug-carrying arg) the `__skill_invoked` meta-check
    // matches; None routes the check to the LLM-judge fallback.
    assert_eq!(
        adapter_for(Harness::resolve("antigravity").unwrap()).transcript_skill_invocation(),
        None
    );
    assert_eq!(
        adapter_for(Harness::resolve("antigravity").unwrap()).transcript_skill_evidence(),
        Some(SkillEvidenceSignature::StagedFileRead {
            tools: vec!["read_file".to_string(), "view_file".to_string()],
        })
    );
    assert_eq!(
        adapter_for(Harness::resolve("claude-code").unwrap()).transcript_skill_invocation(),
        Some(("Skill".to_string(), "skill".to_string()))
    );
    assert_eq!(
        adapter_for(Harness::resolve("codex").unwrap()).transcript_skill_invocation(),
        None
    );
    assert_eq!(
        adapter_for(Harness::resolve("codex").unwrap()).transcript_skill_evidence(),
        Some(SkillEvidenceSignature::StagedPathAccess {
            tool: "command_execution".to_string(),
            command_arg: "command".to_string(),
            exit_code_arg: "exit_code".to_string(),
            read_commands: ["cat", "head", "sed", "tail"].map(str::to_string).to_vec(),
        })
    );
    assert_eq!(
        adapter_for(Harness::resolve("opencode").unwrap()).transcript_skill_invocation(),
        Some(("skill".to_string(), "name".to_string()))
    );
}

#[test]
fn claude_codex_and_opencode_surface_permission_denials() {
    // Each harness encodes a refused tool call differently, so detection is
    // opt-in per named reader. The three parser-backed built-ins select one
    // today; Cline's declarative extract tier cannot distinguish a refusal
    // from an ordinary tool error (a `cline-json` parser is the tracked
    // gap), and any future harness in that position leaves the default
    // `false` and reports nothing rather than guessing — `aggregate` then
    // raises no permission-denial warning.
    assert!(adapter_for(Harness::resolve("antigravity").unwrap()).surfaces_permission_denials());
    assert!(adapter_for(Harness::resolve("claude-code").unwrap()).surfaces_permission_denials());
    assert!(adapter_for(Harness::resolve("codex").unwrap()).surfaces_permission_denials());
    assert!(adapter_for(Harness::resolve("opencode").unwrap()).surfaces_permission_denials());
}

#[test]
fn a_deny_less_transcript_parses_no_denials_for_every_detecting_harness() {
    // "None reported" is a supported, distinguishable outcome — not an
    // error. Each detecting reader, given a transcript whose tool calls all
    // completed or failed for ordinary (non-permission) reasons, yields an
    // empty vec; the per-reader suites cover the false-positive guard.
    // Harnesses without a denial reader (Cline's declarative extract tier
    // cannot distinguish refusals) are skipped rather than expected to
    // detect.
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    std::fs::write(&path, "{\"type\":\"turn.completed\"}\n").unwrap();
    for harness in Harness::known() {
        let adapter = adapter_for(harness);
        if !adapter.surfaces_permission_denials() {
            continue;
        }
        assert_eq!(
            adapter.parse_permission_denials(&path).unwrap(),
            Vec::new(),
            "{harness:?} reported a denial from a denial-less transcript"
        );
    }
}

#[test]
fn only_claude_code_reports_a_session_surface_today() {
    // Claude Code's descriptor maps its `init` roster declaratively. Codex
    // reports only `thread_id` on `thread.started`, OpenCode's envelope
    // carries no roster at all, and Cline's `agent_event` stream has no
    // roster record either, so none of them can supply this evidence and
    // their shadow findings stay unverified rather than being wrongly
    // refuted.
    assert!(
        adapter_for(Harness::resolve("claude-code").unwrap()).surfaces_session_surface(),
        "claude-code's init event carries the surface"
    );
    for harness in ["antigravity", "cline", "codex", "opencode"] {
        assert!(
            !adapter_for(Harness::resolve(harness).unwrap()).surfaces_session_surface(),
            "{harness} transcripts carry no skill/plugin roster"
        );
    }
}

#[test]
fn a_surface_less_transcript_parses_to_none_for_every_harness() {
    // No roster in the capture must read as "no evidence" (`None`), never as
    // an empty surface — an empty surface would refute a live-source finding.
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("events.jsonl");
    std::fs::write(&path, "{\"type\":\"turn.completed\"}\n").unwrap();
    for harness in Harness::known() {
        assert_eq!(
            adapter_for(harness).parse_session_surface(&path).unwrap(),
            None,
            "{harness:?} invented a surface from a roster-less transcript"
        );
    }
}

#[test]
fn run_capabilities_capture_run_option_support_by_harness() {
    let antigravity = adapter_for(Harness::resolve("antigravity").unwrap()).run_capabilities();
    assert!(antigravity.supports_guard);
    assert!(antigravity.supports_bootstrap_with_no_stage);
    assert!(!antigravity.supports_stage_name_with_no_stage);

    let claude = adapter_for(Harness::resolve("claude-code").unwrap()).run_capabilities();
    assert!(claude.supports_guard);
    assert!(claude.supports_bootstrap_with_no_stage);
    assert!(claude.supports_stage_name_with_no_stage);

    let codex = adapter_for(Harness::resolve("codex").unwrap()).run_capabilities();
    assert!(codex.supports_guard);
    assert!(codex.supports_bootstrap_with_no_stage);
    assert!(!codex.supports_stage_name_with_no_stage);

    let opencode = adapter_for(Harness::resolve("opencode").unwrap()).run_capabilities();
    assert!(opencode.supports_guard);
    assert!(opencode.supports_bootstrap_with_no_stage);
    assert!(opencode.supports_stage_name_with_no_stage);
}

#[test]
fn guard_armed_message_is_harness_specific() {
    // The post-arm `--guard` banner names the harness's native hook surface,
    // so it lives behind the adapter rather than in generic run code.
    let claude = adapter_for(Harness::resolve("claude-code").unwrap())
        .guard_armed_message()
        .expect("claude code has a write guard");
    assert!(
        claude.contains(".claude/settings.local.json"),
        "claude banner names its hook file: {claude}"
    );

    let codex = adapter_for(Harness::resolve("codex").unwrap())
        .guard_armed_message()
        .expect("codex has a write guard");
    assert!(
        codex.contains(".codex/hooks.json"),
        "codex banner names its hook file: {codex}"
    );

    let opencode = adapter_for(Harness::resolve("opencode").unwrap())
        .guard_armed_message()
        .expect("opencode has a write guard");
    assert!(
        opencode.contains(".opencode/plugins/slow-powers-eval-guard.js"),
        "opencode banner names its plugin file: {opencode}"
    );
}

#[test]
fn staged_slug_default_and_opencode_override_preserve_the_prefix() {
    let prefix = "slow-powers-eval-";
    assert_eq!(
        adapter_for(Harness::resolve("claude-code").unwrap()).staged_slug(
            prefix,
            2,
            "with_skill",
            "my-skill"
        ),
        "slow-powers-eval-2-with_skill__my-skill"
    );
    assert_eq!(
        adapter_for(Harness::resolve("opencode").unwrap()).staged_slug(
            prefix,
            2,
            "with_skill",
            "my-skill"
        ),
        "slow-powers-eval-2-with-skill-my-skill"
    );
}

fn vocabulary() -> ToolVocabulary {
    ToolVocabulary {
        write_tools: vec!["Edit".into(), "Write".into(), "file_change".into()],
        patch_tools: vec!["apply_patch".into()],
        shell_tools: vec!["Bash".into(), "command_execution".into()],
        read_tools: vec![],
    }
}

#[test]
fn role_of_finds_the_role_declaring_each_name() {
    let vocabulary = vocabulary();
    assert_eq!(vocabulary.role_of("file_change"), Some(ToolRole::Write));
    assert_eq!(vocabulary.role_of("apply_patch"), Some(ToolRole::Patch));
    assert_eq!(
        vocabulary.role_of("command_execution"),
        Some(ToolRole::Shell)
    );
}

#[test]
fn role_of_is_none_for_a_name_the_vocabulary_does_not_declare() {
    // Codex declares no read tools, so a read-role name is unknown to it —
    // and an undeclared name must not be given an invented role.
    assert_eq!(vocabulary().role_of("Read"), None);
    assert_eq!(vocabulary().role_of("WebFetch"), None);
}

#[test]
fn names_in_lists_every_name_declared_for_the_role() {
    let vocabulary = vocabulary();
    assert_eq!(
        vocabulary.names_in(ToolRole::Shell),
        ["Bash", "command_execution"]
    );
    assert!(vocabulary.names_in(ToolRole::Read).is_empty());
}

#[test]
fn tool_role_renders_its_descriptor_spelling() {
    assert_eq!(ToolRole::Write.as_str(), "write");
    assert_eq!(ToolRole::Patch.as_str(), "patch");
    assert_eq!(ToolRole::Shell.as_str(), "shell");
    assert_eq!(ToolRole::Read.as_str(), "read");
}
