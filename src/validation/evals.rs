//! High-level `evals.json` validation: structural schema check plus the
//! hand-rolled constraints draft-07 can't express.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use regex::Regex;
use serde_json::Value;

use crate::core::path_globs::compile_path_globs;
use crate::core::{
    Assertion, DeliverWhen, Eval, EvalsConfig, MustFollow, MustPrecede, MutationChange,
    TranscriptExpectation,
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

/// Reject the three ways an eval's plan declarations can be self-contradictory:
/// a `plan_mode` the schema does not recognize, a `plan_source` beside a
/// `plan_mode` (a run either writes its own plan or is handed one), and a
/// plan-only eval that also scripts follow-up turns — that session ends the
/// moment the plan is presented, so every scripted turn would be dropped
/// without a word. Each is reported by name rather than left to the schema.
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
mod tests {
    use super::validate_evals_config;
    use crate::core::Assertion;
    use serde_json::{Value, json};

    /// The minimal valid config the cases below mutate.
    fn base() -> Value {
        json!({
            "skill_name": "demo",
            "codebase": { "path": "." },
            "evals": [
                {
                    "id": "e1",
                    "prompt": "do the thing",
                    "expected_output": "the thing is done"
                }
            ]
        })
    }

    #[test]
    fn accepts_a_boolean_skill_should_trigger() {
        let mut config = base();
        config["evals"][0]["skill_should_trigger"] = json!(false);
        let parsed = validate_evals_config(&config, "evals.json").unwrap();
        assert_eq!(parsed.evals[0].skill_should_trigger, Some(false));
    }

    #[test]
    fn accepts_evals_with_no_skill_should_trigger() {
        let config = base();
        let parsed = validate_evals_config(&config, "evals.json").unwrap();
        assert_eq!(parsed.skill_name, "demo");
        assert_eq!(parsed.evals[0].skill_should_trigger, None);
    }

    #[test]
    fn llm_judge_accepts_a_positive_sample_count() {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([{
            "id": "quality",
            "type": "llm_judge",
            "rubric": "Is the implementation well designed?",
            "samples": 10
        }]);

        let parsed = validate_evals_config(&config, "evals.json").unwrap();
        let Assertion::LlmJudge(judge) = &parsed.evals[0].assertions.as_ref().unwrap()[0] else {
            panic!("expected llm_judge assertion");
        };
        assert_eq!(judge.samples, Some(10));
    }

    fn rubric_assertion(levels: Value) -> Value {
        json!([{
            "id": "tested",
            "type": "rubric_judge",
            "question": "How well is the change tested?",
            "levels": levels
        }])
    }

    #[test]
    fn rubric_judge_accepts_distinct_levels_in_any_order() {
        let mut config = base();
        config["evals"][0]["assertions"] = rubric_assertion(json!([
            {"points": 0, "criteria": "No tests."},
            {"points": 5, "criteria": "Edge cases covered."},
            {"points": 3, "criteria": "Happy path only."}
        ]));
        let parsed = validate_evals_config(&config, "evals.json").unwrap();
        let Assertion::RubricJudge(rubric) = &parsed.evals[0].assertions.as_ref().unwrap()[0]
        else {
            panic!("expected rubric_judge assertion");
        };
        assert_eq!(rubric.point_range(), (0, 5));
    }

    #[test]
    fn rubric_judge_rejects_duplicate_point_values() {
        let mut config = base();
        config["evals"][0]["assertions"] = rubric_assertion(json!([
            {"points": 1, "criteria": "Some tests."},
            {"points": 1, "criteria": "Other tests."}
        ]));
        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains("two levels award 1 points"), "{error}");
        assert!(error.contains("'tested'"), "{error}");
    }

    #[test]
    fn rubric_judge_rejects_a_single_level_and_blank_criteria() {
        let mut config = base();
        config["evals"][0]["assertions"] =
            rubric_assertion(json!([{"points": 1, "criteria": "Tested."}]));
        assert!(validate_evals_config(&config, "evals.json").is_err());

        config["evals"][0]["assertions"] = rubric_assertion(json!([
            {"points": 1, "criteria": "Tested."},
            {"points": 0, "criteria": "   "}
        ]));
        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains("0-point level needs criteria"), "{error}");
    }

    #[test]
    fn rubric_judge_rejects_negative_points() {
        let mut config = base();
        config["evals"][0]["assertions"] = rubric_assertion(json!([
            {"points": -1, "criteria": "Broke things."},
            {"points": 1, "criteria": "Tested."}
        ]));
        assert!(validate_evals_config(&config, "evals.json").is_err());
    }

    #[test]
    fn llm_judge_rejects_zero_samples() {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([{
            "id": "quality",
            "type": "llm_judge",
            "rubric": "Is the implementation well designed?",
            "samples": 0
        }]);

        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains("samples"), "error was: {error}");
    }

    /// One assertion of each pass/fail type, `weight` left for the caller to set.
    fn pass_fail_assertions() -> [Value; 4] {
        [
            json!({"id": "t", "type": "transcript_check", "check": "tool_invocation_matches", "pattern": "cargo"}),
            json!({"id": "j", "type": "llm_judge", "rubric": "Is it well designed?"}),
            json!({"id": "c", "type": "command_check", "command": "cargo test"}),
            json!({"id": "d", "type": "diff_scope", "max_files_touched": 3}),
        ]
    }

    #[test]
    fn accepts_a_weight_of_zero_or_more_on_the_four_pass_fail_types() {
        let mut config = base();
        let weighted: Vec<Value> = pass_fail_assertions()
            .into_iter()
            .zip([json!(0), json!(0.5), json!(1), json!(3)])
            .map(|(mut assertion, weight)| {
                assertion["weight"] = weight;
                assertion
            })
            .collect();
        config["evals"][0]["assertions"] = json!(weighted);

        let parsed = validate_evals_config(&config, "evals.json").unwrap();
        let weights: Vec<Option<f64>> = parsed.evals[0]
            .assertions
            .as_ref()
            .unwrap()
            .iter()
            .map(Assertion::weight)
            .collect();
        assert_eq!(weights, [Some(0.0), Some(0.5), Some(1.0), Some(3.0)]);
    }

    #[test]
    fn rejects_a_negative_weight() {
        let mut config = base();
        let assertion = |weight: i32| {
            json!([{
                "id": "c",
                "type": "command_check",
                "command": "cargo test",
                "weight": weight
            }])
        };
        // The same assertion with a non-negative weight is valid, so the weight is the cause.
        config["evals"][0]["assertions"] = assertion(0);
        validate_evals_config(&config, "evals.json").unwrap();

        config["evals"][0]["assertions"] = assertion(-1);
        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains("weight"), "error was: {error}");
    }

    #[test]
    fn rejects_a_weight_on_a_rubric_judge() {
        let mut config = base();
        let mut rubric = rubric_assertion(json!([
            {"points": 0, "criteria": "Untested."},
            {"points": 1, "criteria": "Tested."}
        ]));
        // Without the weight the same rubric is valid, so the weight is the cause.
        config["evals"][0]["assertions"] = rubric.clone();
        validate_evals_config(&config, "evals.json").unwrap();

        rubric[0]["weight"] = json!(2);
        config["evals"][0]["assertions"] = rubric;
        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains("weight"), "error was: {error}");
    }

    #[test]
    fn rejects_an_empty_files_root() {
        let mut config = base();
        config["evals"][0]["files_root"] = json!("");

        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();

        assert!(error.contains("files_root"), "error was: {error}");
    }

    #[test]
    fn rejects_a_non_boolean_skill_should_trigger() {
        let mut config = base();
        config["evals"][0]["skill_should_trigger"] = json!("false");
        let err = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("skill_should_trigger"), "error was: {err}");
    }

    #[test]
    fn rejects_a_non_kebab_case_id() {
        let mut config = base();
        config["evals"][0]["id"] = json!("Not Kebab");
        assert!(validate_evals_config(&config, "evals.json").is_err());
    }

    #[test]
    fn rejects_duplicate_eval_ids() {
        let mut config = base();
        let dup = config["evals"][0].clone();
        config["evals"] = json!([dup.clone(), dup]);
        let err = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("duplicate"), "error was: {err}");
    }

    #[test]
    fn rejects_an_empty_evals_array() {
        let mut config = base();
        config["evals"] = json!([]);
        assert!(validate_evals_config(&config, "evals.json").is_err());
    }

    #[test]
    fn accepts_ordered_scripted_follow_up_turns() {
        let mut config = base();
        config["evals"][0]["turns"] = json!([
            {
                "prompt": "Which users are affected?",
                "deliver_when": "always"
            },
            {
                "prompt": "They are all in US timezones and this is a date-only field.",
                "deliver_when": "agent_asks",
                "agent_response_matches": "(?i)(time ?zone|date-only)"
            }
        ]);

        let parsed = validate_evals_config(&config, "evals.json").unwrap();
        let turns = parsed.evals[0].turns.as_ref().unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].prompt, "Which users are affected?");
        assert_eq!(turns[0].deliver_when, crate::core::DeliverWhen::Always);
        assert_eq!(turns[1].deliver_when, crate::core::DeliverWhen::AgentAsks);
        assert_eq!(
            turns[1].agent_response_matches.as_deref(),
            Some("(?i)(time ?zone|date-only)")
        );
    }

    #[test]
    fn accepts_assistant_message_check_on_a_one_shot_eval() {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([{
            "id": "asked",
            "type": "transcript_check",
            "check": "assistant_message_matches",
            "pattern": "timezone"
        }]);
        validate_evals_config(&config, "evals.json").unwrap();
    }

    #[test]
    fn accepts_an_absent_expectation_on_both_check_kinds() {
        for check in ["tool_invocation_matches", "assistant_message_matches"] {
            let mut config = base();
            config["evals"][0]["assertions"] = json!([{
                "id": "never",
                "type": "transcript_check",
                "check": check,
                "pattern": "git stash",
                "expect": "absent"
            }]);
            validate_evals_config(&config, "evals.json").unwrap();
        }
    }

    #[test]
    fn rejects_an_absent_expectation_combined_with_must_precede() {
        for must_precede in ["completion_claim", "first_write", "any"] {
            let mut config = base();
            config["evals"][0]["assertions"] = json!([{
                "id": "never",
                "type": "transcript_check",
                "check": "tool_invocation_matches",
                "pattern": "git stash",
                "expect": "absent",
                "must_precede": must_precede
            }]);
            let err = validate_evals_config(&config, "evals.json")
                .unwrap_err()
                .to_string();
            assert!(err.contains("never"), "{err}");
            assert!(err.contains("must_precede"), "{err}");
            assert!(err.contains("absent"), "{err}");
        }
    }

    /// A `transcript_check` carrying `fields` beside `check` and `pattern`.
    fn ordering_check(fields: Value) -> Value {
        let mut assertion = json!({
            "id": "ordered",
            "type": "transcript_check",
            "check": "tool_invocation_matches",
            "pattern": "cargo test",
        });
        for (key, value) in fields.as_object().unwrap() {
            assertion[key] = value.clone();
        }
        let mut config = base();
        config["evals"][0]["assertions"] = json!([assertion]);
        config
    }

    #[test]
    fn rejects_an_absent_expectation_combined_with_must_follow_or_write_pattern() {
        for (field, value) in [("must_follow", "last_write"), ("write_pattern", "src/")] {
            let config = ordering_check(json!({"expect": "absent", field: value}));
            let err = validate_evals_config(&config, "evals.json")
                .unwrap_err()
                .to_string();
            assert!(err.contains("ordered"), "{err}");
            assert!(err.contains(field), "{err}");
            assert!(err.contains("absent"), "{err}");
        }
    }

    #[test]
    fn rejects_write_pattern_without_an_ordering_anchor() {
        for anchor in [
            json!({}),
            json!({"must_precede": "completion_claim"}),
            json!({"must_precede": "any"}),
        ] {
            let mut fields = anchor.clone();
            fields["write_pattern"] = json!("src/");
            let err = validate_evals_config(&ordering_check(fields), "evals.json")
                .unwrap_err()
                .to_string();
            assert!(err.contains("write_pattern"), "{anchor}: {err}");
            assert!(err.contains("ordered"), "{anchor}: {err}");
        }
    }

    #[test]
    fn accepts_write_pattern_with_either_write_anchor() {
        for anchor in [
            json!({"must_precede": "first_write"}),
            json!({"must_follow": "last_write"}),
        ] {
            let mut fields = anchor.clone();
            fields["write_pattern"] = json!("(^|/)src/");
            validate_evals_config(&ordering_check(fields), "evals.json")
                .unwrap_or_else(|err| panic!("{anchor}: {err}"));
        }
    }

    #[test]
    fn accepts_both_ordering_bounds_together() {
        let config = ordering_check(json!({
            "must_precede": "completion_claim",
            "must_follow": "last_write"
        }));
        validate_evals_config(&config, "evals.json").unwrap();
    }

    #[test]
    fn rejects_an_invalid_write_pattern_regex() {
        let config = ordering_check(json!({"must_follow": "last_write", "write_pattern": "("}));
        let err = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("write_pattern"), "{err}");
    }

    #[test]
    fn rejects_an_unknown_must_follow_value() {
        let config = ordering_check(json!({"must_follow": "first_write"}));
        assert!(validate_evals_config(&config, "evals.json").is_err());
    }

    #[test]
    fn rejects_an_unknown_expectation() {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([{
            "id": "never",
            "type": "transcript_check",
            "check": "tool_invocation_matches",
            "pattern": "x",
            "expect": "sometimes"
        }]);
        assert!(validate_evals_config(&config, "evals.json").is_err());
    }

    #[test]
    fn rejects_invalid_scripted_turn_shapes() {
        for (turn, expected) in [
            (json!({"prompt": "", "deliver_when": "always"}), "prompt"),
            (
                json!({"prompt": "answer", "deliver_when": "sometimes"}),
                "deliver_when",
            ),
            (
                json!({
                    "prompt": "answer",
                    "deliver_when": "always",
                    "agent_response_matches": "topic"
                }),
                "agent_response_matches",
            ),
            (
                json!({
                    "prompt": "answer",
                    "deliver_when": "agent_asks",
                    "agent_response_matches": "("
                }),
                "agent_response_matches",
            ),
        ] {
            let mut config = base();
            config["evals"][0]["turns"] = json!([turn]);
            let error = validate_evals_config(&config, "evals.json")
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{expected}: {error}");
        }
    }

    #[test]
    fn accepts_an_eval_declaring_only_a_responder() {
        let mut config = base();
        config["evals"][0]["responder"] = json!({ "type": "llm", "max_turns": 3 });

        let parsed = validate_evals_config(&config, "evals.json").unwrap();
        let responder = parsed.evals[0].responder.as_ref().unwrap();
        assert_eq!(responder.kind, crate::core::ResponderKind::Llm);
        assert_eq!(responder.max_turns, Some(3));
    }

    /// The two ways to drive a conversation are alternatives, not layers: a
    /// scripted array says exactly what the user says, a responder derives it.
    #[test]
    fn rejects_responder_and_turns_together() {
        let mut config = base();
        config["evals"][0]["responder"] = json!({ "type": "llm" });
        config["evals"][0]["turns"] = json!([{ "prompt": "go on", "deliver_when": "always" }]);

        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();

        assert!(error.contains("responder"), "{error}");
        assert!(error.contains("turns"), "{error}");
    }

    /// A plan-only eval stops the moment its plan is presented, so scripted
    /// follow-ups could never be delivered. Saying so beats silently dropping
    /// turns the author wrote.
    #[test]
    fn rejects_plan_only_with_scripted_turns() {
        let mut config = base();
        config["evals"][0]["plan_mode"] = json!("plan_only");
        config["evals"][0]["turns"] = json!([{ "prompt": "go on", "deliver_when": "always" }]);

        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();

        assert!(error.contains("plan_only"), "{error}");
        assert!(error.contains("turns"), "{error}");
    }

    /// A responder is still welcome on a plan-only eval: it answers the agent's
    /// questions during the planning phase, which is the phase that runs.
    #[test]
    fn accepts_plan_only_with_a_responder() {
        let mut config = base();
        config["evals"][0]["plan_mode"] = json!("plan_only");
        config["evals"][0]["responder"] = json!({ "type": "llm" });

        validate_evals_config(&config, "evals.json")
            .expect("a plan-only eval may have a responder");
    }

    /// Plan-then-act still scripts follow-ups after the approval, so it keeps
    /// working exactly as it did.
    #[test]
    fn accepts_plan_then_act_with_scripted_turns() {
        let mut config = base();
        config["evals"][0]["plan_mode"] = json!(true);
        config["evals"][0]["turns"] = json!([{ "prompt": "go on", "deliver_when": "always" }]);

        validate_evals_config(&config, "evals.json")
            .expect("a plan-then-act eval scripts turns after its approval");
    }

    /// A run either writes its own plan or is handed one. Declaring both asks
    /// the agent to plan from scratch while holding a plan it was already given.
    #[test]
    fn rejects_plan_source_together_with_plan_mode() {
        let mut config = base();
        config["evals"][0]["plan_mode"] = json!(true);
        config["evals"][0]["plan_source"] = json!("plans/add-cache.md");

        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();

        assert!(error.contains("plan_source"), "{error}");
        assert!(error.contains("plan_mode"), "{error}");
    }

    /// A misspelled `plan_mode` is the schema's error to report, so the
    /// exclusivity check must not claim the eval declared plan mode and mask it.
    #[test]
    fn an_unknown_plan_mode_spelling_is_reported_as_such_beside_a_plan_source() {
        let mut config = base();
        config["evals"][0]["plan_mode"] = json!("planning");
        config["evals"][0]["plan_source"] = json!("plans/add-cache.md");

        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();

        assert!(
            error.contains("plan_then_act") || error.contains("plan_only"),
            "the spelling is the problem to report: {error}"
        );
    }

    /// On its own, a plan source is an ordinary act-mode eval.
    #[test]
    fn accepts_a_plan_source_without_plan_mode() {
        let mut config = base();
        config["evals"][0]["plan_source"] = json!("plans/add-cache.md");

        validate_evals_config(&config, "evals.json")
            .expect("an eval handed a plan runs in act mode");
    }

    /// A bound of zero would dispatch turn 1 and refuse to answer anything,
    /// which is a one-shot eval written the long way round.
    #[test]
    fn rejects_a_zero_max_turns() {
        let mut config = base();
        config["evals"][0]["responder"] = json!({ "type": "llm", "max_turns": 0 });

        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();

        assert!(error.contains("max_turns"), "{error}");
    }

    #[test]
    fn assistant_message_matches_accepts_a_responder_eval() {
        let mut config = base();
        config["evals"][0]["responder"] = json!({ "type": "llm" });
        config["evals"][0]["assertions"] = json!([{
            "id": "asked",
            "type": "transcript_check",
            "check": "assistant_message_matches",
            "pattern": "timezone"
        }]);

        validate_evals_config(&config, "evals.json").unwrap();
    }

    #[test]
    fn rejects_an_empty_scripted_turns_array() {
        let mut config = base();
        config["evals"][0]["turns"] = json!([]);
        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains("turns"), "{error}");
    }

    #[test]
    fn accepts_command_check_with_optional_setup_stdout_and_exit_code() {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([
            {
                "id": "default-exit",
                "type": "command_check",
                "command": "cargo test"
            },
            {
                "id": "full",
                "type": "command_check",
                "setup_files": ["holdout/test.rs"],
                "command": "cargo test --test holdout",
                "expect_exit_code": 2,
                "expect_stdout": "2 tests passed"
            }
        ]);

        let parsed = validate_evals_config(&config, "evals.json").unwrap();
        let assertions = parsed.evals[0].assertions.as_ref().unwrap();
        let crate::core::Assertion::CommandCheck(defaulted) = &assertions[0] else {
            panic!("expected command_check");
        };
        assert_eq!(defaulted.expect_exit_code, 0);
        let crate::core::Assertion::CommandCheck(full) = &assertions[1] else {
            panic!("expected command_check");
        };
        assert_eq!(
            full.setup_files.as_deref(),
            Some(&["holdout/test.rs".into()][..])
        );
        assert_eq!(full.expect_exit_code, 2);
        assert_eq!(full.expect_stdout.as_deref(), Some("2 tests passed"));
    }

    #[test]
    fn accepts_command_check_environment_and_matrix() {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([{
            "id": "timezone-matrix",
            "type": "command_check",
            "command": "bun test",
            "env": {
                "CI": "1",
                "EMPTY": "",
                "TZ": "UTC"
            },
            "matrix": {
                "LOCALE": ["en_US", "de_DE"],
                "MODE": ["", "strict"],
                "TZ": ["UTC", "America/Los_Angeles"]
            }
        }]);

        let parsed = validate_evals_config(&config, "evals.json").unwrap();
        let crate::core::Assertion::CommandCheck(check) =
            &parsed.evals[0].assertions.as_ref().unwrap()[0]
        else {
            panic!("expected command_check");
        };
        assert_eq!(check.env.as_ref().unwrap()["CI"], "1");
        assert_eq!(check.env.as_ref().unwrap()["EMPTY"], "");
        assert_eq!(check.matrix.as_ref().unwrap()["MODE"][0], "");
        assert_eq!(
            check.matrix.as_ref().unwrap()["TZ"],
            ["UTC", "America/Los_Angeles"]
        );
    }

    #[test]
    fn accepts_command_check_timeout_and_unverifiable_exit_code() {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([{
            "id": "suite-green",
            "type": "command_check",
            "command": "npm test --silent",
            "timeout_seconds": 600,
            "unverifiable_exit_code": 125
        }]);

        let parsed = validate_evals_config(&config, "evals.json").unwrap();
        let Assertion::CommandCheck(check) = &parsed.evals[0].assertions.as_ref().unwrap()[0]
        else {
            panic!("expected command_check");
        };
        assert_eq!(check.timeout_seconds, Some(600));
        assert_eq!(check.unverifiable_exit_code, Some(125));
    }

    #[test]
    fn rejects_a_command_check_timeout_of_zero() {
        let mut config = base();
        let assertion = |timeout: u32| {
            json!([{
                "id": "c",
                "type": "command_check",
                "command": "cargo test",
                "timeout_seconds": timeout
            }])
        };
        // The same assertion with a positive timeout is valid, so the zero is the cause.
        config["evals"][0]["assertions"] = assertion(1);
        validate_evals_config(&config, "evals.json").unwrap();

        config["evals"][0]["assertions"] = assertion(0);
        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains("timeout_seconds"), "error was: {error}");
    }

    #[test]
    fn rejects_an_unverifiable_exit_code_equal_to_the_expected_exit_code() {
        let mut config = base();
        let assertion = |unverifiable_exit_code: u32| {
            json!([{
                "id": "gate",
                "type": "command_check",
                "command": "run-gate",
                "expect_exit_code": 125,
                "unverifiable_exit_code": unverifiable_exit_code
            }])
        };
        // A different declared code is valid, so the equality is the cause.
        config["evals"][0]["assertions"] = assertion(126);
        validate_evals_config(&config, "evals.json").unwrap();

        config["evals"][0]["assertions"] = assertion(125);
        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(
                "eval 'e1', command_check 'gate': unverifiable_exit_code 125 equals \
                 expect_exit_code; a command cannot both succeed and be unable to run"
            ),
            "error was: {error}"
        );
    }

    #[test]
    fn rejects_invalid_command_check_environment_names_and_nul_values() {
        for (field, value) in [
            ("env", json!({ "BAD=NAME": "value" })),
            ("env", json!({ "GOOD_NAME": "bad\u{0}value" })),
            ("matrix", json!({ "BAD=NAME": ["value"] })),
            ("matrix", json!({ "GOOD_NAME": ["bad\u{0}value"] })),
        ] {
            let mut config = base();
            config["evals"][0]["assertions"] = json!([{
                "id": "environment",
                "type": "command_check",
                "command": "true",
                field: value
            }]);

            let error = validate_evals_config(&config, "evals.json")
                .unwrap_err()
                .to_string();
            assert!(error.contains(field), "{field}: {error}");
            assert!(error.contains("environment"), "{field}: {error}");
        }
    }

    #[test]
    fn rejects_empty_or_duplicate_command_check_environment_collections() {
        for (field, value) in [
            ("env", json!({})),
            ("matrix", json!({})),
            ("matrix", json!({ "TZ": [] })),
            ("matrix", json!({ "TZ": ["UTC", "UTC"] })),
        ] {
            let mut config = base();
            config["evals"][0]["assertions"] = json!([{
                "id": "environment",
                "type": "command_check",
                "command": "true",
                field: value
            }]);

            let error = validate_evals_config(&config, "evals.json")
                .unwrap_err()
                .to_string();
            assert!(error.contains(field), "{field}: {error}");
        }
    }

    #[test]
    fn rejects_non_string_command_check_environment_values() {
        for (field, value) in [
            ("env", json!({ "CI": 1 })),
            ("env", json!({ "CI": null })),
            ("matrix", json!({ "TZ": ["UTC", 1] })),
            ("matrix", json!({ "TZ": "UTC" })),
        ] {
            let mut config = base();
            config["evals"][0]["assertions"] = json!([{
                "id": "environment",
                "type": "command_check",
                "command": "true",
                field: value
            }]);

            let error = validate_evals_config(&config, "evals.json")
                .unwrap_err()
                .to_string();
            assert!(error.contains(field), "{field}: {error}");
        }
    }

    #[test]
    fn accepts_diff_scope_with_either_or_both_thresholds() {
        for assertion in [
            json!({
                "id": "files",
                "type": "diff_scope",
                "max_files_touched": 1
            }),
            json!({
                "id": "lines",
                "type": "diff_scope",
                "max_lines_changed": 8
            }),
            json!({
                "id": "both",
                "type": "diff_scope",
                "max_files_touched": 1,
                "max_lines_changed": 8
            }),
        ] {
            let mut config = base();
            config["evals"][0]["assertions"] = json!([assertion]);
            validate_evals_config(&config, "evals.json").unwrap();
        }
    }

    #[test]
    fn rejects_diff_scope_without_a_threshold() {
        let mut config = base();
        config["evals"][0]["assertions"] = json!([{
            "id": "report-only",
            "type": "diff_scope"
        }]);
        let error = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(error.contains("diff_scope"), "{error}");
    }

    #[test]
    fn accepts_diff_scope_with_path_rules_alone_or_with_counts() {
        for assertion in [
            json!({ "id": "a", "type": "diff_scope", "allowed_paths": ["skills/**"] }),
            json!({ "id": "f", "type": "diff_scope", "forbidden_paths": ["*.lock", "src/secrets/**"] }),
            json!({
                "id": "all",
                "type": "diff_scope",
                "max_files_touched": 5,
                "allowed_paths": ["skills/**"],
                "forbidden_paths": ["skills/**/private/**"]
            }),
        ] {
            let mut config = base();
            config["evals"][0]["assertions"] = json!([assertion]);
            validate_evals_config(&config, "evals.json").unwrap();
        }
    }

    #[test]
    fn rejects_unusable_diff_scope_path_patterns() {
        for (field, patterns, needle) in [
            ("allowed_paths", json!([]), "allowed_paths"),
            ("forbidden_paths", json!([]), "forbidden_paths"),
            ("allowed_paths", json!(["/etc/**"]), "absolute"),
            ("forbidden_paths", json!(["a/../b"]), ".."),
            ("allowed_paths", json!(["src/[a"]), "valid glob"),
            ("allowed_paths", json!([""]), "allowed_paths"),
            ("allowed_paths", json!("src/**"), "allowed_paths"),
        ] {
            let mut config = base();
            config["evals"][0]["assertions"] =
                json!([{ "id": "scope", "type": "diff_scope", field: patterns }]);
            let error = validate_evals_config(&config, "evals.json")
                .unwrap_err()
                .to_string();
            assert!(error.contains(needle), "{field} {patterns}: {error}");
        }
    }

    fn with_command_check(files: &[&str], setup_files: &[&str]) -> Value {
        let mut config = base();
        config["evals"][0]["files"] = json!(files);
        config["evals"][0]["assertions"] = json!([{
            "id": "held-out",
            "type": "command_check",
            "setup_files": setup_files,
            "command": "test -f holdout/test.txt"
        }]);
        config
    }

    #[test]
    fn rejects_exact_visible_and_setup_file_overlap() {
        let config = with_command_check(&["holdout/test.txt"], &["holdout/test.txt"]);
        let err = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("overlap"), "error was: {err}");
        assert!(err.contains("holdout/test.txt"), "error was: {err}");
    }

    #[test]
    fn rejects_visible_directory_ancestor_of_setup_file() {
        let config = with_command_check(&["holdout"], &["holdout/test.txt"]);
        let err = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("overlap"), "error was: {err}");
        assert!(err.contains("holdout"), "error was: {err}");
    }

    #[test]
    fn rejects_setup_directory_ancestor_of_visible_file() {
        let config = with_command_check(&["src/main.rs"], &["src"]);
        let err = validate_evals_config(&config, "evals.json")
            .unwrap_err()
            .to_string();
        assert!(err.contains("overlap"), "error was: {err}");
        assert!(err.contains("src"), "error was: {err}");
    }

    #[test]
    fn rejects_absolute_and_escaping_setup_paths() {
        for setup in ["/tmp/holdout.txt", "../holdout.txt", "holdout/../../escape"] {
            let config = with_command_check(&["src/main.rs"], &[setup]);
            let err = validate_evals_config(&config, "evals.json")
                .unwrap_err()
                .to_string();
            assert!(err.contains("setup_files"), "{setup}: {err}");
            assert!(err.contains("relative"), "{setup}: {err}");
        }
    }

    #[test]
    fn accepts_disjoint_visible_and_setup_paths() {
        let config = with_command_check(&["src/main.rs"], &["holdout/test.txt"]);
        validate_evals_config(&config, "evals.json").unwrap();
    }

    #[test]
    fn rejects_setup_path_under_root_git_metadata() {
        for setup in [
            ".git/config",
            ".git",
            "./.git/hooks/pre-commit",
            ".GIT/config",
        ] {
            let config = with_command_check(&["src/main.rs"], &[setup]);
            let err = validate_evals_config(&config, "evals.json")
                .unwrap_err()
                .to_string();
            assert!(err.contains("'e1'"), "{setup}: {err}");
            assert!(err.contains("'held-out'"), "{setup}: {err}");
            assert!(err.contains(setup), "{setup}: {err}");
            assert!(err.contains(".git"), "{setup}: {err}");
        }
    }

    #[test]
    fn accepts_setup_paths_that_only_resemble_git_metadata() {
        for setup in [
            ".github/workflows/x.yml",
            "src/.gitkeep",
            "holdout/.git/config",
        ] {
            let config = with_command_check(&["src/main.rs"], &[setup]);
            validate_evals_config(&config, "evals.json")
                .unwrap_or_else(|error| panic!("{setup} should be accepted: {error}"));
        }
    }

    /// `base()` with an overlay file and a `files_commit` that every case below
    /// then breaks one key of.
    fn with_files_commit() -> Value {
        let mut config = base();
        config["evals"][0]["files"] = json!(["TASK.md"]);
        config["evals"][0]["files_commit"] = json!({
            "message": "refactor(cart): extract discount calculation",
            "author": "Priya Raman <priya@example.com>",
            "date": "2026-03-02T16:40:00Z"
        });
        config
    }

    fn files_commit_error(config: &Value) -> String {
        validate_evals_config(config, "evals.json")
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn accepts_a_files_commit_beside_files() {
        let parsed = validate_evals_config(&with_files_commit(), "evals.json").unwrap();
        let files_commit = parsed.evals[0].files_commit.as_ref().unwrap();
        assert_eq!(
            files_commit.message,
            "refactor(cart): extract discount calculation"
        );
    }

    #[test]
    fn rejects_files_commit_without_files() {
        let mut config = with_files_commit();
        config["evals"][0].as_object_mut().unwrap().remove("files");
        let error = files_commit_error(&config);
        assert!(
            error.contains("eval 'e1': files_commit needs files"),
            "{error}"
        );

        config["evals"][0]["files"] = json!([]);
        let error = files_commit_error(&config);
        assert!(error.contains("files_commit needs files"), "{error}");
    }

    #[test]
    fn rejects_a_blank_or_nul_files_commit_message() {
        for message in ["   ", "a\u{0}b"] {
            let mut config = with_files_commit();
            config["evals"][0]["files_commit"]["message"] = json!(message);
            let error = files_commit_error(&config);
            assert!(
                error.contains("files_commit.message"),
                "{message:?}: {error}"
            );
        }
    }

    #[test]
    fn rejects_a_files_commit_author_that_is_not_name_and_email() {
        for author in ["Priya Raman", "Priya <p>"] {
            let mut config = with_files_commit();
            config["evals"][0]["files_commit"]["author"] = json!(author);
            let error = files_commit_error(&config);
            assert!(error.contains("files_commit.author"), "{author}: {error}");
            assert!(error.contains("'Name <email>'"), "{author}: {error}");
            assert!(error.contains(&format!("{author:?}")), "{author}: {error}");
        }
    }

    #[test]
    fn rejects_a_files_commit_date_that_is_not_whole_second_rfc3339() {
        for date in [
            "2026-03-02",
            "2026-03-02T16:40:00",
            "2026-03-02T16:40:00.5Z",
            "2026-13-02T16:40:00Z",
        ] {
            let mut config = with_files_commit();
            config["evals"][0]["files_commit"]["date"] = json!(date);
            let error = files_commit_error(&config);
            assert!(error.contains("files_commit.date"), "{date}: {error}");
            assert!(error.contains(&format!("{date:?}")), "{date}: {error}");
        }
    }

    #[test]
    fn accepts_a_files_commit_date_with_an_offset() {
        let mut config = with_files_commit();
        config["evals"][0]["files_commit"]["date"] = json!("2026-03-02T16:40:00-05:00");
        validate_evals_config(&config, "evals.json").unwrap();
    }

    #[test]
    fn rejects_a_files_commit_with_a_missing_or_unknown_key() {
        let mut config = with_files_commit();
        config["evals"][0]["files_commit"]
            .as_object_mut()
            .unwrap()
            .remove("date");
        assert!(files_commit_error(&config).contains("date"));

        let mut config = with_files_commit();
        config["evals"][0]["files_commit"]["extra"] = json!(1);
        assert!(validate_evals_config(&config, "evals.json").is_err());
    }
}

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
