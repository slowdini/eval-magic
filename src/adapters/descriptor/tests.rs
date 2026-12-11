//! Unit tests for harness descriptor files.

use super::*;
use crate::adapters::capabilities::TranscriptParser;

fn load(toml_src: &str) -> Result<HarnessDescriptor, DescriptorError> {
    load_descriptor(toml_src, "test.toml")
}

fn err_of(toml_src: &str) -> String {
    load(toml_src)
        .expect_err("descriptor should be rejected")
        .to_string()
}

const MINIMAL: &str = r#"
label = "demo"
skills_dir = ".demo/skills"
config_dirs = [".demo"]
"#;

const GUARDED: &str = r#"
label = "demo"
skills_dir = ".demo/skills"
config_dirs = [".demo"]

[run]
supports_guard = true

[tools]
write = ["Edit", "MultiEdit", "NotebookEdit", "Write"]
shell = ["Bash"]

[guard]
hooks_file = ".demo/hooks.json"
matcher = "Write|Edit|MultiEdit|NotebookEdit|Bash"
command_template = '"{exe}" guard-hook --harness demo "{marker}"'
hook_entry = '{"matcher":"{matcher}","hooks":[{"type":"command","command":"{command}"}]}'
verdict_template = '{"decision":"block","reason":"{reason}"}'
armed_message = "guard armed"
"#;

/// A descriptor whose transcript ingest is the declarative extract tier.
const EXTRACTED: &str = r#"
label = "demo"
skills_dir = ".demo/skills"
config_dirs = [".demo"]

[tools]
write = ["file_change"]
shell = ["command_execution"]

[transcript]
events_filename = "demo-events.jsonl"
permission_denials_parser = "codex-items"

[transcript.extract.session_surface]
where = { type = "system", subtype = "init" }
skills_field = "skills"

[transcript.extract.tools]
where = { type = "item.completed" }
item = "item"
name_field = "type"
skip_names = ["agent_message"]
args_omit = ["id", "type", "output"]
result_coalesce = ["output"]

[transcript.extract.final_text]
where = { type = "item.completed", "item.type" = "agent_message" }
field = "item.text"

[transcript.extract.tokens]
where = { type = "turn.completed" }
sum = ["usage.input_tokens", "usage.output_tokens"]
subtract = ["usage.cached_input_tokens"]

[transcript.extract.duration]
timestamp_spread = "timestamp"
"#;

#[test]
fn extract_descriptor_loads_and_reserializes_to_loadable_toml() {
    let d = load(EXTRACTED).unwrap();
    let transcript = d.transcript.as_ref().expect("transcript section loads");
    assert!(transcript.parser.is_none());
    assert!(transcript.extract.is_some());
    assert_eq!(
        transcript.permission_denials_parser,
        Some(TranscriptParser::CodexItems)
    );

    // `harness show` re-serializes resolved descriptors to TOML; the
    // extract tier must survive the round trip.
    let shown = toml::to_string(&d).expect("descriptor re-serializes");
    let reloaded = load(&shown).unwrap();
    let extract = reloaded.transcript.unwrap().extract.unwrap();
    assert_eq!(
        extract
            .session_surface
            .as_ref()
            .and_then(|surface| surface.skills_field.as_deref()),
        Some("skills")
    );
    let tokens = extract.tokens.unwrap();
    assert_eq!(
        tokens.sum,
        vec!["usage.input_tokens", "usage.output_tokens"]
    );
    assert_eq!(tokens.subtract, vec!["usage.cached_input_tokens"]);
    assert_eq!(
        extract
            .tools
            .unwrap()
            .r#where
            .get("type")
            .map(String::as_str),
        Some("item.completed")
    );
}

