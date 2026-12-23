//! Infer effects from the positioned native action and its attributable result.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde_json::{Map, Value};

use crate::adapters::capabilities::ObservationReader;
use crate::adapters::claude_code::skill_load::only_loaded_text;
use crate::adapters::observations::{
    LocatedObservation, ObservationGap, PositionedInput, RoundObservations,
};
use crate::adapters::{ToolRole, ToolVocabulary};
use crate::core::capture_attempt::PlanRound;
use crate::core::{
    CoverageGapReason, ObservationEvent,
    ObservationKind::{ProjectChange, ToolCall, ToolResult},
    ObservationOutcome::{self, Denied, Succeeded},
    ObservationScope::{self, Other, Plan, Project},
};
use crate::sandbox::{
    command_arg, is_read_only_command,
    policy::{resolve_path, tool_write_paths},
    scalar_shell_targets,
};

pub(super) struct EffectContext<'a> {
    pub root: Option<&'a Path>,
    pub roles: &'a ToolVocabulary,
    pub codex_patch_cwd: Option<&'a Path>,
}

struct ActionEvidence<'a> {
    role: Option<ToolRole>,
    args: Option<&'a Value>,
    cwd: Option<&'a Path>,
    outcome: ObservationOutcome,
    file_change: bool,
    verified_plan: bool,
}

/// One entry per scope. Unknown outcomes include operations that might have written
/// before reporting failure. An empty vector is reserved for actions without effects.
type ProjectEffect = Vec<(ObservationScope, ObservationOutcome)>;

fn classify_effect(action: &ActionEvidence<'_>, root: Option<&Path>) -> ProjectEffect {
    let unknown = (ObservationScope::Unknown, ObservationOutcome::Unknown);
    if action.role == Some(ToolRole::Read) {
        return Vec::new();
    }
    if action.verified_plan && action.outcome == Succeeded {
        return vec![(Plan, Succeeded)];
    }
    let targets = match (action.role, action.args) {
        (Some(ToolRole::Write | ToolRole::Patch), Some(args)) if action.file_change => {
            file_change_targets(args)
        }
        (Some(role @ (ToolRole::Write | ToolRole::Patch)), Some(args)) => {
            tool_write_paths(role, args)
        }
        (Some(ToolRole::Shell), Some(args)) => {
            let command = command_arg(args);
            if command.is_some_and(is_read_only_command) {
                return Vec::new();
            }
            let Some(targets) = command.and_then(scalar_shell_targets) else {
                return vec![if action.outcome == Denied {
                    (unknown.0, Denied)
                } else {
                    unknown
                }];
            };
            if targets.is_empty() {
                return Vec::new();
            }
            targets
        }
        _ => Vec::new(),
    };

    let mut effects = Vec::new();
    for target in targets
        .iter()
        .map(String::as_str)
        .chain(targets.is_empty().then_some(""))
    {
        let scope = scope_of(root, action.cwd, target).unwrap_or(unknown.0);
        let effect = match action.outcome {
            Denied => (scope, Denied),
            Succeeded if scope != unknown.0 => (scope, Succeeded),
            _ => (scope, unknown.1),
        };
        if !effects.contains(&effect) {
            effects.push(effect);
        }
    }
    effects
}

fn scope_of(root: Option<&Path>, cwd: Option<&Path>, target: &str) -> Option<ObservationScope> {
    let root = root.filter(|root| root.is_absolute() && *root != Path::new("/"))?;
    if target.is_empty() || target.contains('\0') || target.starts_with('~') {
        return None;
    }
    let cwd = if Path::new(target).is_absolute() {
        Path::new("/")
    } else {
        cwd.filter(|cwd| cwd.is_absolute())?
    };
    Some(
        if resolve_path(target, cwd).starts_with(resolve_path(root.to_str()?, Path::new("/"))) {
            Project
        } else {
            Other
        },
    )
}

