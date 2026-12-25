//! High-level `evals.json` validation: structural schema check plus the
//! hand-rolled constraints draft-07 can't express.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use regex::Regex;
use serde_json::Value;

use crate::core::path_globs::compile_path_globs;
use crate::core::{
    Assertion, DeliverWhen, Eval, EvalsConfig, InteractionPolicy, MustFollow, MustPrecede,
    MutationChange, SkillTrigger, TranscriptExpectation,
};
use crate::sandbox::command_policy::validate_policy_syntax;
use crate::sandbox::guard_profiles::has_profile;
use crate::validation::error::ValidationError;
use crate::validation::schema::{SchemaName, validate_against_schema};

/// Validate a parsed `evals.json`. Runs the structural schema check, then the
/// supplemental duplicate-`id`, command environment, and held-out path guards,
/// returning the typed config on success.
pub fn validate_evals_config(config: &Value, source: &str) -> Result<EvalsConfig, ValidationError> {
    validate_retired_fields(config, source)?;
    validate_codebase_declarations(config, source)?;
    validate_effective_codebases(config, source)?;
    validate_turn_source_declarations(config, source)?;
    validate_plan_declarations(config, source)?;
    let validated: EvalsConfig = validate_against_schema(SchemaName::Evals, config, source)?;

    if let Some(policy) = &validated.guard {
        validate_guard_policy(policy, source, "guard")?;
    }
    if let Some(check) = &validated.baseline_check {
        validate_env_command(check, source, "baseline_check")?;
    }
    if let Some(command) = &validated.setup {
        validate_env_command(command, source, "setup")?;
    }

    let mut seen = HashSet::new();
    for (index, ev) in validated.evals.iter().enumerate() {
        if !seen.insert(ev.id.as_str()) {
            return Err(ValidationError::DuplicateId {
                path: source.to_string(),
                index,
                id: ev.id.clone(),
            });
        }
        if let Some(policy) = &ev.guard {
            validate_guard_policy(policy, source, &format!("eval '{}', guard", ev.id))?;
        }
        if ev.skill_should_trigger == Some(SkillTrigger::Observed)
            && !validated.skill_name.is_multi()
        {
            return Err(ValidationError::InvalidConfig {
                path: source.to_string(),
                message: format!(
                    "eval '{}': skill_should_trigger: null records which skills fire, so it needs a multi-skill treatment (skill_name as a list)",
                    ev.id
                ),
            });
        }
        validate_files_commit(ev, source)?;
        validate_starting_state(ev, source)?;
        if let Some(check) = &ev.baseline_check {
            validate_env_command(check, source, &format!("eval '{}', baseline_check", ev.id))?;
        }
        if let Some(command) = &ev.setup {
            validate_env_command(command, source, &format!("eval '{}', setup", ev.id))?;
        }

        for (turn_index, turn) in ev.turns.as_deref().unwrap_or(&[]).iter().enumerate() {
            if turn.prompt.trim().is_empty() {
                return Err(ValidationError::InvalidConfig {
                    path: source.to_string(),
                    message: format!(
                        "eval '{}', turns[{turn_index}]: prompt must contain non-whitespace text",
                        ev.id
                    ),
                });
            }
            if turn.deliver_when == DeliverWhen::Always && turn.agent_response_matches.is_some() {
                return Err(ValidationError::InvalidConfig {
                    path: source.to_string(),
                    message: format!(
                        "eval '{}', turns[{turn_index}]: agent_response_matches is only valid when deliver_when is 'agent_asks'",
                        ev.id
                    ),
                });
            }
            if let Some(pattern) = &turn.agent_response_matches
                && let Err(error) = Regex::new(pattern)
            {
                return Err(ValidationError::InvalidConfig {
                    path: source.to_string(),
                    message: format!(
                        "eval '{}', turns[{turn_index}]: invalid agent_response_matches regex {pattern:?}: {error}",
                        ev.id
                    ),
                });
            }
        }

        if let Some(Err(problem)) = ev.interaction.as_ref().map(InteractionPolicy::validate) {
            return Err(ValidationError::InvalidConfig {
                path: source.to_string(),
                message: format!("eval '{}', interaction: {problem}", ev.id),
            });
        }

        // Everything the agent can see in its environment from the start: the committed
        // overlay and the files a `starting_state` leaves uncommitted.
        let visible: Vec<&String> = ev
            .files
            .iter()
            .flatten()
            .chain(
                ev.starting_state
                    .iter()
                    .flat_map(|state| state.uncommitted_files.iter().flatten()),
            )
            .collect();
        for assertion in ev.assertions.as_deref().unwrap_or(&[]) {
            if let Assertion::RubricJudge(rubric) = assertion {
                let mut points = HashSet::new();
                for level in &rubric.levels {
                    if !points.insert(level.points) {
                        return Err(ValidationError::InvalidConfig {
                            path: source.to_string(),
                            message: format!(
                                "eval '{}', rubric_judge '{}': two levels award {} points; \
                                 each level needs a distinct point value so a verdict names \
                                 exactly one",
                                ev.id, rubric.id, level.points
                            ),
                        });
                    }
                    if level.criteria.trim().is_empty() {
                        return Err(ValidationError::InvalidConfig {
                            path: source.to_string(),
                            message: format!(
                                "eval '{}', rubric_judge '{}': the {}-point level needs \
                                 criteria with non-whitespace text",
                                ev.id, rubric.id, level.points
                            ),
                        });
                    }
                }
            }
            if let Assertion::PlanningCheck(check) = assertion {
                for route in &check.any_of {
                    if let crate::core::PlanningRoute::RequestAndWait { pattern, .. } = route {
                        let invalid = if pattern.trim().is_empty() {
                            Some("must contain non-whitespace text".to_owned())
                        } else {
                            Regex::new(pattern).err().map(|error| error.to_string())
                        };
                        if let Some(reason) = invalid {
                            return Err(ValidationError::InvalidConfig {
                                path: source.to_string(),
                                message: format!(
                                    "eval '{}', planning_check '{}': invalid request_and_wait pattern: {reason}",
                                    ev.id, check.id
                                ),
                            });
                        }
                    }
                }
            }
            if let Assertion::TranscriptCheck(check) = assertion {
                if check.expect == Some(TranscriptExpectation::Absent)
                    && (check.must_precede.is_some()
                        || check.must_follow.is_some()
                        || check.write_pattern.is_some())
                {
                    return Err(ValidationError::InvalidConfig {
                        path: source.to_string(),
                        message: format!(
                            "eval '{}', transcript_check '{}': `expect: absent` cannot be \
                             combined with `must_precede`, `must_follow` or `write_pattern` — \
                             absence has no position to order against",
                            ev.id, check.id
                        ),
                    });
                }
                if check.write_pattern.is_some()
                    && check.must_precede != Some(MustPrecede::FirstWrite)
                    && check.must_follow != Some(MustFollow::LastWrite)
                {
                    return Err(ValidationError::InvalidConfig {
                        path: source.to_string(),
                        message: format!(
                            "eval '{}', transcript_check '{}': `write_pattern` narrows the \
                             writes that `first_write` and `last_write` anchor on, so it needs \
                             `must_precede: first_write` or `must_follow: last_write`",
                            ev.id, check.id
                        ),
                    });
                }
                if let Some(write_pattern) = &check.write_pattern
                    && let Err(error) = Regex::new(write_pattern)
                {
                    return Err(ValidationError::InvalidConfig {
                        path: source.to_string(),
                        message: format!(
                            "eval '{}', transcript_check '{}': invalid write_pattern regex \
                             {write_pattern:?}: {error}",
                            ev.id, check.id
                        ),
                    });
                }
                if let Some(pattern) = &check.pattern
                    && let Err(error) = Regex::new(pattern)
                {
                    return Err(ValidationError::InvalidConfig {
                        path: source.to_string(),
                        message: format!(
                            "eval '{}', transcript_check '{}': invalid pattern regex \
                             {pattern:?}: {error}",
                            ev.id, check.id
                        ),
                    });
                }
            }
            if let Assertion::DiffScope(check) = assertion {
                for (field, patterns) in [
                    ("allowed_paths", &check.allowed_paths),
                    ("forbidden_paths", &check.forbidden_paths),
                ] {
                    if let Some(patterns) = patterns
                        && let Err(error) = compile_path_globs(patterns)
                    {
                        return Err(ValidationError::InvalidConfig {
                            path: source.to_string(),
                            message: format!(
                                "eval '{}', diff_scope '{}': {field}: {error}",
                                ev.id, check.id
                            ),
                        });
                    }
                }
                continue;
            }
            if let Assertion::MutationCheck(check) = assertion {
                for (role, change) in [
                    ("mutant", Some(&check.mutant)),
                    ("reference", check.reference.as_ref()),
                ] {
                    if let Some(change) = change {
                        validate_mutation_change(source, &ev.id, &check.id, role, change)?;
                    }
                }
                continue;
            }
            let Assertion::CommandCheck(check) = assertion else {
                continue;
            };
            for (name, value) in check.env.as_ref().into_iter().flatten() {
                validate_environment_name(source, &ev.id, &check.id, "env", name)?;
                validate_environment_value(source, &ev.id, &check.id, "env", name, value)?;
            }
            for (name, values) in check.matrix.as_ref().into_iter().flatten() {
                validate_environment_name(source, &ev.id, &check.id, "matrix", name)?;
                for value in values {
                    validate_environment_value(source, &ev.id, &check.id, "matrix", name, value)?;
                }
            }
            if check.unverifiable_exit_code == Some(check.expect_exit_code) {
                return Err(ValidationError::InvalidConfig {
                    path: source.to_string(),
                    message: format!(
                        "eval '{}', command_check '{}': unverifiable_exit_code {} equals expect_exit_code; a command cannot both succeed and be unable to run",
                        ev.id, check.id, check.expect_exit_code
                    ),
                });
            }
            for setup in check.setup_files.as_deref().unwrap_or(&[]) {
                let setup_path = normalize_relative(setup).map_err(|()| {
                    ValidationError::InvalidConfig {
                        path: source.to_string(),
                        message: format!(
                            "eval '{}', command_check '{}': setup_files path must be relative and stay within the task environment: {setup}",
                            ev.id, check.id
                        ),
                    }
                })?;
                if crate::core::git::is_root_git_metadata(&setup_path) {
                    return Err(ValidationError::InvalidConfig {
                        path: source.to_string(),
                        message: format!(
                            "eval '{}', command_check '{}': setup_files path '{}' uses reserved runner-owned Git metadata (.git) at task root",
                            ev.id, check.id, setup
                        ),
                    });
                }
                for overlay in &visible {
                    let Ok(overlay_path) = normalize_relative(overlay) else {
                        continue;
                    };
                    if paths_overlap(&overlay_path, &setup_path) {
                        return Err(ValidationError::InvalidConfig {
                            path: source.to_string(),
                            message: format!(
                                "eval '{}', command_check '{}': visible overlay '{}' and setup_files path '{}' overlap; held-out setup paths must be disjoint from agent-visible files",
                                ev.id, check.id, overlay, setup
                            ),
                        });
                    }
                }
            }
        }
    }

    Ok(validated)
}