#[test]
fn usage_extract_survives_the_toml_round_trip() {
    let d = load(&format!(
        "{EXTRACTED}\n[transcript.extract.usage]\nwhere = {{ type = \"turn.completed\" }}\n\
             input_tokens = \"usage.input_tokens\"\ninput_includes_cache_read = true\n\
             cache_read_tokens = \"usage.cached_input_tokens\"\n"
    ))
    .unwrap();

    let shown = toml::to_string(&d).expect("descriptor re-serializes");
    let usage = load(&shown)
        .unwrap()
        .transcript
        .unwrap()
        .extract
        .unwrap()
        .usage
        .expect("the usage table survives the round trip");
    assert_eq!(usage.input_tokens.as_deref(), Some("usage.input_tokens"));
    assert_eq!(
        usage.cache_read_tokens.as_deref(),
        Some("usage.cached_input_tokens")
    );
    assert!(usage.input_includes_cache_read);
}

#[test]
fn transcript_section_dispatches_parse_to_the_extract_engine() {
    let transcript = load(EXTRACTED).unwrap().transcript.unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("demo-events.jsonl");
    std::fs::write(
            &path,
            concat!(
                r#"{"type":"item.completed","item":{"id":"i1","type":"command_execution","command":"ls","output":"ok"}}"#,
                "\n",
                r#"{"type":"item.completed","item":{"id":"i2","type":"agent_message","text":"Done."}}"#,
                "\n",
            ),
        )
        .unwrap();

    let invocations = transcript.parse(&path).unwrap();
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0].name, "command_execution");

    let full = transcript.parse_full(&path).unwrap();
    assert_eq!(full.final_text, Some("Done.".into()));
    assert_eq!(full.tool_invocations.len(), 1);
}

#[test]
fn minimal_descriptor_loads() {
    let d = load(MINIMAL).unwrap();
    assert_eq!(d.label, "demo");
    assert_eq!(d.skills_dir.as_deref(), Some(".demo/skills"));
    assert_eq!(d.config_dirs, vec![".demo".to_string()]);
    // Section defaults match the trait defaults.
    assert!(!d.run.supports_guard);
    assert!(d.run.supports_bootstrap_with_no_stage);
    assert!(d.run.supports_stage_name_with_no_stage);
    assert!(!d.staging.rewrites_frontmatter_name);
    assert!(d.guard.is_none());
    assert!(d.transcript.is_none());
}

#[test]
fn additional_project_skill_dirs_load_and_reserialize() {
    let d = load(
        "label = \"demo\"\nskills_dir = \".demo/skills\"\n\
             additional_project_skill_dirs = [\".claude/skills\", \".agents/skills\"]\n\
             config_dirs = [\".demo\", \".claude\", \".agents\"]\n",
    )
    .unwrap();

    assert_eq!(
        d.additional_project_skill_dirs,
        vec![".claude/skills", ".agents/skills"]
    );
    let shown = toml::to_string(&d).unwrap();
    assert!(shown.contains("additional_project_skill_dirs"), "{shown}");
}

#[test]
fn rejects_config_dirs_missing_an_additional_project_skill_parent() {
    let error = err_of(
        "label = \"demo\"\nskills_dir = \".demo/skills\"\n\
             additional_project_skill_dirs = [\".claude/skills\"]\n\
             config_dirs = [\".demo\"]\n",
    );

    assert!(error.contains(".claude"), "{error}");
    assert!(error.contains("additional project skill"), "{error}");
}

#[test]
fn rejects_additional_project_skill_dirs_without_a_native_skills_dir() {
    let error = err_of(
        "label = \"demo\"\nadditional_project_skill_dirs = [\".claude/skills\"]\n\
             config_dirs = [\".claude\"]\n",
    );

    assert!(error.contains("additional_project_skill_dirs"), "{error}");
    assert!(error.contains("skills_dir"), "{error}");
}

#[test]
fn rejects_project_skill_dirs_that_escape_or_duplicate_the_native_root() {
    for additional in [
        "../skills",
        "/tmp/skills",
        ".claude/../skills",
        ".demo/skills",
    ] {
        let error = err_of(&format!(
            "{MINIMAL}\nadditional_project_skill_dirs = [\"{additional}\"]\n"
        ));
        assert!(error.contains("project skill"), "{additional}: {error}");
    }
}

