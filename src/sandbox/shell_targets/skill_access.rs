use super::{
    DynamicKind, DynamicPrefix, ShellToken, ShellWord, is_leading_reserved_word, lex_shell,
};

/// Whether a shell command runs one of `read_commands` with `expected` as a
/// complete, literal argument. Literal wrapper scripts (for example
/// `zsh -lc "sed ... /path"`) are scanned recursively. Dynamic words and
/// output-redirection targets never count as deterministic access evidence.
pub(crate) fn command_reads_literal_path(
    command: &str,
    expected: &str,
    read_commands: &[String],
) -> bool {
    fn segment_reads(words: &[ShellWord], expected: &str, read_commands: &[String]) -> bool {
        let Some(command_index) = words.iter().position(|word| !word.is_assignment()) else {
            return false;
        };
        let Some(name) = words[command_index].executable_name() else {
            return false;
        };
        read_commands.iter().any(|allowed| allowed == name)
            && words[command_index + 1..].iter().any(|word| {
                !word.dynamic && crate::core::fs::normalize_separators(&word.value) == expected
            })
    }

    fn scan(command: &str, expected: &str, read_commands: &[String], depth: usize) -> bool {
        let lexed = lex_shell(command);
        if lexed.malformed {
            return false;
        }
        let mut segment = Vec::new();
        let mut skip_output_target = false;
        for token in lexed.tokens {
            match token {
                ShellToken::Word(word) => {
                    if skip_output_target {
                        skip_output_target = false;
                        continue;
                    }
                    segment.push(word);
                }
                // One native exit code cannot establish which member of a
                // compound command succeeded, so deterministic evidence is
                // limited to a single command segment.
                ShellToken::Pipe | ShellToken::Separator => return false,
                ShellToken::OutputRedirect => skip_output_target = true,
                ShellToken::FdDuplicate | ShellToken::InputRedirect => {}
            }
        }
        segment_reads(&segment, expected, read_commands)
            || depth < 2
                && literal_wrapper_script(&segment)
                    .is_some_and(|script| scan(script, expected, read_commands, depth + 1))
    }

    let expected = crate::core::fs::normalize_separators(expected);
    scan(command, &expected, read_commands, 0)
}

fn literal_wrapper_script(words: &[ShellWord]) -> Option<&str> {
    let command_index = words.iter().position(|word| !word.is_assignment())?;
    let name = words[command_index].executable_name()?;
    if !matches!(name, "sh" | "bash" | "dash" | "ksh" | "zsh") {
        return None;
    }

    let args = &words[command_index + 1..];
    let command_option = args.iter().position(|word| {
        !word.dynamic
            && word.value.starts_with('-')
            && word.value != "--"
            && word.value[1..].contains('c')
    })?;
    let script = args.get(command_option + 1)?;
    (!script.dynamic).then_some(script.value.as_str())
}

/// Commands that print or search a file's content, so naming the staged
/// `SKILL.md` as an argument shows the agent opened it. `ls`, `stat`, `test`,
/// `git ls-files`, `echo` and `wc` are absent on purpose: they touch the path
/// without reading what the skill says.
pub(crate) const STAGED_READ_COMMANDS: &[&str] = &[
    "cat", "head", "tail", "sed", "less", "more", "bat", "nl", "tac", "awk", "grep", "rg",
];

/// Whether `command` reads the staged `SKILL.md` at `staged_path`: a
/// [`STAGED_READ_COMMANDS`] command, at the head of any one segment of a
/// compound command, with an argument that names the staged path.
///
/// Best-effort evidence, deliberately looser than [`command_reads_literal_path`]:
/// an argument may be relative (the agent runs from the environment root) or a
/// glob that matches the staged path, and any segment of a `;`, `&&`, `||` or
/// `|` chain may be the read. It can say the file was opened, never that the
/// command succeeded. Output-redirection targets, expansions and a malformed
/// command never count. Literal wrapper scripts (`bash -lc "cat …"`) are
/// scanned two levels deep.
pub(crate) fn command_reads_staged_path(command: &str, staged_path: &str) -> bool {
    scan_for_staged_read(
        command,
        &crate::core::fs::normalize_separators(staged_path),
        0,
    )
}