/// Name retired fields before the structural schema can reduce them to an
/// `additionalProperties` error. These are authored configuration, not a
/// generated artifact compatibility surface.
fn validate_retired_fields(config: &Value, source: &str) -> Result<(), ValidationError> {
    let evals = config.get("evals").and_then(Value::as_array);
    for (index, eval) in evals.into_iter().flatten().enumerate() {
        if eval.get("isolation").is_none() {
            continue;
        }
        let id = eval
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(|| format!("evals[{index}]"), str::to_string);
        return Err(ValidationError::InvalidConfig {
            path: source.to_string(),
            message: format!(
                "eval '{id}': field 'isolation' is no longer supported or needed; every eval run already uses a private environment"
            ),
        });
    }
    Ok(())
}

/// Every eval runs against a codebase. A config-level declaration supplies the
/// default; without one, each eval must carry its own declaration.
fn validate_effective_codebases(config: &Value, source: &str) -> Result<(), ValidationError> {
    if config.get("codebase").is_some() {
        return Ok(());
    }
    let evals = config.get("evals").and_then(Value::as_array);
    for (index, eval) in evals.into_iter().flatten().enumerate() {
        if eval.get("codebase").is_some() {
            continue;
        }
        let id = eval
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(|| format!("evals[{index}]"), str::to_string);
        return Err(ValidationError::InvalidConfig {
            path: source.to_string(),
            message: format!(
                "eval '{id}': no effective codebase; set top-level 'codebase' or this eval's 'codebase'"
            ),
        });
    }
    Ok(())
}

