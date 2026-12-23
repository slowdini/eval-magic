//! Which files a shell command writes, bounds aside.
//!
//! The write guard asks whether a recognized write lands outside the task
//! environment. Transcript ordering asks a different question — did this call write
//! at all, and where — so this runs the same recognizers with no allowed root,
//! which makes every recognized write report itself.

use std::path::Path;

use super::command_policy::literal_shell_scripts;
use super::mutation_targets::classify_write_segments;
use super::policy::BashClassification;
use super::shell_targets::{ShellToken, ShellWord, classify_output_targets, lex_shell};

/// Relative targets resolve against the filesystem root: a run record carries no
/// task-environment root, so `src/lib.rs` is reported as `/src/lib.rs`.
const RELATIVE_BASE: &str = "/";

/// One filesystem write a shell command performs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellWrite {
    /// Why the recognizer called it a write, such as `file copy (cp)`.
    pub reason: &'static str,
    /// The resolved paths written. Empty when the target is dynamic.
    pub targets: Vec<String>,
}

impl From<BashClassification> for ShellWrite {
    fn from(classification: BashClassification) -> Self {
        Self {
            reason: classification.reason,
            targets: classification.resolved_targets,
        }
    }
}

/// Every recognized write in `command`, including inside `sh -c` scripts.
pub fn shell_writes(command: &str) -> Vec<ShellWrite> {
    shell_writes_at(command, Path::new(RELATIVE_BASE))
}

/// Recognized writes with relative targets resolved from the action's working directory.
pub fn shell_writes_at(command: &str, cwd: &Path) -> Vec<ShellWrite> {
    let mut writes = Vec::new();
    collect(command, cwd, &mut writes);
    writes
}

fn collect(command: &str, cwd: &Path, writes: &mut Vec<ShellWrite>) {
    writes.extend(
        classify_output_targets(command, &[], cwd)
            .into_iter()
            .chain(classify_write_segments(command, cwd))
            .map(ShellWrite::from),
    );
    for script in literal_shell_scripts(command) {
        collect(&script, cwd, writes);
    }
}

/// Targets of a single literal command whose successful execution confirms its writes.
/// Complex syntax or an executable with other possible side effects leaves the effect unknown.
pub(crate) fn scalar_shell_targets(command: &str) -> Option<Vec<String>> {
    scalar_targets(command, true)
}

fn scalar_targets(command: &str, allow_wrapper: bool) -> Option<Vec<String>> {
    let lexed = lex_shell(command.trim());
    if lexed.malformed
        || lexed.tokens.iter().any(|token| match token {
            ShellToken::Word(word) => word.dynamic,
            ShellToken::Separator | ShellToken::Pipe => true,
            _ => false,
        })
    {
        return None;
    }
    if allow_wrapper && let Some(script) = wrapped_script(&lexed.tokens) {
        return scalar_targets(script, false);
    }
    let words = lexed.command_segments().next()?;
    let executable = words.first()?.value.as_str();
    let read_or_wait = only_reads_or_waits(executable);
    if !read_or_wait
        && !matches!(words.as_slice(), [_, target] if
            matches!(executable, "touch" | "mkdir" | "rm" | "tee") && !target.value.starts_with('-')
        )
    {
        return None;
    }
    // Keep the lexical target spellings so relative paths still require an action cwd.
    let mut targets = Vec::new();
    for (index, token) in lexed.tokens.iter().enumerate() {
        if *token == ShellToken::OutputRedirect {
            let Some(ShellToken::Word(word)) = lexed.tokens.get(index + 1) else {
                return None;
            };
            if !is_stream_device(word) {
                targets.push(word.value.clone());
            }
        }
    }
    if !read_or_wait {
        targets.push(words[1].value.clone());
    }
    Some(targets)
}

