//! Integration tests for the CLI surface, driving the built `eval-magic`
//! binary. These pin the command tree and dispatch behavior; per-command
//! behavior lives with each subcommand's submodule.
//!
//! Split by subcommand into submodules (the file-size guideline in `AGENTS.md`);
//! shared helpers ([`skill_eval`](helpers::skill_eval),
//! [`canonical_root`](helpers::canonical_root)) live in [`helpers`], single-use
//! helpers stay with their group.

mod helpers;

mod aggregate;
mod basics;
mod codex_round;
mod command_check;
mod compare;
mod docs;
mod grade;
mod grade_models;
mod guard;
mod guard_denials;
mod harness;
mod harness_init;
mod harness_transcript;
mod init;
mod mutation_check;
mod package;
mod permission_denials;
mod permission_host;
mod stray_writes;
mod workspace;