/// Whole-second RFC 3339 with a `Z` or numeric offset: narrower than RFC 3339
/// itself, which also allows fractional seconds and a lowercase `t` or `z`.
/// `[0-9]` rather than `\d`, because the `regex` crate here is built without
/// Unicode tables. Calendar validity (month 13 and the like) is checked
/// separately by `chrono`.
static FILES_COMMIT_DATE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
    Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(Z|[+-][0-9]{2}:[0-9]{2})$")
        .expect("the files_commit date pattern is valid")
});

/// What the schema leaves to code: that `files_commit` has an overlay to
/// commit, and that its message, author and date are ones Git accepts. Missing
/// and unknown keys are the schema's.
fn validate_files_commit(ev: &Eval, source: &str) -> Result<(), ValidationError> {
    let Some(files_commit) = &ev.files_commit else {
        return Ok(());
    };
    let invalid = |message: String| ValidationError::InvalidConfig {
        path: source.to_string(),
        message,
    };
    let id = &ev.id;
    if ev.files.as_deref().is_none_or(<[String]>::is_empty) {
        return Err(invalid(format!(
            "eval '{id}': files_commit needs files; there is no overlay to commit"
        )));
    }
    if files_commit.message.trim().is_empty() || files_commit.message.contains('\0') {
        return Err(invalid(format!(
            "eval '{id}': files_commit.message must be non-empty text without NUL characters"
        )));
    }
    if files_commit.identity().is_none() {
        return Err(invalid(format!(
            "eval '{id}': files_commit.author {:?} must be 'Name <email>'",
            files_commit.author
        )));
    }
    let date = &files_commit.date;
    if !FILES_COMMIT_DATE.is_match(date) || chrono::DateTime::parse_from_rfc3339(date).is_err() {
        return Err(invalid(format!(
            "eval '{id}': files_commit.date {date:?} must be an RFC 3339 timestamp with whole seconds and a Z or +hh:mm offset, such as 2026-03-02T16:40:00Z"
        )));
    }
    Ok(())
}

