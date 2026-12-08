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
