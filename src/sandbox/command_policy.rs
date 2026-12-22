//! Configured shell-command allowances for the write guard.

use std::path::Path;

use crate::core::GuardPolicyConfig;

use super::policy::BashClassification;
use super::shell_targets::{ShellToken, ShellWord, lex_shell};
use super::wrappers::{WrapperScope, executable_index};

pub(super) const COMMAND_POLICY_REASON: &str = "command not allowed by eval guard policy";

pub(crate) fn validate_policy_syntax(policy: &GuardPolicyConfig) -> Result<(), String> {
    for tool in &policy.allow_tools {
        if tool.is_empty()
            || tool
                != Path::new(tool)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("")
            || !tool
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-+_.".contains(&byte))
        {
            return Err(format!(
                "allow_tools entry {tool:?} must be a literal executable basename or an MCP tool name"
            ));
        }
    }
    for rule in &policy.allow_commands {
        parsed_rule(rule).map_err(|reason| format!("allow_commands entry {rule:?} {reason}"))?;
    }
    Ok(())
}

const SHELL_WRAPPERS: [&str; 5] = ["sh", "bash", "dash", "ksh", "zsh"];

/// Find a shell's command flag among its leading options. A positional
/// argument ends the search so that script files keep their own arguments.
fn wrapper_command_flag(literal: &[String]) -> Option<usize> {
    for (offset, word) in literal.iter().enumerate().skip(1) {
        if is_command_flag_cluster(word) {
            return Some(offset);
        }
        if !word.starts_with('-') || word == "--" {
            return None;
        }
    }
    None
}

/// A short-flag cluster that contains `c`: `-c`, `-lc`, `-ec`, `-lic`.
fn is_command_flag_cluster(word: &str) -> bool {
    word.strip_prefix('-').is_some_and(|flags| {
        !flags.is_empty()
            && flags.bytes().all(|byte| byte.is_ascii_alphabetic())
            && flags.contains('c')
    })
}

enum NormalizedCommand {
    Words(Vec<String>),
    Script(String),
}

fn normalized_command(words: &[&ShellWord]) -> Option<NormalizedCommand> {
    let command = executable_index(words, WrapperScope::Policy)?;
    let name = words[command].executable_name()?;
    let mut literal = Vec::with_capacity(words.len() - command);
    literal.push(name.to_string());
    for word in &words[command + 1..] {
        literal.push(if word.dynamic {
            "\0dynamic".to_string()
        } else {
            word.value.clone()
        });
    }
    if SHELL_WRAPPERS.contains(&name)
        && let Some(flag) = wrapper_command_flag(&literal)
    {
        return Some(NormalizedCommand::Script(literal.get(flag + 1)?.clone()));
    }
    Some(NormalizedCommand::Words(literal))
}

/// Rules stay literal at every level. Dropping a redirect when parsing an
/// allowance could grant a broader prefix than the author specified.
fn parsed_rule(rule: &str) -> Result<Vec<String>, &'static str> {
    let lexed = lex_shell(rule);
    if lexed.malformed
        || lexed.tokens.is_empty()
        || lexed
            .tokens
            .iter()
            .any(|token| !matches!(token, ShellToken::Word(word) if !word.dynamic))
    {
        return Err(
            "must be one literal shell command without operators, redirects, or expansions",
        );
    }
    let words = lexed.command_segments().next().unwrap_or_default();
    let invalid = "must begin with a literal executable";
    if words.first().is_some_and(|word| word.is_assignment()) {
        return Err(invalid);
    }
    match normalized_command(&words).ok_or(invalid)? {
        NormalizedCommand::Words(words) => Ok(words),
        NormalizedCommand::Script(script) => parsed_rule(&script),
    }
}

fn segment_denied(words: &[&ShellWord], policy: &GuardPolicyConfig, malformed: bool) -> bool {
    if words
        .iter()
        .copied()
        .find(|word| !word.is_assignment())
        .and_then(ShellWord::executable_name)
        .is_some_and(|tool| policy.allow_tools.iter().any(|allowed| allowed == tool))
    {
        return false;
    }
    let Some(normalized) = normalized_command(words) else {
        return false;
    };
    let actual = match normalized {
        NormalizedCommand::Words(words) => words,
        NormalizedCommand::Script(script) => {
            return malformed || classify_command_policy(&script, policy).is_some();
        }
    };
    let Some(tool) = actual.first() else {
        return false;
    };

    if policy.allow_tools.iter().any(|allowed| allowed == tool) {
        return false;
    }

    let mut claimed = false;
    for rule in &policy.allow_commands {
        let Ok(rule) = parsed_rule(rule) else {
            continue;
        };
        if rule.first() == Some(tool) {
            claimed = true;
            if !malformed && actual.starts_with(&rule) {
                return false;
            }
        }
    }
    claimed
        || super::guard_profiles::claims_command(&actual)
        || super::mutation_targets::segment_is_recognized(words)
}

fn literal_shell_script(words: &[&ShellWord]) -> Option<String> {
    match normalized_command(words)? {
        NormalizedCommand::Script(script) if !script.contains('\0') => Some(script),
        _ => None,
    }
}

pub(super) fn literal_shell_scripts(command: &str) -> Vec<String> {
    lex_shell(command)
        .command_segments()
        .filter_map(|words| literal_shell_script(&words))
        .collect()
}

/// The audit reports uncertainty once per tool call, independently of any
/// denial in the same command. Never evaluate an expansion to resolve it.
pub(crate) fn has_unresolved_executable(command: &str) -> bool {
    lex_shell(command).command_segments().any(|words| {
        let Some(index) = executable_index(&words, WrapperScope::Audit) else {
            return false;
        };
        let word = words[index];
        if word.dynamic {
            // These shell tests and the end of a group contain characters
            // that the path scanner conservatively marks as globs.
            return !matches!(word.value.as_str(), "[" | "[[" | "}");
        }
        word.executable_name()
            .is_some_and(|name| SHELL_WRAPPERS.contains(&name))
            && literal_shell_script(&words[index..])
                .is_some_and(|script| has_unresolved_executable(&script))
    })
}

pub(super) fn classify_command_policy(
    command: &str,
    policy: &GuardPolicyConfig,
) -> Option<BashClassification> {
    let lexed = lex_shell(command);
    lexed.command_segments().find_map(|words| {
        segment_denied(&words, policy, lexed.malformed).then(|| policy_denial(&words))
    })
}

fn policy_denial(segment: &[&ShellWord]) -> BashClassification {
    let text = segment
        .iter()
        .map(|word| word.value.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    BashClassification {
        reason: COMMAND_POLICY_REASON,
        resolved_targets: Vec::new(),
        detail: Some(text),
    }
}