/// Completed file-change items carry the actual edits, separate from the status
/// omitted by the legacy summary. Keep each usable change when a sibling is malformed.
fn file_change_targets(item: &Value) -> Vec<String> {
    let Some(changes) = item.get("changes").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut targets = Vec::new();
    for change in changes {
        let kind = change.get("kind").and_then(Value::as_str);
        let path = change.get("path").and_then(Value::as_str);
        match (kind, path) {
            (Some("add" | "delete" | "update" | "move"), Some(path)) => {
                targets.push(path.to_owned());
                if kind == Some("move") || change.get("move_path").is_some() {
                    targets.push(
                        change
                            .get("move_path")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    );
                }
            }
            _ => targets.push(String::new()),
        }
    }
    targets
}

pub(super) fn append(
    native: &mut RoundObservations,
    input: &PositionedInput,
    reader: ObservationReader,
    context: &EffectContext<'_>,
    plan: Option<&PlanRound>,
    refused: &BTreeSet<String>,
) {
    let mut by_id = BTreeMap::<_, Vec<_>>::new();
    let mut unlinked = Vec::new();
    for event in native
        .events
        .iter()
        .filter(|item| matches!(item.event.kind, ToolCall | ToolResult))
    {
        if let Some(id) = event.event.call_id.as_deref() {
            by_id
                .entry((event.event.round, id))
                .or_default()
                .push(event);
        } else {
            unlinked.push(vec![event]);
        }
    }
    let mut observed = Vec::new();
    let mut gaps = Vec::new();
    for actions in by_id.into_values().chain(unlinked) {
        let (start, end) = match actions.as_slice() {
            [start, end]
                if start.event.kind == ToolCall
                    && end.event.kind == ToolResult
                    && start.event.relative_order(&end.event) == Some(std::cmp::Ordering::Less) =>
            {
                (Some(*start), Some(*end))
            }
            [event] if event.event.kind == ToolCall => (Some(*event), None),
            [event] if event.event.kind == ToolResult => (None, Some(*event)),
            _ => {
                gaps.push(gap_at(&actions[0].event));
                continue;
            }
        };
        let anchor = end.or(start).expect("an action has an anchor");
        let mut evidence = action_evidence(input, reader, context, plan, start, end);
        if anchor
            .event
            .call_id
            .as_deref()
            .is_some_and(|id| refused.contains(id))
        {
            evidence.outcome = Denied;
        }
        for (scope, outcome) in classify_effect(&evidence, context.root) {
            if outcome == ObservationOutcome::Unknown {
                gaps.push(gap_at(&start.unwrap_or(anchor).event));
            }
            if native.events.iter().any(|existing| {
                let existing = &existing.event;
                existing.kind == ProjectChange
                    && existing.round == anchor.event.round
                    && existing.scope == Some(scope)
                    && existing.outcome == Some(outcome)
                    && (existing
                        .call_id
                        .as_ref()
                        .is_some_and(|id| Some(id) == anchor.event.call_id.as_ref())
                        || (existing.line, existing.block)
                            == (anchor.event.line, anchor.event.block))
            }) {
                continue;
            }
            let mut event = anchor.event.clone();
            event.kind = ProjectChange;
            event.scope = Some(scope);
            event.outcome = Some(outcome);
            event.text = None;
            observed.push(LocatedObservation {
                event,
                summary_index: None,
            });
        }
    }
    for kind in [ToolCall, ToolResult] {
        if let Some(&gap) = native.gaps.get(&kind) {
            // Missing results are already represented by unresolved effects for
            // mutators without a definite pre-execution refusal.
            if kind != ToolResult || gap.reason != CoverageGapReason::Missing || refused.is_empty()
            {
                gaps.push(gap);
            }
        }
    }
    for gap in gaps {
        native.add_gap(ProjectChange, gap);
    }
    native.events.extend(observed);
    native
        .events
        .sort_by_key(|item| (item.event.line, item.event.block));
}

fn gap_at(event: &ObservationEvent) -> ObservationGap {
    ObservationGap {
        reason: CoverageGapReason::Uncorrelated,
        line: event.line,
        block: event.block,
    }
}