/// What the schema leaves to code: that the branch is usable and the uncommitted paths stay
/// inside the environment and do not collide with the committed overlay. An empty object, an
/// empty list, an empty string and unknown keys are the schema's. Whether git accepts the branch
/// name is asked at `run`, which has git; a path that overlaps a `command_check`'s
/// `setup_files` is rejected by that check's own validation.
fn validate_starting_state(ev: &Eval, source: &str) -> Result<(), ValidationError> {
    let Some(state) = &ev.starting_state else {
        return Ok(());
    };
    let invalid = |message: String| ValidationError::InvalidConfig {
        path: source.to_string(),
        message,
    };
    let id = &ev.id;
    if let Some(branch) = &state.branch {
        if branch.trim().is_empty() {
            return Err(invalid(format!(
                "eval '{id}': starting_state.branch must be non-empty text"
            )));
        }
        if branch.starts_with('-') {
            return Err(invalid(format!(
                "eval '{id}': starting_state.branch {branch:?} must not start with '-'"
            )));
        }
    }
    for path in state.uncommitted_files.as_deref().unwrap_or(&[]) {
        let Ok(normalized) = normalize_relative(path) else {
            return Err(invalid(format!(
                "eval '{id}': starting_state.uncommitted_files path must be relative and stay within the task environment: {path}"
            )));
        };
        if crate::core::git::is_root_git_metadata(&normalized) {
            return Err(invalid(format!(
                "eval '{id}': starting_state.uncommitted_files path '{path}' uses reserved runner-owned Git metadata (.git) at task root"
            )));
        }
        for file in ev.files.as_deref().unwrap_or(&[]) {
            let Ok(file_path) = normalize_relative(file) else {
                continue;
            };
            if paths_overlap(&file_path, &normalized) {
                return Err(invalid(format!(
                    "eval '{id}': starting_state.uncommitted_files path '{path}' and files path '{file}' overlap; a file is either committed in the overlay or left uncommitted, not both"
                )));
            }
        }
    }
    Ok(())
}