#[test]
fn rejects_backslash_separated_project_skill_dirs() {
    let error = err_of(
        "label = \"demo\"\nskills_dir = \".demo/skills\"\n\
             additional_project_skill_dirs = [\".claude\\\\skills\"]\n\
             config_dirs = [\".demo\", \".claude\\\\skills\"]\n",
    );

    assert!(error.contains("`/`-separated"), "{error}");
}

#[test]
fn dispatch_environment_loads_and_reserializes() {
    let d = load(&format!(
        "{MINIMAL}\n[dispatch.env]\nTZ = \"UTC\"\nEMPTY = \"\"\n"
    ))
    .unwrap();
    assert_eq!(d.dispatch.env["TZ"], "UTC");
    assert_eq!(d.dispatch.env["EMPTY"], "");

    let shown = toml::to_string(&d).unwrap();
    assert!(shown.contains("[dispatch.env]"), "{shown}");
    assert!(shown.contains("TZ = \"UTC\""), "{shown}");
}

#[test]
fn shadow_live_source_isolation_loads_and_reserializes() {
    let d = load(&format!(
        "{MINIMAL}\n[shadow]\npreflight = \"claude-plugins\"\n\
             isolates_live_sources = true\n"
    ))
    .unwrap();
    assert!(
        d.shadow
            .as_ref()
            .expect("shadow section loads")
            .isolates_live_sources
    );

    let shown = toml::to_string(&d).unwrap();
    assert!(shown.contains("isolates_live_sources = true"), "{shown}");
}

#[test]
fn shadow_isolation_without_a_resolved_preflight_is_rejected() {
    let error = err_of("label = \"demo\"\n\n[shadow]\nisolates_live_sources = true\n");
    assert!(error.contains("preflight"), "{error}");
}

#[test]
fn dispatch_environment_rejects_unsafe_names_and_git_routing() {
    for name in ["BAD-NAME", "GIT_DIR", "GIT_WORK_TREE"] {
        let error = err_of(&format!(
            "{MINIMAL}\n[dispatch.env]\n\"{name}\" = \"value\"\n"
        ));
        assert!(error.contains(name), "{name}: {error}");
    }
}