fn raw_record<'a>(
    input: &'a PositionedInput,
    item: &LocatedObservation,
) -> Option<&'a Map<String, Value>> {
    let line = item.event.line?;
    let index = input
        .records
        .binary_search_by_key(&line, |record| record.line)
        .ok()?;
    Some(&input.records[index].object)
}

fn action_evidence<'a>(
    input: &'a PositionedInput,
    reader: ObservationReader,
    context: &EffectContext<'a>,
    plan: Option<&PlanRound>,
    start: Option<&LocatedObservation>,
    end: Option<&LocatedObservation>,
) -> ActionEvidence<'a> {
    let start_record = start.and_then(|event| raw_record(input, event));
    let end_record = end.and_then(|event| raw_record(input, event));
    let anchor = end.or(start).expect("an action has an anchor");
    let name = anchor.event.name.as_deref();
    let mut role = name.and_then(|name| context.roles.role_of(name));
    let mut outcome = end
        .and_then(|end| end.event.outcome)
        .unwrap_or(ObservationOutcome::Unknown);
    let file_change = reader == ObservationReader::CodexItems && name == Some("file_change");
    let (args, cwd) = match reader {
        ObservationReader::CodexItems => {
            let start = start_record.and_then(|event| event.get("item"));
            let end = end_record.and_then(|event| event.get("item"));
            let cwd = end
                .and_then(|item| item.get("cwd"))
                .filter(|cwd| !cwd.is_null())
                .or_else(|| {
                    start
                        .and_then(|item| item.get("cwd"))
                        .filter(|cwd| !cwd.is_null())
                });
            let completion_verified = if file_change {
                end.is_some_and(|item| item["status"] == "completed")
            } else if role == Some(ToolRole::Shell) {
                end.and_then(|item| item["exit_code"].as_i64()) == Some(0)
            } else {
                true
            };
            if anchor.event.call_id.is_none() || (outcome == Succeeded && !completion_verified) {
                outcome = ObservationOutcome::Unknown;
            }
            let args = if file_change && end.is_some() {
                end
            } else {
                end.filter(|item| command_arg(item).is_some())
                    .or(start)
                    .or(end)
            };
            let cwd = match cwd {
                Some(cwd) => cwd.as_str().map(Path::new),
                None if file_change => context.codex_patch_cwd,
                None => None,
            };
            (args, cwd)
        }
        ObservationReader::ClaudeStreamJson => {
            let args = start.zip(start_record).and_then(|(event, record)| {
                let block = event.event.block? as usize;
                record
                    .get("message")?
                    .get("content")?
                    .get(block)?
                    .get("input")
            });
            if role.is_none() && claude_call_only_reads(name, args, input, end, outcome) {
                role = Some(ToolRole::Read);
            }
            let cwd = args
                .and_then(|args| args.get("cwd"))
                .or_else(|| start_record.and_then(|record| record.get("cwd")))
                .and_then(Value::as_str)
                .map(Path::new);
            (args, cwd)
        }
    };
    let verified_plan = end
        .and_then(|item| item.summary_index)
        .is_some_and(|index| {
            plan.is_some_and(|plan| {
                plan.effects
                    .iter()
                    .any(|effect| effect.summary_index == index)
            })
        })
        && start.is_some()
        && outcome == Succeeded;
    ActionEvidence {
        role,
        args,
        cwd,
        outcome,
        file_change,
        verified_plan,
    }
}