/// The schema requires a non-empty command; a command of only whitespace
/// would pass it and then run nothing, so say so here.
fn validate_env_command(
    command: &crate::core::EnvCommand,
    source: &str,
    label: &str,
) -> Result<(), ValidationError> {
    if command.command.trim().is_empty() {
        return Err(ValidationError::InvalidConfig {
            path: source.to_string(),
            message: format!("{label}: command must contain non-whitespace text"),
        });
    }
    Ok(())
}

fn validate_guard_policy(
    policy: &crate::core::GuardPolicyConfig,
    source: &str,
    label: &str,
) -> Result<(), ValidationError> {
    for profile in &policy.profiles {
        if !has_profile(profile) {
            return Err(ValidationError::InvalidConfig {
                path: source.to_string(),
                message: format!("{label}: unknown guard profile {profile:?}"),
            });
        }
    }
    validate_policy_syntax(policy).map_err(|message| ValidationError::InvalidConfig {
        path: source.to_string(),
        message: format!("{label}: {message}"),
    })
}

/// Name what is wrong with a `codebase` block before the schema reports only
/// that it matched neither `oneOf` branch.
///
/// This runs *ahead* of the structural check rather than beside it. The schema
/// still owns the contract — an editor validating `evals.json` against it gets
/// the full rules — but `oneOf` cannot explain itself: a git source missing its
/// `ref` reports the whole block as unmatched and never mentions `ref`. Only the
/// mistakes worth a sentence are repeated here, plus the whitespace rule
/// `minLength: 1` cannot express.
fn validate_codebase_declarations(config: &Value, source: &str) -> Result<(), ValidationError> {
    if let Some(codebase) = config.get("codebase") {
        validate_codebase(source, "codebase", codebase)?;
    }
    let evals = config.get("evals").and_then(Value::as_array);
    for (index, eval) in evals.into_iter().flatten().enumerate() {
        let Some(codebase) = eval.get("codebase") else {
            continue;
        };
        let id = eval
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(|| format!("evals[{index}]"), str::to_string);
        validate_codebase(source, &format!("eval '{id}', codebase"), codebase)?;
    }
    Ok(())
}

/// Reject an eval that declares both ways of driving a conversation. Checked
/// before the schema for the same reason the codebase rules are: the schema
/// states it as a bare `not`, which reports the whole eval as disallowed and
/// never names the two fields that clash.
fn validate_turn_source_declarations(config: &Value, source: &str) -> Result<(), ValidationError> {
    let evals = config.get("evals").and_then(Value::as_array);
    for (index, eval) in evals.into_iter().flatten().enumerate() {
        if eval.get("turns").is_none() || eval.get("responder").is_none() {
            continue;
        }
        let id = eval
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(|| format!("evals[{index}]"), str::to_string);
        return Err(ValidationError::InvalidConfig {
            path: source.to_string(),
            message: format!(
                "eval '{id}': declares both 'turns' and 'responder'; a conversation is either \
                 scripted or derived, not both"
            ),
        });
    }
    Ok(())
}

