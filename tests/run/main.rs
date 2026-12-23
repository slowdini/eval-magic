//! End-to-end integration tests for the `run` orchestrator and `teardown`,
//! driving the built `eval-magic` binary against an isolated CWD.
//!
//! clap owns dispatch, so a flagged invocation names the `run` subcommand
//! explicitly; a bare `eval-magic` with no args still defaults to `run`.
//!
//! Split into submodules (the file-size guideline in `AGENTS.md`); shared
//! fixtures and helpers live in [`helpers`].

mod helpers;

mod agent_env;
mod antigravity;
mod baseline_commit;
mod bootstrap_scope;
mod byoh;
mod calibrate;
mod claude_cli;
mod cline;
mod cline_permission_denials;
mod codebase;
mod codebase_harness_config;
mod codebase_support;
mod codex;
mod codex_git_writes;
mod codex_guard;
mod codex_permission_denials;
mod command_check;
mod config_model;
mod conversation;
mod diff_scope;
mod env_layout;
mod env_prep;
mod env_setup;
mod evals_dir;
mod git_isolation;
mod grouping;
mod guard_policy;
mod ignore_files;
mod interaction;
mod judges;
mod lifecycle;
mod multi_skill;
mod negative_invocation;
mod neutral_prompt;
mod opencode;
mod opencode_permission_denials;
mod plan_mode;
mod runbook;
mod shadow_runtime_id;
mod skill_source;
mod staged_read;
mod staging;
mod starting_state;
mod statistical_floor;
mod subject_stdin;
