//! Whether a whole shell command only reads.
//!
//! Transcript ordering asks this about a command an agent ran before it asked a question or
//! presented a plan. The write guard never does, so nothing here changes what the guard blocks.

use super::shell_targets::{DynamicKind, ShellToken, ShellWord, lex_shell};
use super::shell_writes::{is_stream_device, only_reads_or_waits, wrapped_script};

/// Whether every command in `command`, through any pipeline or list, only reads.
///
/// `false` means unproven, not that the command writes. Programs that the user, the project or Git
/// is configured to run, such as an external diff tool, are not visible in a command and are not
/// considered.
pub(crate) fn is_read_only_command(command: &str) -> bool {
    let lexed = lex_shell(command);
    match wrapped_script(&lexed.tokens) {
        Some(script) => !lexed.malformed && every_command_reads(script),
        None => every_command_reads(command),
    }
}

fn every_command_reads(command: &str) -> bool {
    let lexed = lex_shell(command);
    // The lexer skips heredoc bodies, where the shell still runs substitutions.
    if lexed.malformed || command.contains("<<") {
        return false;
    }
    let tokens_are_inert = lexed
        .tokens
        .iter()
        .enumerate()
        .all(|(index, token)| match token {
            ShellToken::Word(word) => is_inert(word),
            ShellToken::OutputRedirect => matches!(
                lexed.tokens.get(index + 1),
                Some(ShellToken::Word(target)) if is_stream_device(target)
            ),
            _ => true,
        });
    let mut commands = lexed
        .command_segments()
        .filter(|words| !words.is_empty())
        .peekable();
    tokens_are_inert && commands.peek().is_some() && commands.all(|words| only_reads(&words))
}

/// A word that is literal, a plain glob, or uses no variable but `$?`, which is always a number. A
/// line break can hide an option: after a continued line the lexer reports `\n-delete` where the
/// shell sees `-delete`.
fn is_inert(word: &ShellWord) -> bool {
    let known_expansion = || {
        word.dynamic_prefix.as_ref().is_some_and(|prefix| {
            let expansion = &word.value[prefix.literal.len()..];
            (prefix.kind == DynamicKind::Glob || expansion.starts_with("$?"))
                && !word.value.replace("$?", "").contains(['$', '`'])
        })
    };
    !word.value.contains('\n') && (!word.dynamic || known_expansion())
}

/// The commands whose every use only reads, and the uses of `find`, `rg` and `git` that do. A glob
/// could expand to an option, so these three take literal arguments alone.
fn only_reads(words: &[&ShellWord]) -> bool {
    let [executable, args @ ..] = words else {
        return false;
    };
    let name = executable.value.as_str();
    if only_reads_or_waits(name) || matches!(name, "grep" | "wc") {
        return true;
    }
    if args.iter().any(|arg| arg.dynamic) {
        return false;
    }
    let args: Vec<&str> = args.iter().map(|arg| arg.value.as_str()).collect();
    match name {
        "find" => !args.iter().any(|arg| find_acts(arg)),
        "rg" => !args
            .iter()
            .any(|arg| matches!(option_name(arg), "--pre" | "--hostname-bin")),
        "git" => git_only_reads(&args),
        _ => false,
    }
}

/// `find`'s actions that run a command, delete a file or write one.
fn find_acts(arg: &str) -> bool {
    matches!(
        arg,
        "-delete"
            | "-exec"
            | "-execdir"
            | "-ok"
            | "-okdir"
            | "-fls"
            | "-fprint"
            | "-fprint0"
            | "-fprintf"
    )
}

fn git_only_reads(args: &[&str]) -> bool {
    let Some((subcommand, args)) = args.split_first() else {
        return false;
    };
    match *subcommand {
        "status" | "ls-files" | "rev-parse" => true,
        // `--output` writes the diff to a file, and Git accepts shortened option names.
        "diff" | "log" => !args.iter().any(|arg| {
            let name = option_name(arg);
            name == "--o" || name.starts_with("--ou")
        }),
        // A name creates a branch, so only the listing options are allowed.
        "branch" => args.iter().all(|arg| {
            matches!(
                *arg,
                "--show-current" | "--list" | "-a" | "--all" | "-r" | "--remotes" | "-v" | "-vv"
            )
        }),
        "worktree" => args.first() == Some(&"list"),
        _ => false,
    }
}

