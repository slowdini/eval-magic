use super::{MINIMAL, TOOLED, err_of, load_descriptor};

#[test]
fn rejects_transcript_without_write_and_shell_tools() {
    let err = err_of(&format!(
        "{MINIMAL}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\nparser = \"codex-items\"\n"
    ));
    assert!(err.contains("detect-stray-writes"), "{err}");
}

#[test]
fn rejects_extract_transcript_without_write_and_shell_tools() {
    let err = err_of(&format!(
        "{MINIMAL}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\n\
         [transcript.extract.final_text]\nfield = \"text\"\n"
    ));
    assert!(err.contains("detect-stray-writes"), "{err}");
}

#[test]
fn rejects_transcript_with_parser_and_extract() {
    let err = err_of(&format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\nparser = \"codex-items\"\n\n\
         [transcript.extract.final_text]\nfield = \"text\"\n"
    ));
    assert!(err.contains("exactly one"), "{err}");
    assert!(err.contains("new label"), "{err}");
}

#[test]
fn accepts_session_surface_extract_alongside_a_named_parser() {
    let descriptor = format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\
         parser = \"claude-stream-json\"\n\n\
         [transcript.extract.session_surface]\n\
         where = {{ type = \"system\", subtype = \"init\" }}\n\
         skills_field = \"skills\"\n\
         plugins_field = \"plugins\"\n\
         plugin_name_field = \"name\"\n\
         plugin_id_field = \"source\"\n\
         plugin_version_field = \"version\"\n"
    );

    load_descriptor(&descriptor, "test.toml").expect("auxiliary extraction should compose");
}

#[test]
fn rejects_session_surface_without_a_primary_summary_reader() {
    let err = err_of(&format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\n\
         [transcript.extract.session_surface]\n\
         skills_field = \"skills\"\n"
    ));

    assert!(err.contains("primary summary"), "{err}");
    assert!(err.contains("parser"), "{err}");
}

#[test]
fn rejects_session_surface_without_a_roster_field() {
    let err = err_of(&format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\n\
         [transcript.extract.session_surface]\n\
         where = {{ type = \"system\", subtype = \"init\" }}\n"
    ));

    assert!(err.contains("skills_field"), "{err}");
    assert!(err.contains("plugins_field"), "{err}");
}

#[test]
fn rejects_plugin_roster_without_a_plugin_name_mapping() {
    let err = err_of(&format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\n\
         [transcript.extract.session_surface]\n\
         plugins_field = \"plugins\"\n\
         plugin_id_field = \"source\"\n"
    ));

    assert!(err.contains("plugin_name_field"), "{err}");
    assert!(err.contains("plugins_field"), "{err}");
}

#[test]
fn rejects_plugin_mappings_without_a_plugin_roster() {
    for mapping in [
        "plugin_name_field = \"name\"",
        "plugin_id_field = \"source\"",
        "plugin_version_field = \"version\"",
    ] {
        let err = err_of(&format!(
            "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\n\
             [transcript.extract.session_surface]\n\
             skills_field = \"skills\"\n\
             {mapping}\n"
        ));

        assert!(err.contains("plugins_field"), "{mapping}: {err}");
    }
}

#[test]
fn accepts_an_independent_permission_denials_parser_with_extract_ingest() {
    let descriptor = format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\
         permission_denials_parser = \"codex-items\"\n\n\
         [transcript.extract.final_text]\n\
         where = {{ type = \"item.completed\", \"item.type\" = \"agent_message\" }}\n\
         field = \"item.text\"\n"
    );

    load_descriptor(&descriptor, "test.toml").expect("denial parsing should compose");
}

#[test]
fn accepts_a_successful_exact_path_skill_access_signature() {
    let descriptor = format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\
         parser = \"codex-items\"\nsurfaces_skill_invocation = true\n\n\
         [transcript.skill_access]\n\
         tool = \"command_execution\"\n\
         command_arg = \"command\"\n\
         exit_code_arg = \"exit_code\"\n\
         read_commands = [\"cat\", \"sed\"]\n"
    );

    load_descriptor(&descriptor, "test.toml")
        .expect("an exact-path access signature should be descriptor-declared");
}