/// Reject the ways an eval's plan declarations can be self-contradictory:
/// a `plan_mode` the schema does not recognize, a `plan_source` beside a
/// `plan_mode` (a run either writes its own plan or is handed one), a
/// plan-only eval that also scripts follow-up turns — that session ends the
/// moment the plan is presented, so every scripted turn would be dropped
/// without a word — or that opts in to `interaction`, and an `interaction` whose
/// plans go to a responder the eval does not have. Each is reported by name
/// rather than left to the schema.
fn validate_plan_declarations(config: &Value, source: &str) -> Result<(), ValidationError> {
    let evals = config.get("evals").and_then(Value::as_array);
    for (index, eval) in evals.into_iter().flatten().enumerate() {
        let id = || {
            eval.get("id")
                .and_then(Value::as_str)
                .map_or_else(|| format!("evals[{index}]"), str::to_string)
        };
        let invalid = |message: String| ValidationError::InvalidConfig {
            path: source.to_string(),
            message,
        };
        let plan_mode = eval.get("plan_mode");
        // Checked before the schema for the same reason the clash below is:
        // the schema states the shapes as an `anyOf`, which reports the value
        // as matching none of them without ever naming what would have.
        if let Some(Value::String(name)) = plan_mode
            && !matches!(name.as_str(), "plan_then_act" | "plan_only")
        {
            return Err(invalid(format!(
                "eval '{}': unknown plan_mode {name:?}; expected true, false, \"plan_then_act\", \
                 or \"plan_only\"",
                id()
            )));
        }
        let starts_in_plan_mode = match plan_mode {
            Some(Value::Bool(declared)) => *declared,
            Some(Value::String(_)) => true,
            _ => false,
        };
        // The conversation records one plan. Draft 7 cannot limit the number
        // of turns that select it, and the schema cannot name a conflicting turn.
        let mut selections = eval
            .get("turns")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(_, turn)| turn.get("mode").is_some_and(|mode| mode == "plan"));
        if let Some((turn, _)) = selections.next() {
            let label = format!("eval '{}', turns[{turn}].mode", id());
            if let Some((other, _)) = selections.next() {
                return Err(invalid(format!(
                    "{label} and turns[{other}].mode both select Plan. Only one scripted turn may select it"
                )));
            }
            if starts_in_plan_mode || eval.get("plan_source").is_some() {
                return Err(invalid(format!(
                    "{label} requires a Default start without plan_mode enabled or a plan_source"
                )));
            }
            if eval.get("interaction").is_none() {
                return Err(invalid(format!("{label} requires interaction on Codex")));
            }
        }
        if starts_in_plan_mode && eval.get("plan_source").is_some() {
            return Err(invalid(format!(
                "eval '{}': declares both 'plan_mode' and 'plan_source'; a run either writes its \
                 own plan or is handed one, not both",
                id()
            )));
        }
        let plan_only = plan_mode.and_then(Value::as_str) == Some("plan_only");
        if plan_only && eval.get("turns").is_some() {
            return Err(invalid(format!(
                "eval '{}': declares both 'plan_mode: plan_only' and 'turns'; a plan-only run \
                 ends once the plan is presented, so no scripted turn could be delivered. Use \
                 'plan_mode: true' to implement the plan, or drop the turns",
                id()
            )));
        }
        let Some(interaction) = eval.get("interaction") else {
            continue;
        };
        if plan_only {
            return Err(invalid(format!(
                "eval '{}': declares both 'plan_mode: plan_only' and 'interaction'; approving a \
                 plan during the session starts its implementation, which a plan-only run never \
                 reaches. Use 'plan_mode: true', or drop the interaction",
                id()
            )));
        }
        if interaction.pointer("/plan/type").and_then(Value::as_str) == Some("ask_responder")
            && eval.get("responder").is_none()
        {
            return Err(invalid(format!(
                "eval '{}': interaction.plan is 'ask_responder' but the eval declares no \
                 'responder' to review the plan",
                id()
            )));
        }
    }
    Ok(())
}

fn validate_codebase(source: &str, label: &str, value: &Value) -> Result<(), ValidationError> {
    // A non-object is a plain type error the schema words perfectly well.
    let Some(fields) = value.as_object() else {
        return Ok(());
    };
    let invalid = |message: String| ValidationError::InvalidConfig {
        path: source.to_string(),
        message,
    };

    if fields.contains_key("url") && fields.contains_key("path") {
        return Err(invalid(format!(
            "{label}: declares both 'url' and 'path'; a codebase is sourced from one or the other"
        )));
    }
    if fields.contains_key("url") && !fields.contains_key("ref") {
        return Err(invalid(format!(
            "{label}: 'url' requires an explicit 'ref' (branch, tag, or commit SHA). The runner \
             records the resolved SHA, so an eval tracking a moving branch could not be re-run \
             against what it measured."
        )));
    }
    for field in ["url", "ref", "path"] {
        if let Some(Value::String(text)) = fields.get(field)
            && text.trim().is_empty()
        {
            return Err(invalid(format!(
                "{label}: '{field}' must contain non-whitespace text"
            )));
        }
    }
    // `run` writes these paths inside a task environment, so one that leaves it
    // would reach the operator's own tree. The schema can state "non-empty
    // string" and no more; containment is a semantic rule.
    for entry in fields
        .get("ignore_files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if entry.trim().is_empty() {
            return Err(invalid(format!(
                "{label}: 'ignore_files' entries must contain non-whitespace text"
            )));
        }
        if !is_contained_relative_path(entry) {
            return Err(invalid(format!(
                "{label}: 'ignore_files' entry {entry:?} must be a relative path inside the task \
                 environment (no leading '/', no '..' segment)"
            )));
        }
    }
    Ok(())
}

