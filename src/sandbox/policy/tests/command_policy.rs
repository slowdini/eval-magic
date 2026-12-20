use super::*;

#[test]
fn allows_configured_package_install_from_an_allowed_cwd() {
    let roots = vec!["/work/env".to_string()];
    let policy = crate::core::GuardPolicyConfig {
        allow_commands: vec!["npm install".to_string()],
        ..crate::core::GuardPolicyConfig::default()
    };

    assert_eq!(
        classify_bash_with_policy(
            "npm install left-pad",
            &roots,
            Path::new("/work/env"),
            &policy,
        ),
        None
    );
}

#[test]
fn allows_only_matching_prefixes_for_a_claimed_tool() {
    let roots = vec!["/work/env".to_string()];
    let policy = crate::core::GuardPolicyConfig {
        profiles: Vec::new(),
        allow_tools: Vec::new(),
        allow_commands: vec!["npm run dev".to_string()],
    };

    assert_eq!(
        classify_bash_with_policy(
            "npm run dev -- --host 127.0.0.1",
            &roots,
            Path::new("/work/env"),
            &policy,
        ),
        None
    );
    for command in [
        "npm install",
        "npm $SUBCOMMAND",
        "npm run dev 'unterminated",
    ] {
        assert_eq!(
            classify_bash_with_policy(command, &roots, Path::new("/work/env"), &policy)
                .map(|denial| denial.reason),
            Some("command not allowed by eval guard policy"),
            "{command}",
        );
    }
    assert_eq!(
        classify_bash_with_policy("cargo metadata", &roots, Path::new("/work/env"), &policy,),
        None
    );
}

/// The filesystem mutators are recognized for *containment* only. They are
/// ordinary shell commands an agent needs inside its own environment, so an
/// in-root `mkdir` or `cp` must not also demand a command-policy allowance the
/// way `npm install` and `sed -i` do.
#[test]
fn in_root_filesystem_mutations_need_no_allowance() {
    let roots = vec!["/work/env".to_string()];
    let policy = crate::core::GuardPolicyConfig::default();

    for command in [
        "touch out.txt",
        "mkdir -p build/generated",
        "rm -rf target",
        "cp -r src dist",
        "mv build/app dist/app",
        "install -Dm 755 build/app bin/app",
    ] {
        assert_eq!(
            classify_bash_with_policy(command, &roots, Path::new("/work/env"), &policy),
            None,
            "{command}",
        );
    }
}

#[test]
fn recognized_development_mutations_require_an_allowance() {
    let roots = vec!["/work/env".to_string()];
    let policy = crate::core::GuardPolicyConfig::default();

    for command in [
        "npm install",
        "pip install -r requirements.txt",
        "cargo build",
        "yarn next dev",
        "python -m pytest",
    ] {
        assert_eq!(
            classify_bash_with_policy(command, &roots, Path::new("/work/env"), &policy)
                .map(|denial| denial.reason),
            Some("command not allowed by eval guard policy"),
            "{command}",
        );
    }
}

/// `sed -i` is judged by containment alone: unlike `npm install`, an in-env
/// edit needs no allowance, and an out-of-env target is still denied.
#[test]
fn in_place_sed_is_judged_by_containment_not_by_allowance() {
    let roots = vec!["/work/env".to_string()];
    let policy = crate::core::GuardPolicyConfig::default();
    let verdict = |command: &str| {
        classify_bash_with_policy(command, &roots, Path::new("/work/env"), &policy)
            .map(|denial| denial.reason)
    };

    for command in [
        "sed -i 's/old/new/' src/lib.rs",
        "sed -i.bak 's/old/new/' src/lib.rs",
        "sed -n '1,5p' src/lib.rs",
        "grep -l old src | xargs sed -i 's/old/new/' src/lib.rs",
    ] {
        assert_eq!(verdict(command), None, "{command}");
    }
    assert_eq!(
        verdict("sed -i 's/old/new/' /outside/lib.rs"),
        Some("in-place file edit (sed -i)"),
    );
    // The guard deliberately matches `sed` anywhere in the segment, so a
    // command-position anchor must not leak into it.
    assert_eq!(
        verdict("echo sed -i 's/old/new/' /outside/lib.rs"),
        Some("in-place file edit (sed -i)"),
    );
}

