use super::{MINIMAL, err_of, load_descriptor};

#[test]
fn rejects_template_placeholders_without_backing_fields() {
    for (dispatch_body, needle) in [
        (
            "next_steps_template = \"do {exec_command} now\"",
            "{exec_command}",
        ),
        (
            "next_steps_template = \"go.{model_note} then\"",
            "{model_note}",
        ),
        ("exec_template = \"demo{guard_args} run\"", "{guard_args}"),
    ] {
        let err = err_of(&format!("{MINIMAL}\n[dispatch]\n{dispatch_body}\n"));
        assert!(err.contains(needle), "expected {needle} in: {err}");
    }
}

#[test]
fn rejects_manifest_template_without_single_trailing_newline() {
    for manifest in [
        "\"use:\\n{exec_command}\"",
        "\"use:\\n{exec_command}\\n\\n\"",
    ] {
        let err = err_of(&format!(
            "{MINIMAL}\n[dispatch]\nexec_template = \"demo run\"\nmanifest_template = {manifest}\n"
        ));
        assert!(err.contains("exactly one trailing newline"), "{err}");
    }
}

#[test]
fn rejects_skills_block_item_without_name_placeholder() {
    let err = err_of(&format!(
        "{MINIMAL}\n[skills_block]\nheader = \"Skills:\"\nitem = \"- {{description}}\"\n"
    ));
    assert!(err.contains("{name}"), "{err}");
}

/// A descriptor whose `[dispatch]` declares `exec_template` and one role template.
fn with_role(field: &str, template: &str) -> String {
    format!("{MINIMAL}\n[dispatch]\nexec_template = \"demo run\"\n{field} = \"{template}\"\n")
}

const ROLE: &str = "demo run <eval-root> <dispatch_prompt_path> > <outputs_dir>/demo-events.jsonl";

#[test]
fn accepts_role_templates_that_name_the_three_paths() {
    let src = format!(
        "{MINIMAL}\n[dispatch]\nexec_template = \"demo run\"\n\
         judge_exec_template = \"{ROLE}\"\nresponder_exec_template = \"{ROLE}\"\n"
    );
    let descriptor = load_descriptor(&src, "test.toml").expect("role templates should load");
    assert_eq!(
        descriptor.dispatch.judge_exec_template.as_deref(),
        Some(ROLE)
    );
    assert_eq!(
        descriptor.dispatch.responder_exec_template.as_deref(),
        Some(ROLE)
    );
}

#[test]
fn rejects_a_role_template_missing_a_path_placeholder() {
    for field in ["judge_exec_template", "responder_exec_template"] {
        for placeholder in ["<eval-root>", "<dispatch_prompt_path>", "<outputs_dir>"] {
            let template = ROLE.replacen(placeholder, "", 1);
            let err = err_of(&with_role(field, &template));
            let expected = format!("dispatch.{field} must reference {placeholder}");
            assert!(err.contains(&expected), "expected `{expected}` in: {err}");
        }
    }
}

#[test]
fn rejects_guard_args_in_a_role_template() {
    for field in ["judge_exec_template", "responder_exec_template"] {
        let src = format!(
            "{MINIMAL}\n[dispatch]\nexec_template = \"demo run\"\nguard_args = \" --g\"\n\
             {field} = \"{ROLE} {{guard_args}}\"\n"
        );
        let err = err_of(&src);
        assert!(
            err.contains(&format!("dispatch.{field} references {{guard_args}}"))
                && err.contains("never run guarded"),
            "{err}"
        );
    }
}

#[test]
fn rejects_a_role_template_without_an_exec_template() {
    for field in ["judge_exec_template", "responder_exec_template"] {
        let err = err_of(&format!("{MINIMAL}\n[dispatch]\n{field} = \"{ROLE}\"\n"));
        assert!(
            err.contains(&format!("dispatch.{field} requires dispatch.exec_template")),
            "{err}"
        );
    }
}

#[test]
fn inline_subject_delivery_is_validated_after_merge() {
    use crate::adapters::descriptor::{finalize_descriptor, merge_descriptor_value};

    let mut base = serde_json::to_value(
        load_descriptor(
            &format!(
                "{MINIMAL}\n[dispatch]\nexec_template = 'demo{{model_arg}} <dispatch_prompt_path>'"
            ),
            "base.toml",
        )
        .unwrap(),
    )
    .unwrap();
    assert!(base["dispatch"].get("initial_subject").is_none());
    for (inline, error) in [
        (
            serde_json::json!({"stdin":"text","exec_template":"demo{model_arg} <outputs_dir>"}),
            None,
        ),
        (
            serde_json::json!({"stdin":"claude-stream-json","exec_template":"demo{model_arg} <outputs_dir>"}),
            None,
        ),
        (
            serde_json::json!({"stdin":"unknown","exec_template":"demo"}),
            Some("stdin"),
        ),
        (serde_json::json!({"stdin":"text"}), Some("exec_template")),
        (
            serde_json::json!({"stdin":"text","exec_template":"  "}),
            Some("exec_template"),
        ),
        (
            serde_json::json!({"stdin":"text","exec_template":"demo{model_arg}"}),
            Some("<outputs_dir>"),
        ),
        (
            serde_json::json!({"stdin":"text","exec_template":"demo <outputs_dir>"}),
            Some("{model_arg}"),
        ),
        (
            serde_json::json!({"stdin":"text","exec_template":"demo{model_arg}{mode_args} <outputs_dir>"}),
            Some("{mode_args}"),
        ),
        (
            serde_json::json!({"stdin":"text","exec_template":"demo{model_arg}{guard_args} <outputs_dir>"}),
            Some("{guard_args}"),
        ),
    ] {
        let mut merged = base.clone();
        merge_descriptor_value(
            &mut merged,
            serde_json::json!({"dispatch": {"initial_subject": inline}}),
        );
        let result = finalize_descriptor(&merged, "base.toml + overlay.toml");
        if let Some(expected) = error {
            let error = result.unwrap_err().to_string();
            assert!(error.contains(expected), "expected {expected} in {error}");
        } else {
            assert!(result.is_ok(), "{result:?}");
        }
    }
    base["dispatch"] = serde_json::json!({
        "initial_subject": {"stdin":"text","exec_template":"demo <outputs_dir>"}
    });
    let error = finalize_descriptor(&base, "base.toml + overlay.toml")
        .unwrap_err()
        .to_string();
    assert!(error.contains("requires dispatch.exec_template"), "{error}");
}