/// True when `path` names something inside the directory it is resolved
/// against: relative, and with no `..` hop out of it. Split on `/` alone,
/// because that is what the writer splits on.
fn is_contained_relative_path(path: &str) -> bool {
    !path.starts_with('/') && path.split('/').all(|segment| segment != "..")
}

fn validate_environment_name(
    source: &str,
    eval_id: &str,
    check_id: &str,
    field: &str,
    name: &str,
) -> Result<(), ValidationError> {
    if name.is_empty() || name.contains('=') || name.contains('\0') {
        return Err(ValidationError::InvalidConfig {
            path: source.to_string(),
            message: format!(
                "eval '{eval_id}', command_check '{check_id}': {field} environment variable name must be non-empty and contain neither '=' nor NUL: {name:?}"
            ),
        });
    }
    Ok(())
}

fn validate_environment_value(
    source: &str,
    eval_id: &str,
    check_id: &str,
    field: &str,
    name: &str,
    value: &str,
) -> Result<(), ValidationError> {
    if value.contains('\0') {
        return Err(ValidationError::InvalidConfig {
            path: source.to_string(),
            message: format!(
                "eval '{eval_id}', command_check '{check_id}': {field} environment variable {name:?} value must not contain NUL"
            ),
        });
    }
    Ok(())
}

/// Check the paths of one `mutation_check` change. Destinations live in the task
/// environment and sources under `<skill>/evals/`; both must stay inside their
/// root and stay clear of root Git metadata. Unlike `setup_files`, a destination
/// may overlap an agent-visible file: swapping one in is what the check is for.
fn validate_mutation_change(
    source: &str,
    eval_id: &str,
    check_id: &str,
    role: &str,
    change: &MutationChange,
) -> Result<(), ValidationError> {
    let invalid = |message: String| ValidationError::InvalidConfig {
        path: source.to_string(),
        message: format!("eval '{eval_id}', mutation_check '{check_id}': {message}"),
    };
    match change {
        MutationChange::Replace { replace } => {
            for (destination, origin) in replace {
                let destination_path = normalize_relative(destination).map_err(|()| {
                    invalid(format!(
                        "{role} replace destination must be relative and stay within the task environment: {destination}"
                    ))
                })?;
                if crate::core::git::is_root_git_metadata(&destination_path) {
                    return Err(invalid(format!(
                        "{role} replace destination '{destination}' uses reserved runner-owned Git metadata (.git) at task root"
                    )));
                }
                let origin_path = normalize_relative(origin).map_err(|()| {
                    invalid(format!(
                        "{role} replace source must be relative and stay within the skill's evals directory: {origin}"
                    ))
                })?;
                if crate::core::git::is_root_git_metadata(&origin_path) {
                    return Err(invalid(format!(
                        "{role} replace source '{origin}' uses reserved Git metadata (.git) at the root of the evals directory"
                    )));
                }
            }
        }
        MutationChange::Patch { patch } => {
            let patch_path = normalize_relative(patch).map_err(|()| {
                invalid(format!(
                    "{role} patch must be relative and stay within the skill's evals directory: {patch}"
                ))
            })?;
            if crate::core::git::is_root_git_metadata(&patch_path) {
                return Err(invalid(format!(
                    "{role} patch '{patch}' uses reserved Git metadata (.git) at the root of the evals directory"
                )));
            }
        }
    }
    Ok(())
}

fn normalize_relative(value: &str) -> Result<PathBuf, ()> {
    let mut normalized = PathBuf::new();
    for component in Path::new(value).components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return Err(()),
        }
    }
    Ok(normalized)
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod codebase_tests;

#[cfg(test)]
mod env_command_tests;

#[cfg(test)]
mod multi_skill_tests;

#[cfg(test)]
mod mutation_check_tests;

#[cfg(test)]
mod starting_state_tests;