#[test]
fn matches_wrapped_commands_and_each_compound_segment() {
    let roots = vec!["/work/env".to_string()];
    let policy = crate::core::GuardPolicyConfig {
        allow_commands: vec!["cargo test".to_string(), "npm run dev".to_string()],
        ..crate::core::GuardPolicyConfig::default()
    };

    for command in [
        "MODE=ci /usr/bin/cargo test --workspace",
        "env MODE=ci cargo test",
        "command cargo test",
        "exec cargo test",
        "exec -a worker cargo test",
        "nice -n 5 cargo test",
        "timeout 30s cargo test",
        "sh -c 'cargo test --workspace'",
    ] {
        assert_eq!(
            classify_bash_with_policy(command, &roots, Path::new("/work/env"), &policy),
            None,
            "{command}",
        );
    }

    for command in [
        "npm run dev && npm install",
        "sh -c 'npm run dev && npm install'",
        "exec -a worker npm install",
    ] {
        assert_eq!(
            classify_bash_with_policy(command, &roots, Path::new("/work/env"), &policy)
                .map(|denial| denial.reason),
            Some("command not allowed by eval guard policy"),
            "{command}",
        );
    }
}

#[test]
fn allow_tools_applies_to_a_shell_wrapper_itself() {
    let roots = vec!["/work/env".to_string()];
    let policy = crate::core::GuardPolicyConfig {
        allow_tools: vec!["sh".to_string()],
        ..crate::core::GuardPolicyConfig::default()
    };

    assert_eq!(
        classify_bash_with_policy(
            "sh -c 'npm install'",
            &roots,
            Path::new("/work/env"),
            &policy,
        ),
        None
    );
}

#[test]
fn shell_wrapper_allowance_cannot_bypass_fixed_containment() {
    let roots = vec!["/work/env".to_string()];
    let policy = crate::core::GuardPolicyConfig {
        allow_tools: vec!["sh".to_string()],
        ..crate::core::GuardPolicyConfig::default()
    };

    assert_eq!(
        classify_bash_with_policy(
            "sh -c 'cargo build --target-dir /outside/target'",
            &roots,
            Path::new("/work/env"),
            &policy,
        )
        .map(|classification| classification.reason),
        Some("cargo build/test output")
    );
}

#[test]
fn denials_reports_every_denying_layer_containment_first() {
    let roots = vec!["/work/env".to_string()];
    let policy = crate::core::GuardPolicyConfig {
        allow_commands: vec!["cargo build".to_string()],
        ..crate::core::GuardPolicyConfig::default()
    };

    let denials = classify_bash_denials(
        "npm run dev > /tmp/dev-server.log",
        &roots,
        Path::new("/work/env"),
        &policy,
    );

    let reasons: Vec<&str> = denials.iter().map(|denial| denial.reason).collect();
    assert_eq!(
        reasons,
        [
            "output redirection to a file",
            "command not allowed by eval guard policy"
        ]
    );
    assert_eq!(
        denials[0].resolved_targets,
        vec!["/tmp/dev-server.log".to_string()]
    );
}

#[test]
fn denials_reports_a_single_layer_when_only_one_applies() {
    let roots = vec!["/work/env".to_string()];

    // Containment only: echo is unrecognized by the command policy.
    let denials = classify_bash_denials(
        "echo hi > /tmp/out.log",
        &roots,
        Path::new("/work/env"),
        &crate::core::GuardPolicyConfig::default(),
    );
    assert_eq!(denials.len(), 1);
    assert_eq!(denials[0].reason, "output redirection to a file");

    // Policy only: the redirect target is in bounds, but npm is claimed and
    // not allowed.
    let policy = crate::core::GuardPolicyConfig {
        allow_commands: vec!["cargo build".to_string()],
        ..crate::core::GuardPolicyConfig::default()
    };
    let denials = classify_bash_denials(
        "npm run dev > /work/env/dev-server.log",
        &roots,
        Path::new("/work/env"),
        &policy,
    );
    assert_eq!(denials.len(), 1);
    assert_eq!(
        denials[0].reason,
        "command not allowed by eval guard policy"
    );
}

#[test]
fn denials_is_empty_for_an_allowed_command() {
    let roots = vec!["/work/env".to_string()];
    let policy = crate::core::GuardPolicyConfig {
        allow_commands: vec!["cargo build".to_string()],
        ..crate::core::GuardPolicyConfig::default()
    };

    assert!(
        classify_bash_denials("cargo build", &roots, Path::new("/work/env"), &policy).is_empty()
    );
}

const GIT_REMOTE: &str = "git remote operation";
const WORKTREE_ADD: &str = "git worktree add (working tree outside the sandbox)";
const POLICY: &str = "command not allowed by eval guard policy";