#[test]
fn rejects_skill_access_that_is_not_a_true_exclusive_shell_signal() {
    for (extra_transcript, expected) in [
        (
            "surfaces_skill_invocation = false\n",
            "surfaces_skill_invocation",
        ),
        (
            "surfaces_skill_invocation = true\nskill_tool = \"Skill\"\n",
            "skill_tool",
        ),
    ] {
        let err = err_of(&format!(
            "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\
             parser = \"codex-items\"\n{extra_transcript}\n\
             [transcript.skill_access]\n\
             tool = \"command_execution\"\n\
             command_arg = \"command\"\n\
             exit_code_arg = \"exit_code\"\n\
             read_commands = [\"cat\", \"sed\"]\n"
        ));
        assert!(err.contains(expected), "{err}");
    }

    let err = err_of(&format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\
         parser = \"codex-items\"\nsurfaces_skill_invocation = true\n\n\
         [transcript.skill_access]\n\
         tool = \"file_change\"\n\
         command_arg = \"command\"\n\
         exit_code_arg = \"exit_code\"\n\
         read_commands = [\"cat\", \"sed\"]\n"
    ));
    assert!(err.contains("tools.shell"), "{err}");
}

#[test]
fn rejects_skill_access_read_commands_that_are_not_literal_basenames() {
    let err = err_of(&format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\
         parser = \"codex-items\"\nsurfaces_skill_invocation = true\n\n\
         [transcript.skill_access]\n\
         tool = \"command_execution\"\n\
         command_arg = \"command\"\n\
         exit_code_arg = \"exit_code\"\n\
         read_commands = [\"/bin/cat\"]\n"
    ));
    assert!(err.contains("literal executable basenames"), "{err}");
}

#[test]
fn rejects_transcript_with_neither_parser_nor_extract() {
    for auxiliary in ["", "permission_denials_parser = \"codex-items\"\n"] {
        let err = err_of(&format!(
            "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n{auxiliary}"
        ));
        assert!(err.contains("exactly one"), "{err}");
        assert!(err.contains("llm_judge"), "{err}");
    }
}

#[test]
fn rejects_empty_extract_block() {
    let err = err_of(&format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\n[transcript.extract]\n"
    ));
    assert!(err.contains("[transcript.extract]"), "{err}");
    assert!(err.contains("at least one"), "{err}");
}

#[test]
fn rejects_declarative_transcript_without_assistant_or_final_text() {
    let err = err_of(&format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\n\
         [transcript.extract.tools]\nname_field = \"name\"\n"
    ));
    assert!(err.contains("final response"), "{err}");
    assert!(err.contains("final_text"), "{err}");
}

#[test]
fn rejects_duration_with_both_variants_or_neither() {
    for duration_block in [
        "field = \"elapsed_ms\"\ntimestamp_spread = \"timestamp\"\n",
        "",
    ] {
        let err = err_of(&format!(
            "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\n\
             [transcript.extract.duration]\n{duration_block}"
        ));
        assert!(err.contains("duration"), "{err}");
        assert!(err.contains("exactly one"), "{err}");
    }
}

/// A declarative transcript with a final text, so only the usage table's own
/// rules decide the outcome.
fn with_usage_table(usage_block: &str) -> String {
    format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\n\
         [transcript.extract.final_text]\nfield = \"text\"\n\n\
         [transcript.extract.usage]\n{usage_block}"
    )
}

#[test]
fn rejects_a_usage_table_that_declares_no_figure() {
    let err = err_of(&with_usage_table("where = { type = \"turn.completed\" }\n"));
    assert!(err.contains("declares no figure"), "{err}");
    assert!(err.contains("cost_usd"), "{err}");
}

#[test]
fn rejects_input_includes_cache_read_without_both_paths() {
    for usage_block in [
        "input_tokens = \"in\"\ninput_includes_cache_read = true\n",
        "cache_read_tokens = \"cached\"\ninput_includes_cache_read = true\n",
        "output_tokens = \"out\"\ninput_includes_cache_read = true\n",
    ] {
        let err = err_of(&with_usage_table(usage_block));
        assert!(
            err.contains("needs both input_tokens and cache_read_tokens"),
            "{err}"
        );
    }
}

#[test]
fn rejects_usage_extract_alongside_a_named_parser() {
    let err = err_of(&format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\nparser = \"codex-items\"\n\n\
         [transcript.extract.usage]\ninput_tokens = \"in\"\n"
    ));
    assert!(err.contains("exactly one"), "{err}");
}