fn scan_for_staged_read(command: &str, staged: &str, depth: usize) -> bool {
    let lexed = lex_shell(command);
    if lexed.malformed {
        return false;
    }
    segments(lexed.tokens).iter().any(|words| {
        segment_reads_staged(words, staged)
            || depth < 2
                && literal_wrapper_script(words)
                    .is_some_and(|script| scan_for_staged_read(script, staged, depth + 1))
    })
}

/// The words of each command in `tokens`, split at every pipe and command
/// boundary. The word after an output redirect is dropped: it is written, not
/// read.
fn segments(tokens: Vec<ShellToken>) -> Vec<Vec<ShellWord>> {
    let mut segments = Vec::new();
    let mut current = Vec::new();
    let mut skip_output_target = false;
    for token in tokens {
        match token {
            ShellToken::Word(word) => {
                if skip_output_target {
                    skip_output_target = false;
                } else {
                    current.push(word);
                }
            }
            ShellToken::Pipe | ShellToken::Separator => {
                segments.push(std::mem::take(&mut current));
                skip_output_target = false;
            }
            ShellToken::OutputRedirect => skip_output_target = true,
            ShellToken::FdDuplicate | ShellToken::InputRedirect => {}
        }
    }
    segments.push(current);
    segments
}

fn segment_reads_staged(words: &[ShellWord], staged: &str) -> bool {
    // A leading `!` is not skipped: it inverts the exit status, so a successful
    // `! cat` means the read failed, and the segment's command is `!`.
    let skippable = |word: &ShellWord| is_leading_reserved_word(word) && word.value != "!";
    let Some(command_index) = words
        .iter()
        .position(|word| !word.is_assignment() && !skippable(word))
    else {
        return false;
    };
    let Some(name) = words[command_index].executable_name() else {
        return false;
    };
    STAGED_READ_COMMANDS.contains(&name)
        && words[command_index + 1..]
            .iter()
            .any(|word| word_names_staged_path(word, staged))
}

/// Whether `word` is a spelling of `staged`: the path itself, a relative
/// suffix of it, or a glob that matches it. A bare file name (no `/`) never
/// counts, nor does anything that still has an expansion to resolve. The `..`
/// refusal is defensive: a staged path never has a `..` segment, so the
/// comparisons below could not match such a word anyway, and the early return
/// keeps that true if staged paths ever change.
fn word_names_staged_path(word: &ShellWord, staged: &str) -> bool {
    let normalized = crate::core::fs::normalize_separators(&word.value);
    let candidate = normalized.strip_prefix("./").unwrap_or(&normalized);
    if candidate.starts_with('~')
        || candidate.contains(['$', '`', '(', ')'])
        || candidate.split('/').any(|segment| segment == "..")
    {
        return false;
    }
    if !word.dynamic {
        return candidate == staged
            || candidate.contains('/') && staged.ends_with(&format!("/{candidate}"));
    }
    matches!(
        &word.dynamic_prefix,
        Some(DynamicPrefix {
            kind: DynamicKind::Glob,
            ..
        })
    ) && candidate.contains('/')
        && glob_matches(candidate, staged)
}