/// `--option` from `--option=value`.
fn option_name(arg: &str) -> &str {
    arg.split_once('=').map_or(arg, |(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspections_are_read_only_as_a_whole() {
        for command in [
            "cat greet.sh",
            "ls -la && find . -name 'greet.sh' -not -path './.git/*' && cat greet.sh 2>/dev/null",
            "git ls-files | head -50; cat greet.sh; ls -la",
            "git branch --show-current && git status --porcelain && git worktree list",
            "rg --files | head -80",
            "pwd && rg --files -g 'AGENTS.md' -g '!node_modules' -g '!vendor' | head -40",
            "git status -sb && git log --oneline | head -5 && find . -name '*.sh' | head -20",
            "git status -sb && find . -name 'greet*' && cat -A greet.sh 2>/dev/null | head -50",
            "git status -sb && find . -path ./.git -prune -o -type f -print | grep -v '^./tmp' | head -50 && cat greet.sh 2>/dev/null",
            "git branch --show-current; echo \"---\"; git worktree list; echo '---'; git log --oneline -3",
            "git diff -- greet.sh; git status --short; wc -l greet.sh",
            "ls missing || true",
            "ls -la && ls tmp 2>/dev/null; git rev-parse --is-inside-work-tree; echo \"exit=$?\"",
            "cat a; echo $? $?",
            "(cat a; cat b) 2>&1 | head",
            "cat a\nls",
            "cat *.md src/*.rs",
            "grep -rn 'a$' src",
            "git branch",
            "git branch -a -vv",
            "/bin/zsh -lc 'rg --files | head -80'",
            "bash -c \"git status --short && echo '---' && ls\"",
        ] {
            assert!(is_read_only_command(command), "{command}");
        }
    }

    #[test]
    fn a_command_with_any_unproven_part_is_not_read_only() {
        for command in [
            "",
            "# only a comment",
            // Programs and files the runner knows nothing about.
            "python script.py",
            "sh greet.sh Max",
            "ls && sh greet.sh Max",
            "cat list | xargs rm",
            "cat script | sh",
            "./cat a",
            "/task/cat a",
            "rg --files | tee files.txt",
            // Redirections to a file.
            "echo x > src/a",
            "ls && echo x >> src/a",
            "git diff > /tmp/patch",
            "ls &> listing",
            "cat a <> b",
            "ls 2>\"$LOG\"",
            // Expansions, substitutions and heredocs.
            "cat \"$FILE\"",
            "echo \"$? $(touch x)\"",
            "echo $?`touch x`",
            "echo ~$?",
            "find . -maxdepth $?",
            "echo $(touch x)",
            "echo \"$(touch x)\"",
            "echo `touch x`",
            "echo \"`touch x`\"",
            "cat *\"$(touch x)\"",
            "cat <(touch x)",
            "ls ~/notes",
            "cat <<EOF\n$(touch x)\nEOF",
            "cat <<<x",
            // Variables, functions and compound commands.
            "PATH=. ls",
            "GIT_EXTERNAL_DIFF=./evil git diff",
            "cat() { rm x; }; cat y",
            "if true; then ls; fi",
            "for f in a b; do cat a; done",
            // Options that run a program or write a file.
            "find . -name '*.tmp' -delete",
            "find . -exec rm {} +",
            "find . -exec cat x ';'",
            "find . -execdir rm x ';'",
            "find . -ok rm x ';'",
            "find . -okdir rm x ';'",
            "find . -fprint out",
            "find . -fprint0 out",
            "find . -fprintf out '%p'",
            "find . -fls out",
            "find . \\\n-delete",
            "find *",
            "rg --pre ./evil x",
            "rg --pre=./evil x",
            "rg --hostname-bin ./evil x",
            "rg --hostname-bin=./evil x",
            "git diff --output=patch",
            "git diff --output patch",
            "git log -p --outpu=patch",
            // Git commands that change something, or that the reader does not know.
            "git",
            "git checkout main",
            "git stash",
            "git -c alias.x='!rm y' x",
            "git branch feature",
            "git branch -D feature",
            "git branch --list -D feature",
            "git worktree",
            "git worktree add ../x",
            "git worktree prune",
            // Text the shell would refuse to run.
            "cat 'a",
            "bash -c 'ls",
            // Only one wrapper is opened.
            "bash -c 'bash -c \"ls\"'",
            "bash -c 'ls && touch x'",
            "bash script.sh",
        ] {
            assert!(!is_read_only_command(command), "{command}");
        }
    }
}