/// Claude Code tools that have no role in the descriptor and leave the project alone. `Skill` is
/// not among them by name, because a skill can run commands while it loads.
fn claude_call_only_reads(
    name: Option<&str>,
    args: Option<&Value>,
    input: &PositionedInput,
    end: Option<&LocatedObservation>,
    outcome: ObservationOutcome,
) -> bool {
    match name {
        Some("EnterPlanMode" | "ExitPlanMode" | "AskUserQuestion" | "ToolSearch") => true,
        Some("Skill") if outcome == Succeeded => {
            let skill = args.and_then(|args| args.get("skill")?.as_str());
            let result = end.and_then(|end| end.event.line.zip(end.event.block));
            skill
                .zip(result)
                .is_some_and(|(skill, result)| only_loaded_text(input, skill, result))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ObservationOutcome::{Denied, Failed, Succeeded};
    use crate::core::ObservationScope::{Other, Plan, Project, Unknown};
    use serde_json::json;

    #[test]
    fn uncertain_shell_effects_do_not_prove_absence() {
        let root = Some(Path::new("/task"));
        for (command, cwd, outcome, expected) in [
            (
                "echo x > src/a",
                Some("/task"),
                Succeeded,
                vec![(Project, Succeeded)],
            ),
            (
                "echo x > src/a",
                None,
                Succeeded,
                vec![(Unknown, ObservationOutcome::Unknown)],
            ),
            (
                "echo x > /task/a",
                None,
                Succeeded,
                vec![(Project, Succeeded)],
            ),
            (
                "echo x > src/a",
                Some("/task"),
                Failed,
                vec![(Project, ObservationOutcome::Unknown)],
            ),
            (
                "echo x > src/a",
                Some("/task"),
                Denied,
                vec![(Project, Denied)],
            ),
            (
                "echo x > ../task-elsewhere/a",
                Some("/task"),
                Succeeded,
                vec![(Other, Succeeded)],
            ),
            (
                "if false; then echo x > /task/f; fi",
                Some("/task"),
                Succeeded,
                vec![(Unknown, ObservationOutcome::Unknown)],
            ),
            (
                "touch /task/f \"$TARGET\"",
                Some("/task"),
                Succeeded,
                vec![(Unknown, ObservationOutcome::Unknown)],
            ),
            (
                "python script.py",
                Some("/task"),
                Succeeded,
                vec![(Unknown, ObservationOutcome::Unknown)],
            ),
            ("cat /task/f", None, Failed, vec![]),
            ("sleep 1", None, Succeeded, vec![]),
            ("/usr/bin/zsh -lc 'cat /task/f'", None, Succeeded, vec![]),
            (
                "/bin/zsh -lc 'rg --files | head -80'",
                None,
                Succeeded,
                vec![],
            ),
            ("git status --short; cat /task/f", None, Failed, vec![]),
            ("ls && cat /task/f 2>/dev/null", None, Denied, vec![]),
            (
                "ls && touch /task/f",
                Some("/task"),
                Succeeded,
                vec![(Unknown, ObservationOutcome::Unknown)],
            ),
            (
                "find /task -name '*.tmp' -delete",
                Some("/task"),
                Succeeded,
                vec![(Unknown, ObservationOutcome::Unknown)],
            ),
            (
                "/usr/bin/zsh -lc 'echo x > /task/f'",
                None,
                Succeeded,
                vec![(Project, Succeeded)],
            ),
            (
                "/usr/bin/zsh -lc 'false && echo x > /task/f'",
                None,
                Succeeded,
                vec![(Unknown, ObservationOutcome::Unknown)],
            ),
            (
                "/task/cat /task/f",
                None,
                Succeeded,
                vec![(Unknown, ObservationOutcome::Unknown)],
            ),
        ] {
            let args = json!({"command": command});
            let action = ActionEvidence {
                role: Some(ToolRole::Shell),
                args: Some(&args),
                cwd: cwd.map(Path::new),
                outcome,
                file_change: false,
                verified_plan: false,
            };
            assert_eq!(classify_effect(&action, root), expected, "{command}");
        }

        let args = json!({"file_path": "/task/plans/idea.md"});
        let mut action = ActionEvidence {
            role: Some(ToolRole::Write),
            args: Some(&args),
            cwd: None,
            outcome: Succeeded,
            file_change: false,
            verified_plan: true,
        };
        assert_eq!(classify_effect(&action, root), [(Plan, Succeeded)]);
        action.verified_plan = false;
        assert_eq!(classify_effect(&action, root), [(Project, Succeeded)]);

        let args = json!({"patch": "*** Update File: /task/a\n*** Move to: /task-sibling/b"});
        action.role = Some(ToolRole::Patch);
        action.args = Some(&args);
        assert_eq!(
            classify_effect(&action, root),
            [(Other, Succeeded), (Project, Succeeded)]
        );
    }
}
