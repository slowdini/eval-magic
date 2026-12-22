use std::{fs, path::Path};

use serde_json::Value;

use crate::adapters::registry;
use crate::core::{ConditionsRecord, RunContext};

use super::run::{dispatch::DispatchTask, drive::DispatchEnvelope};

#[derive(Clone, Copy)]
enum LaunchRole {
    Initial,
    Resume,
    Responder,
    Judge,
}

impl LaunchRole {
    fn label(self) -> &'static str {
        match self {
            Self::Initial => "initial agent launch",
            Self::Resume => "native resume",
            Self::Responder => "responder consultation",
            Self::Judge => "judge launch",
        }
    }
}

fn template_for_role(descriptor: &Value, role: LaunchRole) -> Option<(&str, &'static str)> {
    let field = |pointer, path| Some((descriptor.pointer(pointer)?.as_str()?, path));
    let initial = || field("/dispatch/exec_template", "dispatch.exec_template");
    match role {
        LaunchRole::Initial => field(
            "/dispatch/initial_subject/exec_template",
            "dispatch.initial_subject.exec_template",
        )
        .or_else(initial),
        LaunchRole::Resume => field(
            "/conversation/resume_exec_template",
            "conversation.resume_exec_template",
        ),
        LaunchRole::Responder => field(
            "/dispatch/responder_exec_template",
            "dispatch.responder_exec_template",
        )
        .or_else(initial),
        LaunchRole::Judge => field(
            "/dispatch/judge_exec_template",
            "dispatch.judge_exec_template",
        )
        .or_else(initial),
    }
}

fn changed_template_notice(prepared: &Value, current: &Value, role: LaunchRole) -> Option<String> {
    let prepared = template_for_role(prepared, role);
    let current = template_for_role(current, role);
    if prepared.map(|(text, _)| text) == current.map(|(text, _)| text) {
        return None;
    }

    let role = role.label();
    let Some((_, path)) = prepared else {
        return Some(format!(
            "The preparation snapshot in `dispatch.json` has no template for the {role}. \
             The current descriptor declares one. Prepare a fresh iteration with `eval-magic run` to use it."
        ));
    };
    let next = if current.is_some() {
        "The current descriptor has a different template. Prepare a fresh iteration with `eval-magic run` to use it."
    } else {
        "The current descriptor has no template for that launch. Prepare a fresh iteration with `eval-magic run` to use the current descriptor."
    };
    Some(format!(
        "The {role} uses the preparation-time template in `dispatch.json#harness_descriptor.{path}`. {next}"
    ))
}

pub(super) fn planned_launch_template_warnings(
    ctx: &RunContext,
    iteration_dir: &Path,
    judges: bool,
) -> Vec<String> {
    let prepared_digest = fs::read(iteration_dir.join("conditions.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice::<ConditionsRecord>(&raw).ok())
        .and_then(|conditions| conditions.harness_descriptor_digest);
    if prepared_digest.is_some_and(|prepared| prepared == registry::descriptor_digest(ctx.harness))
    {
        return Vec::new();
    }

    let dispatch_path = iteration_dir.join("dispatch.json");
    let Ok(plan) = DispatchEnvelope::load(&dispatch_path) else {
        return Vec::new();
    };
    if plan.adapter(&dispatch_path).is_err() {
        return Vec::new();
    }

    let roles = if judges {
        vec![LaunchRole::Judge]
    } else {
        let mut roles = vec![LaunchRole::Initial];
        let scripted =
            |task: &DispatchTask| task.turns.as_ref().is_some_and(|turns| !turns.is_empty());
        if plan.tasks.iter().any(|task| {
            scripted(task) || task.responder.is_some() || task.plan_mode.implements_the_plan()
        }) {
            roles.push(LaunchRole::Resume);
        }
        if plan
            .tasks
            .iter()
            .any(|task| task.responder.is_some() && !scripted(task))
        {
            roles.push(LaunchRole::Responder);
        }
        roles
    };
    let current = registry::descriptor_value_for(ctx.harness);
    roles
        .into_iter()
        .filter_map(|role| changed_template_notice(&plan.harness_descriptor, current, role))
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn effective_role_template_notices_follow_frozen_fallbacks() {
        let explicit = json!({"dispatch": {"exec_template": "A", "judge_exec_template": "judge"}});
        let changed_initial = json!({
            "dispatch": {"exec_template": "B", "judge_exec_template": "judge"}
        });
        assert!(changed_template_notice(&explicit, &changed_initial, LaunchRole::Judge).is_none());

        let fallback = json!({"dispatch": {"exec_template": "A"}});
        let notice = changed_template_notice(&fallback, &explicit, LaunchRole::Judge).unwrap();
        assert!(notice.contains("`dispatch.json#harness_descriptor.dispatch.exec_template`"));
        let same_text = json!({"dispatch": {"exec_template": "B", "judge_exec_template": "A"}});
        assert!(changed_template_notice(&fallback, &same_text, LaunchRole::Judge).is_none());

        let resume = json!({"conversation": {"resume_exec_template": "resume"}});
        assert_eq!(
            changed_template_notice(&fallback, &resume, LaunchRole::Resume).as_deref(),
            Some(
                "The preparation snapshot in `dispatch.json` has no template for the native resume. The current descriptor declares one. Prepare a fresh iteration with `eval-magic run` to use it."
            )
        );
        assert_eq!(
            changed_template_notice(&resume, &fallback, LaunchRole::Resume).as_deref(),
            Some(
                "The native resume uses the preparation-time template in `dispatch.json#harness_descriptor.conversation.resume_exec_template`. The current descriptor has no template for that launch. Prepare a fresh iteration with `eval-magic run` to use the current descriptor."
            )
        );

        let parser_only = json!({
            "dispatch": {"exec_template": "A"},
            "transcript": {"extract": {"final_text": {"field": "item.ingested_text"}}}
        });
        for role in [
            LaunchRole::Initial,
            LaunchRole::Resume,
            LaunchRole::Responder,
            LaunchRole::Judge,
        ] {
            assert!(changed_template_notice(&fallback, &parser_only, role).is_none());
        }
    }
}