/// The script of a command that is nothing but `<shell> -c <script>`.
pub(super) fn wrapped_script(tokens: &[ShellToken]) -> Option<&str> {
    let [
        ShellToken::Word(shell),
        ShellToken::Word(flag),
        ShellToken::Word(script),
    ] = tokens
    else {
        return None;
    };
    let literal = !shell.dynamic && !flag.dynamic && !script.dynamic;
    (literal
        && matches!(flag.value.as_str(), "-c" | "-lc" | "-cl")
        && matches!(
            shell.value.as_str(),
            "sh" | "bash"
                | "zsh"
                | "/bin/sh"
                | "/bin/bash"
                | "/bin/zsh"
                | "/usr/bin/sh"
                | "/usr/bin/bash"
                | "/usr/bin/zsh"
        ))
    .then_some(script.value.as_str())
}

/// Commands that write nothing but their output streams, whatever their arguments are.
pub(super) fn only_reads_or_waits(executable: &str) -> bool {
    matches!(
        executable,
        "cat"
            | "head"
            | "tail"
            | "ls"
            | "pwd"
            | "sleep"
            | "echo"
            | "printf"
            | ":"
            | "true"
            | "false"
    )
}

/// Whether a redirection to this word opens no file on disk.
pub(super) fn is_stream_device(target: &ShellWord) -> bool {
    matches!(
        target.value.as_str(),
        "/dev/null" | "/dev/stdout" | "/dev/stderr"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::policy::OUTPUT_REDIRECTION_REASON;

    fn targets(command: &str) -> Vec<Vec<String>> {
        shell_writes(command)
            .into_iter()
            .map(|write| write.targets)
            .collect()
    }

    #[test]
    fn shell_writes_use_action_cwd_without_changing_legacy_targets() {
        let command = "bash -c 'echo x > file; touch ../sibling; touch /outside'";
        let targets_at = |writes: Vec<ShellWrite>| {
            writes
                .into_iter()
                .flat_map(|write| write.targets)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            targets_at(shell_writes_at(command, Path::new("/task/sub"))),
            ["/task/sub/file", "/task/sibling", "/outside"]
        );
        assert_eq!(
            targets_at(shell_writes(command)),
            ["/file", "/sibling", "/outside"]
        );
    }

    #[test]
    fn recognizes_redirects_and_heredocs() {
        // The heredoc body, including the redirect inside it, is not parsed.
        let writes = shell_writes("cat > src/a.rs <<'EOF'\nprintf x > \"$OUT\"\nEOF");
        assert_eq!(
            writes,
            vec![ShellWrite {
                reason: OUTPUT_REDIRECTION_REASON,
                targets: vec!["/src/a.rs".to_string()],
            }]
        );

        assert_eq!(
            targets("echo x >> /tmp/a"),
            vec![vec!["/tmp/a".to_string()]]
        );
        assert_eq!(shell_writes("cmd &>out.txt").len(), 1);
    }

    #[test]
    fn redirections_and_copies_keep_separate_targets() {
        assert_eq!(targets("cp src dst 2>log"), [vec!["/log"], vec!["/dst"]]);
        assert_eq!(targets("cp src 2 2>&1"), [vec!["/2"]]);
    }

    #[test]
    fn recognizes_tee_including_the_test_that_captures_its_own_output() {
        // The `2>&1` is a descriptor duplication, not a file write.
        let writes = shell_writes("cargo test 2>&1 | tee run.log");
        assert_eq!(writes.len(), 1, "{writes:?}");
        assert_eq!(writes[0].targets, vec!["/run.log".to_string()]);
    }

    #[test]
    fn recognizes_the_filesystem_mutators() {
        let table = [
            ("touch x", "file creation (touch)", "/x"),
            ("mkdir -p d/e", "directory creation (mkdir)", "/d/e"),
            ("rm f", "file removal (rm)", "/f"),
            ("cp a b", "file copy (cp)", "/b"),
            ("mv a b", "file move (mv)", "/b"),
            ("install a b", "file install (install)", "/b"),
            ("sed -i s/a/b/ f.rs", "in-place file edit (sed -i)", "/f.rs"),
        ];
        for (command, reason, target) in table {
            let writes = shell_writes(command);
            assert_eq!(writes.len(), 1, "{command}: {writes:?}");
            assert_eq!(writes[0].reason, reason, "{command}");
            assert!(
                writes[0].targets.contains(&target.to_string()),
                "{command}: {:?}",
                writes[0].targets
            );
        }
    }

    #[test]
    fn sees_in_place_sed_behind_assignments_and_wrappers() {
        for command in [
            "sed -i s/a/b/ f",
            "/usr/bin/sed -i s/a/b/ f",
            "LC_ALL=C sed -i s/a/b/ f",
            "LC_ALL=$LANG sed -i s/a/b/ f",
            "sudo -u build sed -i s/a/b/ f",
            "env X=1 sed -i s/a/b/ f",
            "timeout 5 sed -i s/a/b/ f",
            "nice -n 5 sed -i s/a/b/ f",
        ] {
            let writes = shell_writes(command);
            assert_eq!(writes.len(), 1, "{command}: {writes:?}");
            assert!(
                writes[0].targets.contains(&"/f".to_string()),
                "{command}: {:?}",
                writes[0].targets
            );
        }
    }

    #[test]
    fn sees_writes_behind_wrappers_and_shell_scripts() {
        assert_eq!(shell_writes("sudo -u build cp a b").len(), 1);
        assert_eq!(shell_writes("timeout 5 touch x").len(), 1);
        assert_eq!(
            targets("bash -c 'echo hi > f'"),
            vec![vec!["/f".to_string()]]
        );
    }

    #[test]
    fn reports_a_write_that_follows_a_cargo_segment() {
        // The guard's first-denial path stops at `cargo test`, which with no allowed
        // root is itself a denial. Only a per-segment collector reaches the `touch`.
        let writes = shell_writes("cargo test && touch x");
        assert_eq!(writes.len(), 1, "{writes:?}");
        assert_eq!(writes[0].reason, "file creation (touch)");
    }

    #[test]
    fn a_dynamic_target_is_a_write_with_no_known_path() {
        let writes = shell_writes("echo hi > \"$OUT\"");
        assert_eq!(writes.len(), 1, "{writes:?}");
        assert!(writes[0].targets.is_empty());
    }

    #[test]
    fn ignores_commands_that_do_not_write_a_file() {
        for command in [
            "cargo test",
            "npm install left-pad",
            "pip install x",
            "git status",
            "git checkout -- f",
            "cat f",
            "sed -n 1p f",
            "ls > /dev/null",
            "cmd 2>&1",
            "cmd 2>/dev/null",
            // `sed` is an argument here, not the command run.
            "echo sed -i a b",
            "printf '%s' sed -i x y",
            // A documented limit: an interpreter writing a file is not recognized.
            "python -c \"open('f', 'w').write('x')\"",
        ] {
            assert!(
                shell_writes(command).is_empty(),
                "{command}: {:?}",
                shell_writes(command)
            );
        }
    }

    #[test]
    fn recognizes_writes_inside_loop_and_if_bodies() {
        for (command, reason) in [
            ("for f in *.rs; do cp $f x; done", "file copy (cp)"),
            (
                "for f in a; do sed -i s/x/y/ $f; done",
                "in-place file edit (sed -i)",
            ),
            (
                "if t; then sed -i s/x/y/ f; fi",
                "in-place file edit (sed -i)",
            ),
        ] {
            let writes = shell_writes(command);
            assert!(
                writes.iter().any(|write| write.reason == reason),
                "{command}: {writes:?}"
            );
        }
    }

    #[test]
    fn unwraps_what_the_guard_unwraps() {
        // Pins the dependency on the guard's shell unwrapping: `-lc` clusters,
        // parenthesized groups and `$( … )` bodies are all read.
        for (command, target) in [
            ("bash -lc 'echo hi > f'", "/f"),
            ("(cp a b)", "/b"),
            ("echo $(touch x)", "/x"),
        ] {
            let all: Vec<String> = shell_writes(command)
                .into_iter()
                .flat_map(|write| write.targets)
                .collect();
            assert!(all.contains(&target.to_string()), "{command}: {all:?}");
        }
    }
}
