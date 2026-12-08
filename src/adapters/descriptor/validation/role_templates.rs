use super::super::HarnessDescriptor;

/// A role template replaces `exec_template` for one dispatch role, so it must be able to do what
/// that role needs and must not name a slot no role can fill. The `{mode_args}` slot is checked
/// beside the other plan-mode rules, in `plan_mode`.
pub(super) fn validate(d: &HarnessDescriptor) -> Result<(), String> {
    let templates = [
        ("judge_exec_template", &d.dispatch.judge_exec_template),
        (
            "responder_exec_template",
            &d.dispatch.responder_exec_template,
        ),
    ];
    for (field, template) in templates {
        let Some(template) = template else {
            continue;
        };
        if d.dispatch.exec_template.is_none() {
            return Err(format!(
                "dispatch.{field} requires dispatch.exec_template: a role template overrides the \
                 agent command, and a descriptor with no agent command is not runner-ready"
            ));
        }
        for placeholder in ["<eval-root>", "<dispatch_prompt_path>", "<outputs_dir>"] {
            if !template.contains(placeholder) {
                return Err(format!("dispatch.{field} must reference {placeholder}"));
            }
        }
        if template.contains("{guard_args}") {
            return Err(format!(
                "dispatch.{field} references {{guard_args}}, but judge and responder commands \
                 never run guarded; remove the slot"
            ));
        }
    }
    Ok(())
}