#[test]
fn guarded_descriptor_loads() {
    let d = load(GUARDED).unwrap();
    assert!(d.run.supports_guard);
    let guard = d.guard.expect("guard section loads");
    assert_eq!(guard.engine, GuardEngine::JsonHooks);
    assert_eq!(guard.hooks_file.as_deref(), Some(".demo/hooks.json"));
    assert_eq!(
        guard.matcher.as_deref(),
        Some("Write|Edit|MultiEdit|NotebookEdit|Bash")
    );
    assert_eq!(
        guard.command_template.as_deref(),
        Some(r#""{exe}" guard-hook --harness demo "{marker}""#)
    );
    assert_eq!(guard.plugin_file, None);
    assert_eq!(guard.armed_message, "guard armed");
}

#[test]
fn label_only_descriptor_loads_as_baseline() {
    let d = load("label = \"demo\"\n").unwrap();
    assert_eq!(d.label, "demo");
    assert!(d.skills_dir.is_none(), "no skills dir declared");
    assert!(d.config_dirs.is_empty());
    assert!(!d.run.supports_guard);
}

#[test]
fn rejects_staging_without_skills_dir() {
    let err = err_of("label = \"demo\"\n\n[staging]\nsurface_phrase = \"skill\"\n");
    assert!(err.contains("staging"), "{err}");
    assert!(err.contains("skills_dir"), "{err}");
}

#[test]
fn rejects_guard_without_skills_dir() {
    let toml = &GUARDED.replace("skills_dir = \".demo/skills\"\n", "");
    let err = err_of(toml);
    assert!(err.contains("guard"), "{err}");
    assert!(err.contains("skills_dir"), "{err}");
}

#[test]
fn embedded_descriptors_load_and_validate() {
    for (source, toml_src) in EMBEDDED_DESCRIPTORS {
        let d = load_descriptor(toml_src, source)
            .unwrap_or_else(|e| panic!("embedded descriptor {source} is invalid: {e}"));
        assert!(!d.label.is_empty());
    }
}

#[test]
fn rejects_invalid_toml_syntax() {
    let err = err_of("label = ");
    assert!(err.contains("test.toml"), "{err}");
    assert!(err.contains("invalid TOML"), "{err}");
}

#[test]
fn rejects_unknown_top_level_field() {
    let err = err_of(&format!("{MINIMAL}\nmystery = true\n"));
    assert!(err.contains("harness-descriptor schema"), "{err}");
}

#[test]
fn rejects_non_kebab_case_label() {
    let err = err_of(&MINIMAL.replace("\"demo\"", "\"Not_Kebab\""));
    assert!(err.contains("harness-descriptor schema"), "{err}");
}

/// Migration canary: the pre-#137 named-engine shape must fail the schema
/// gate. #155 reintroduced `engine` as a two-variant discriminator
/// (`json-hooks`/`opencode-plugin`), so the retired `claude-hooks` name
/// now fails the enum — a stale `engine = "..."` line is still caught
/// with a schema message instead of silently ignored.
#[test]
fn rejects_the_retired_guard_engine_field() {
    let err = err_of(&GUARDED.replace(
        "hooks_file = \".demo/hooks.json\"",
        "engine = \"claude-hooks\"",
    ));
    assert!(err.contains("harness-descriptor schema"), "{err}");
}

#[test]
fn rejects_the_retired_capture_prefix_field() {
    let err = err_of(&format!(
        "{MINIMAL}\n[dispatch]\ncapture_prefix = \"demo\"\n"
    ));
    assert!(err.contains("capture_prefix"), "{err}");
    assert!(err.contains("harness-descriptor schema"), "{err}");
}

#[test]
fn merge_deep_merges_tables_and_replaces_scalars_and_arrays() {
    let mut base: serde_json::Value = toml::from_str(
        r#"
label = "demo"
config_dirs = [".demo"]

[model]
flag = "--model"

[dispatch]
exec_template = "demo run"

[dispatch.env]
KEEP = "base"
TZ = "UTC"
"#,
    )
    .unwrap();
    let overlay: serde_json::Value = toml::from_str(
        r#"
label = "demo"
config_dirs = [".other"]

[model]
flag = "--model-x"

[dispatch.env]
ADDED = "overlay"
TZ = "America/Los_Angeles"
"#,
    )
    .unwrap();
    merge_descriptor_value(&mut base, overlay);
    // Nested-table scalar replaced; sibling table untouched; array replaced
    // wholesale (no element-wise merge).
    assert_eq!(base["model"]["flag"], "--model-x");
    assert_eq!(base["dispatch"]["exec_template"], "demo run");
    assert_eq!(base["dispatch"]["env"]["KEEP"], "base");
    assert_eq!(base["dispatch"]["env"]["ADDED"], "overlay");
    assert_eq!(
        base["dispatch"]["env"]["TZ"], "America/Los_Angeles",
        "later descriptor layers override environment keys individually"
    );
    assert_eq!(base["config_dirs"], serde_json::json!([".other"]));
}

#[test]
fn finalize_names_every_contributing_file_on_invariant_breaks() {
    // A merged value violating an invariant reports the provenance chain,
    // not a single path.
    let value: serde_json::Value =
        toml::from_str("label = \"demo\"\nskills_dir = \".demo/skills\"\n").unwrap();
    let err = finalize_descriptor(&value, "base.toml (built-in) + overlay.toml (project)")
        .expect_err("missing config_dirs parent should be rejected")
        .to_string();
    assert!(
        err.contains("base.toml (built-in) + overlay.toml (project)"),
        "{err}"
    );
}

#[test]
fn subst_replaces_tokens_and_passes_unknown_through() {
    let out = subst(
        "run {exec} with ${JOBS:-4} and -I{} on {exec}",
        &[("exec", "demo-cmd")],
    );
    assert_eq!(out, "run demo-cmd with ${JOBS:-4} and -I{} on demo-cmd");
}

#[test]
fn subst_does_not_rescan_substituted_values() {
    let out = subst("{a} {b}", &[("a", "holds-{b}"), ("b", "second")]);
    assert_eq!(out, "holds-{b} second");
}