#[test]
fn accepts_a_usage_table_beside_a_tokens_table() {
    let descriptor = format!(
        "{TOOLED}\n[transcript]\nevents_filename = \"demo-events.jsonl\"\n\n\
         [transcript.extract.final_text]\nfield = \"text\"\n\n\
         [transcript.extract.tokens]\nsum = [\"in\", \"out\"]\nsubtract = [\"cached\"]\n\n\
         [transcript.extract.usage]\ninput_tokens = \"in\"\ncache_read_tokens = \"cached\"\n\
         output_tokens = \"out\"\ncost_usd = \"cost\"\ninput_includes_cache_read = true\n"
    );

    let loaded = load_descriptor(&descriptor, "test.toml").expect("both tables should load");
    let usage = loaded.transcript.unwrap().extract.unwrap().usage.unwrap();
    assert_eq!(usage.input_tokens.as_deref(), Some("in"));
    assert!(usage.input_includes_cache_read);
}

#[test]
fn rejects_an_unknown_figure_in_the_usage_table() {
    let err = err_of(&with_usage_table(
        "input_tokens = \"in\"\ncache_read = \"x\"\n",
    ));
    assert!(err.contains("cache_read"), "{err}");
}

#[test]
fn accepts_a_deterministic_staged_skill_read_signature() {
    let descriptor = format!(
        "{TOOLED}read = [\"read_file\", \"view_file\"]\n\
         [transcript]\nevents_filename = \"demo-events.jsonl\"\n\
         parser = \"codex-items\"\nsurfaces_skill_invocation = true\n\n\
         [transcript.skill_read]\ntools = [\"read_file\", \"view_file\"]\n"
    );

    let loaded = load_descriptor(&descriptor, "test.toml")
        .expect("a staged-file read signature should be descriptor-declared");
    assert_eq!(
        loaded.transcript.unwrap().skill_read.unwrap().tools,
        ["read_file", "view_file"]
    );
}

#[test]
fn rejects_skill_read_with_invalid_wiring() {
    let with_read = format!("{TOOLED}read = [\"read_file\"]\n");
    for (extra, expected) in [
        (
            "surfaces_skill_invocation = false\n[transcript.skill_read]\ntools = [\"read_file\"]\n",
            "surfaces_skill_invocation",
        ),
        (
            "surfaces_skill_invocation = true\nskill_tool = \"Skill\"\n[transcript.skill_read]\ntools = [\"read_file\"]\n",
            "skill_tool",
        ),
        (
            "surfaces_skill_invocation = true\n[transcript.skill_read]\ntools = [\"missing_reader\"]\n",
            "tools.read",
        ),
    ] {
        let err = err_of(&format!(
            "{with_read}[transcript]\nevents_filename = \"demo-events.jsonl\"\n\
             parser = \"codex-items\"\n{extra}"
        ));
        assert!(err.contains(expected), "expected {expected} in: {err}");
    }
}

#[test]
fn mapping_requires_primary_and_unique_valid_selectors() {
    let base = format!("{TOOLED}\n[transcript]\nevents_filename = \"demo.jsonl\"\n");
    let with_primary = format!("{base}parser = \"codex-items\"\n");
    let mode = "\n[[transcript.extract.observations]]\nkind = \"initial_mode\"\n";
    let complete = format!("{mode}mode = \"session.mode\"\n");
    for (descriptor, expected) in [
        (format!("{base}{complete}"), "requires a primary summary"),
        (
            format!("{with_primary}{mode}"),
            "transcript.extract.observations[0]: initial_mode requires mode",
        ),
        (
            format!("{with_primary}{mode}mode = \"a..b\"\n"),
            "empty path segment",
        ),
        (
            format!("{with_primary}{complete}{complete}"),
            "transcript.extract.observations[1]: initial_mode already owned by transcript.extract.observations[0]",
        ),
        (
            format!("{with_primary}{complete}initiator = \"who\"\n"),
            "initiator",
        ),
        (
            format!(
                "{with_primary}{}",
                mode.replace("initial_mode", "assistant_message")
            ),
            "assistant_message",
        ),
    ] {
        let err = err_of(&descriptor);
        assert!(err.contains(expected), "expected {expected:?} in {err}");
    }
}