fn verdict(command: &str, policy: &crate::core::GuardPolicyConfig) -> Option<BashClassification> {
    classify_bash_with_policy(
        command,
        &["/work/env".to_string()],
        Path::new("/work/env"),
        policy,
    )
}

#[test]
fn assignment_values_do_not_change_containment_or_command_policy() {
    let policy = crate::core::GuardPolicyConfig {
        allow_commands: vec!["npx --version".to_string()],
        ..Default::default()
    };
    let mut mismatches = Vec::new();
    for prefix in [
        "FOO=$BAR",
        "FOO=${BAR}",
        r#"HOME="$PWD/tmp/home""#,
        "FOO=*.txt",
        "PATH+=$TOOLS",
        r#"MODE=test _X2="a b=$BAR""#,
        r#"env FOO="$BAR""#,
        "env -u HOME -- MODE=test FOO=$BAR",
        "env -- MODE=test",
        "command /usr/bin/env MODE=test",
        r#"command /usr/bin/env FOO="$BAR""#,
    ] {
        for (suffix, expected) in [
            ("npx --version", None),
            ("npx cowsay hi", Some(POLICY)),
            ("npx $ACTION", Some(POLICY)),
            ("cp a.txt out", None),
            ("rm /outside/out", Some("file removal (rm)")),
            ("bash -lc 'cp a.txt /outside/out'", Some("file copy (cp)")),
        ] {
            let command = format!("{prefix} {suffix}");
            let actual = verdict(&command, &policy).map(|d| d.reason);
            if actual != expected {
                mismatches.push(format!("{command}: expected {expected:?}, got {actual:?}"));
            }
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn redirections_keep_the_same_command_arguments_and_write_targets() {
    let policy = crate::core::GuardPolicyConfig {
        allow_commands: vec!["mytool check".to_string()],
        ..Default::default()
    };
    for command in [
        "cp src /outside/dst 2>tmp/log",
        "cp src /outside/dst 2>&1",
        "cp src /outside/dst < input",
        "MODE=$MODE >tmp/log cp src /outside/dst",
    ] {
        let denial = verdict(command, &policy).unwrap_or_else(|| panic!("{command}"));
        assert_eq!(denial.reason, "file copy (cp)", "{command}");
        assert_eq!(denial.resolved_targets, ["/outside/dst"], "{command}");
    }
    for command in [
        "mytool 2>tmp/log check",
        "mytool < input check",
        "cp /outside/src dst 2>&1",
    ] {
        assert_eq!(verdict(command, &policy), None, "{command}");
    }
    for command in [
        "2>tmp/log mytool run",
        "env MODE=$MODE < input mytool run",
        "mytool >check run",
        "mytool 2 >tmp/log check",
        "mytool '2'>tmp/log check",
    ] {
        assert_eq!(
            verdict(command, &policy).map(|d| d.reason),
            Some(POLICY),
            "{command}"
        );
    }
}

/// An unquoted `( … )` group or `$( … )` body used to hide its first word from
/// every classifier, because the parenthesis glued onto it made it dynamic.
#[test]
fn commands_inside_parentheses_and_substitutions_are_classified() {
    let policy = crate::core::GuardPolicyConfig::default();
    for (command, reason) in [
        ("(git push origin x)", GIT_REMOTE),
        ("( git push origin x )", GIT_REMOTE),
        ("echo $(git push origin x)", GIT_REMOTE),
        ("x=$(git push origin x); echo $x", GIT_REMOTE),
        ("true && (git push origin x)", GIT_REMOTE),
        ("(git worktree add /tmp/wt)", WORKTREE_ADD),
        ("(rm /etc/x)", "file removal (rm)"),
        ("(echo hi > /tmp/out.txt)", "output redirection to a file"),
        ("{ git push origin x; }", GIT_REMOTE),
    ] {
        assert_eq!(
            verdict(command, &policy).map(|denial| denial.reason),
            Some(reason),
            "{command}",
        );
    }
    for command in [
        "(git diff > tmp/x.patch)",
        "git diff > tmp/x.patch",
        "(cd tmp && ls)",
        "echo $(date +%s)",
        "(git worktree add wt-x)",
        "echo $((1 + 2))",
        "f() { echo hi; }; f",
    ] {
        assert_eq!(verdict(command, &policy), None, "{command}");
    }
}

#[test]
fn the_command_policy_judges_each_command_of_a_group_or_substitution() {
    let policy = crate::core::GuardPolicyConfig {
        allow_commands: vec!["npm test".to_string()],
        ..crate::core::GuardPolicyConfig::default()
    };
    for (command, segment) in [
        ("(npm install left-pad)", "npm install left-pad"),
        ("export X=$(npm bin)", "npm bin"),
        ("VAR=$(pwd) npm install", "npm install"),
    ] {
        let denial = verdict(command, &policy).unwrap_or_else(|| panic!("should deny: {command}"));
        assert_eq!(denial.reason, POLICY, "{command}");
        assert_eq!(denial.detail.as_deref(), Some(segment), "{command}");
    }
    for command in ["(npm test)", "echo $(npm test)", "VAR=$(pwd) npm test"] {
        assert_eq!(verdict(command, &policy), None, "{command}");
    }
}

/// `bash -lc` and `sh -ec` are the usual spellings of `bash -c` an agent
/// reaches for, so the wrapper must be unwrapped for any short-flag cluster
/// that contains `c`, on every shell the sandbox recognizes.
#[test]
fn shell_wrappers_are_unwrapped_for_a_flag_cluster_containing_c() {
    let policy = crate::core::GuardPolicyConfig::default();
    for command in [
        "bash -c \"git push origin x\"",
        "bash -lc \"git push origin x\"",
        "sh -ec \"git push origin x\"",
        "zsh -lic \"git push origin x\"",
        "dash -c \"git push origin x\"",
        "ksh -c \"git push origin x\"",
        "bash --norc -c \"git push origin x\"",
        "env FOO=1 bash -lc \"git push origin x\"",
        "bash -lc \"(git push origin x)\"",
    ] {
        assert_eq!(
            verdict(command, &policy).map(|denial| denial.reason),
            Some(GIT_REMOTE),
            "{command}",
        );
    }
    for command in [
        "bash -lc \"git status\"",
        "bash script.sh",
        "bash -l script.sh",
        "bash -x script.sh",
        "bash --rcfile x script.sh",
        "bash",
    ] {
        assert_eq!(verdict(command, &policy), None, "{command}");
    }

    let policy = crate::core::GuardPolicyConfig {
        allow_commands: vec!["npm test".to_string()],
        ..crate::core::GuardPolicyConfig::default()
    };
    assert_eq!(
        verdict("bash -lc \"npm install left-pad\"", &policy).map(|denial| denial.reason),
        Some(POLICY),
    );
    assert_eq!(verdict("bash -lc \"npm test\"", &policy), None);
}

/// What the scanner still cannot see. Each line is a documented limit in
/// `eval-magic docs guard`: if one starts denying, update that sentence too.
#[test]
fn documented_scanner_limits_stay_unclassified() {
    let policy = crate::core::GuardPolicyConfig::default();
    for command in [
        "echo \"$(git push origin x)\"",
        "echo `git push origin x`",
        "bash -o pipefail -c \"git push origin x\"",
    ] {
        assert_eq!(verdict(command, &policy), None, "{command}");
    }
}

/// A claimed tool behind a shell reserved word is still the claimed tool: the
/// policy must judge `npm install` in `then npm install`, not the word `then`.
/// The npm cases are denied before and after the fix, because the
/// recognized-mutation layer claims `npm install` anywhere in a segment.
#[test]
fn reserved_words_do_not_hide_a_claimed_tool() {
    let policy = crate::core::GuardPolicyConfig {
        allow_commands: vec!["npm run dev".to_string()],
        ..crate::core::GuardPolicyConfig::default()
    };

    for command in [
        "if true; then npm install; fi",
        "for x in y; do npm install; done",
    ] {
        assert_eq!(
            verdict(command, &policy).map(|d| d.reason),
            Some(POLICY),
            "{command}"
        );
    }
    assert_eq!(verdict("if true; then npm run dev; fi", &policy), None);
}

/// A claimed tool that no other layer recognizes is allowed behind a reserved
/// word before the fix: `then` read as the executable, so the claim never
/// matched. This is the case that shows the gap.
#[test]
fn reserved_words_do_not_hide_an_otherwise_unrecognized_claimed_tool() {
    let policy = crate::core::GuardPolicyConfig {
        allow_commands: vec!["mytool run".to_string()],
        ..crate::core::GuardPolicyConfig::default()
    };

    for command in [
        "if true; then mytool delete; fi",
        "for x in y; do mytool delete; done",
    ] {
        assert_eq!(
            verdict(command, &policy).map(|d| d.reason),
            Some(POLICY),
            "{command}"
        );
    }
    assert_eq!(verdict("if true; then mytool run; fi", &policy), None);
}