/// Whether the glob `pattern` matches `staged`. An absolute pattern matches as
/// written; a relative one matches under any directory, since the agent's
/// working directory is not recorded. `*` stays inside one path segment, and an
/// invalid pattern matches nothing.
fn glob_matches(pattern: &str, staged: &str) -> bool {
    let anchored = if pattern.starts_with('/') {
        pattern.to_string()
    } else {
        format!("**/{pattern}")
    };
    globset::GlobBuilder::new(&anchored)
        .literal_separator(true)
        .build()
        .is_ok_and(|glob| glob.compile_matcher().is_match(staged))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAGED: &str =
        "/work/env/.claude/skills/slow-powers-eval-1-with_skill__hardening-plans/SKILL.md";
    const REL: &str = ".claude/skills/slow-powers-eval-1-with_skill__hardening-plans/SKILL.md";

    fn reads(command: &str) -> bool {
        command_reads_staged_path(command, STAGED)
    }

    #[test]
    fn staged_read_matches_a_relative_path_in_a_semicolon_chain() {
        assert!(reads(&format!(
            "grep -rn foo src; cat src/domain/storage.test.ts | head -60; cat {REL}"
        )));
    }

    #[test]
    fn staged_read_matches_a_relative_glob_after_and_and() {
        assert!(reads(
            "git ls-files && cat .claude/skills/*hardening-plans/SKILL.md"
        ));
    }

    #[test]
    fn staged_read_matches_absolute_and_dot_slash_paths() {
        assert!(reads(&format!("cat {STAGED}")));
        assert!(reads(&format!("sed -n 1,40p ./{REL}")));
        assert!(reads(&format!("head -20 < {REL}")));
    }

    #[test]
    fn staged_read_matches_inside_a_shell_wrapper() {
        assert!(reads(&format!("bash -lc \"cat {REL}\"")));
    }

    #[test]
    fn assignment_values_leave_literal_read_evidence_intact() {
        let readers = ["cat".to_string()];
        for command in [
            format!(r#"HOME="$PWD/tmp" cat {STAGED}"#),
            format!("MODE=ci LANG=$LOCALE bash -lc 'cat {STAGED}'"),
        ] {
            assert!(reads(&command), "{command}");
            assert!(
                command_reads_literal_path(&command, STAGED, &readers),
                "{command}"
            );
        }
        for prefix in ["1BAD=x", "not-a-name=1", "$NAME=x", "X$NAME=y", "bin/cat=x"] {
            let command = format!("{prefix} cat {STAGED}");
            assert!(!reads(&command), "{command}");
            assert!(
                !command_reads_literal_path(&command, STAGED, &readers),
                "{command}"
            );
        }
    }

    #[test]
    fn staged_read_glob_matches_hidden_directories() {
        assert!(reads("cat /work/env/.claude/skills/*/SKILL.md"));
        assert!(reads("cat .claude/skills/*/SKILL.md"));
    }

    #[test]
    fn staged_read_ignores_commands_that_do_not_read_content() {
        for command in [
            format!("echo {REL}"),
            format!("ls {REL}"),
            format!("wc -l {REL}"),
            format!("git ls-files {REL}"),
            format!("test -f {REL}"),
        ] {
            assert!(!reads(&command), "{command}");
        }
    }

    #[test]
    fn staged_read_ignores_look_alike_paths() {
        for command in [
            format!("cat {REL}.bak"),
            "cat .claude/skills/slow-powers-eval-1-with_skill__hardening-plans/references/x.md"
                .to_string(),
            "cat .claude/skills/other-skill/SKILL.md".to_string(),
            "cat SKILL.md".to_string(),
            format!("cat ../../{REL}"),
            // `*` stays inside one path segment, so it cannot span `skills/<slug>/`.
            "cat .claude/*/SKILL.md".to_string(),
        ] {
            assert!(!reads(&command), "{command}");
        }
    }

    #[test]
    fn staged_read_ignores_output_targets_expansions_and_bare_globs() {
        for command in [
            format!("cat > {REL}"),
            "cat $SKILL".to_string(),
            format!("cat \"$HOME/{REL}\""),
            format!("cat ~/{REL}"),
            "cat *.md".to_string(),
            "cat docs/*.md".to_string(),
        ] {
            assert!(!reads(&command), "{command}");
        }
    }

    #[test]
    fn literal_path_matcher_still_rejects_compound_commands() {
        let read_commands = vec!["cat".to_string()];
        let command =
            format!("grep -rn foo src; cat src/domain/storage.test.ts | head -60; cat {STAGED}");
        assert!(!command_reads_literal_path(
            &command,
            STAGED,
            &read_commands
        ));
    }

    #[test]
    fn staged_read_matches_inside_if_and_for_bodies() {
        assert!(reads(&format!("if true; then cat {REL}; fi")));
        assert!(reads(&format!("for f in x; do cat {REL}; done")));
        assert!(reads(&format!(
            "if test -f a; then true; else sed -n 1p {REL}; fi"
        )));
    }

    #[test]
    fn staged_read_ignores_a_negated_read() {
        // `!` inverts the exit status, so a successful `! cat` means cat failed.
        assert!(!reads(&format!("! cat {REL}")));
        assert!(!reads(&format!("if true; then ! cat {REL}; fi")));
    }

    #[test]
    fn literal_read_rejects_a_leading_negation() {
        let read_commands = vec!["cat".to_string()];
        assert!(!command_reads_literal_path(
            &format!("! cat {STAGED}"),
            STAGED,
            &read_commands
        ));
    }
}
