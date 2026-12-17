//! CLI surface: the command tree, its handlers, and the `run` orchestrator.
//!
//! A `clap` derive tree owns flag parsing and the generated help.
//!
//! - [`args`] — the command tree and shared flag documentation (the primary
//!   documentation surface); command-specific argument modules keep focused
//!   additions out of that large tree, and [`help`] holds worked examples.
//! - [`commands`] — one thin handler per subcommand, grouped by concern. Each
//!   maps parsed args onto a library module and renders the result.
//! - [`run`] — the `run` orchestrator. This is the bulk of the module: staging,
//!   dispatch plan assembly, and the `ingest`/`finalize` chains. It lives here
//!   rather than in a library module because it is a CLI-shaped workflow —
//!   it drives the operator hand-off, not just data transformation — and it
//!   carries its own unit tests (`run/staging/tests/`, `run/dispatch/tests/`,
//!   `run/golden_tests.rs`).
//!
//! This file itself is the coordinator: parse, dispatch, and the shared
//! context/iteration helpers the handlers reuse.
//!
//! User-facing output is this module's job. Library modules (`pipeline`,
//! `workspace`, `sandbox`, `adapters`) return warnings on their result structs;
//! the handlers here print them, prefixed `⚠ ` — so there is exactly one place
//! that decides how a warning reads.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail};
use clap::Parser;

use crate::adapters::cli_command::shell_quote_arg;
use crate::core::fs::artifact_path;
use crate::core::{DetectInput, Harness, RunContext, detect_run_context};

mod args;
mod calibrate_args;
mod commands;
mod compare_args;
mod fixture_args;
mod harness_args;
mod help;
mod init_args;
mod pipeline_args;
mod run;
mod run_args;
mod workspace_args;

use args::{Cli, Commands, CommonArgs, RunArgs};
use commands::*;

/// Parse process arguments, initialize the harness descriptor registry (every
/// layer, including an optional `--harness-file`), dispatch to the selected
/// subcommand, and return its result. Called by the binary entry point.
pub fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let lint_as_builtin = match &cli.command {
        Some(Commands::Harness(args)) => matches!(
            &args.command,
            args::HarnessCommands::Lint {
                as_builtin: true,
                ..
            }
        ),
        _ => false,
    };
    if lint_as_builtin && cli.harness_file.is_some() {
        anyhow::bail!(
            "--as-builtin cannot be used with --harness-file; pass the descriptor as the lint \
             target instead"
        );
    }
    // The hidden guard hooks fire on every PreToolUse in a dispatched session
    // and only ever need the embedded descriptors — skip layered discovery so
    // a broken user descriptor can't add noise or latency per tool call (the
    // lazy registry fallback serves them embedded-only).
    let is_guard_hook = matches!(
        cli.command,
        Some(Commands::Guard { .. } | Commands::GuardCodex { .. } | Commands::GuardHook { .. })
    );
    if !is_guard_hook {
        crate::adapters::registry::init_registry(cli.harness_file.as_deref().map(Path::new))?;
    }
    dispatch(cli.command, cli.harness_file.as_deref())
}

fn dispatch(command: Option<Commands>, harness_file: Option<&str>) -> anyhow::Result<()> {
    // No subcommand means the default `run` action.
    let command = command.unwrap_or(Commands::Run(RunArgs {
        common: CommonArgs {
            skill_dir: None,
            skill: None,
            evals_dir: None,
            iteration: None,
            mode: None,
            harness: None,
            workspace_dir: None,
            only: None,
            skip: None,
        },
        baseline: None,
        bootstrap: None,
        bootstrap_scope: None,
        dry_run: false,
        no_stage: false,
        guard: false,
        no_guard: false,
        stage_name: None,
        neutral_prompt: false,
        runs: 1,
        agent_model: None,
        agent_env: Vec::new(),
        judge_model: None,
        judge_samples: 1,
        responder_model: None,
        label: None,
    }));

    match command {
        Commands::Run(args) => run_run(args),
        Commands::Dispatch(args) => run_dispatch(args),
        Commands::Ingest(args) => run_ingest(args),
        Commands::Compare(args) => run_compare(args),
        Commands::Calibrate(args) => run_calibrate(args),
        Commands::Finalize(args) => run_finalize(args),
        Commands::Init(args) => run_init(args),
        Commands::Validate(args) => run_validate(args),
        Commands::TeardownGuard(args) => run_teardown_guard(args),
        Commands::Guard { check, marker } => run_guard(marker, check),
        Commands::GuardCodex { marker } => run_guard_codex(marker),
        Commands::GuardHook { harness, marker } => run_guard_hook(&harness, marker, false),
        Commands::Fixture(args) => run_fixture(args),
        Commands::RecordRuns(args) => run_record_runs(args),
        Commands::DetectStrayWrites(args) => run_detect_stray_writes(args),
        Commands::Grade(args) => run_grade(args),
        Commands::Aggregate(args) => run_aggregate(args),
        Commands::Harness(args) => run_harness(args, harness_file),
        Commands::Docs { topic } => run_docs(topic),
        Commands::Snapshot(args) => run_snapshot(args),
        Commands::Teardown(args) => run_teardown(args),
        Commands::PromoteBaseline(args) => run_promote_baseline(args),
    }
}

/// Resolve a [`RunContext`] from the shared flags (skill dir/name, workspace,
/// harness). Used by every post-dispatch stage handler.
pub(crate) fn run_context_from(args: &CommonArgs) -> anyhow::Result<RunContext> {
    run_context_with_bootstrap(args, None)
}

/// Like [`run_context_from`], but threads an optional `--bootstrap` file (only
/// the `run` orchestrator consumes it; post-dispatch stages pass `None`).
pub(crate) fn run_context_with_bootstrap(
    args: &CommonArgs,
    bootstrap: Option<String>,
) -> anyhow::Result<RunContext> {
    // `--harness` parses as a plain string so runtime-loaded descriptors can
    // name harnesses clap never saw; resolution against the registry happens
    // here, after parsing.
    let harness = args.harness.as_deref().map(Harness::resolve).transpose()?;
    let ctx = detect_run_context(DetectInput {
        skill_dir: args.skill_dir.clone(),
        skill: args.skill.clone(),
        evals_dir: args.evals_dir.clone(),
        bootstrap,
        workspace_dir: args.workspace_dir.clone(),
        harness,
        harness_file: crate::adapters::registry::session_harness_file().map(Path::to_path_buf),
        cwd: None,
    })?;
    // `core` returns warnings rather than printing them; this is the one place
    // every run-loop command passes through, so it is where they are shown.
    for warning in &ctx.warnings {
        eprintln!("⚠ {warning}");
    }
    Ok(ctx)
}

/// Split a comma-separated `--only`/`--skip` value into trimmed, non-empty ids.
pub(crate) fn parse_id_list(v: Option<&str>) -> Option<Vec<String>> {
    v.map(|s| {
        s.split(',')
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect()
    })
}

/// Render a fully self-sufficient target selector for the current run context.
///
/// The selector reproduces the invocation that built the context, so a printed
/// "Next:" command is copy-pasteable from any cwd AND re-runs the same
/// experiment (#294):
///
/// * `--skill-dir … --skill …` only when the invocation used `--skill-dir`
///   (`stage_siblings`); otherwise `--skill` names the absolute skill subdir.
///   Inventing a `--skill-dir` would stage every sibling skill ambiently — a
///   different experiment from the one just prepared.
/// * an absolute `--workspace-dir`, so the human can run `ingest`/`finalize`
///   from a per-`(group, condition)` env dir: without it, `workspace_root`
///   would fall back to the derived default (`detect_run_context`), which is
///   keyed on the skill directory rather than on the cwd, and the iteration
///   tree above the env would not resolve.
/// * `--harness-file …` when the invocation loaded one; dropping it silently
///   resolves a different descriptor than the run was prepared with.
/// * `--skill-dir … --evals-dir …` in place of a `--skill` for a suite that
///   `--evals-dir` placed outside every skill: no member owns it, and the suite
///   names the workspace namespace.
pub(crate) fn command_target_args(ctx: &RunContext) -> String {
    let mut args = command_namespace_args(ctx);
    if let Some(file) = &ctx.harness_file {
        args.push_str(&format!(
            " --harness-file {}",
            shell_quote_arg(&artifact_path(file))
        ));
    }
    args
}

fn command_namespace_args(ctx: &RunContext) -> String {
    let quote = |path: &Path| shell_quote_arg(&artifact_path(path));
    let skill = if ctx.suite_name.is_some() {
        format!(
            " --skill-dir {} --evals-dir {}",
            quote(&ctx.skill_dir),
            quote(&ctx.evals_dir)
        )
    } else if ctx.stage_siblings {
        format!(
            " --skill-dir {} --skill {}",
            quote(&ctx.skill_dir),
            shell_quote_arg(&ctx.skill_name)
        )
    } else {
        format!(" --skill {}", quote(&ctx.skill_subdir))
    };
    format!("{skill} --workspace-dir {}", quote(&ctx.workspace_root))
}

/// The warn-loudly backstop for #294. Post-prep stages resolve the harness
/// descriptor by label, so a follow-up that drops `--harness-file` (or runs
/// where project descriptor layers differ) silently switches descriptors
/// mid-campaign while the iteration's artifacts keep the prep-time
/// declarations. Returns the warning when this invocation's resolved
/// descriptor differs from the one the iteration was prepared with; `None`
/// when they match, when the operator accepted the resolved digest with
/// `--accept-harness-drift`, or when the iteration predates descriptor
/// provenance.
fn harness_descriptor_drift_warning(ctx: &RunContext, iteration_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(iteration_dir.join("conditions.json")).ok()?;
    let conditions: crate::core::ConditionsRecord = serde_json::from_str(&raw).ok()?;
    let prepared = conditions.harness_descriptor_digest?;
    let current = crate::adapters::registry::descriptor_digest(ctx.harness);
    if prepared == current
        || conditions
            .harness_descriptor_acknowledged
            .contains(&current)
    {
        return None;
    }
    let label = ctx.harness.name();
    Some(match (&conditions.harness_file, &ctx.harness_file) {
        (Some(file), None) => format!(
            "harness descriptor drift: this iteration was prepared with --harness-file {file} (descriptor digest {prepared}), but this invocation resolved '{label}' as digest {current}. Re-run with --harness-file {file}: the iteration's dispatch templates and shadow declarations came from that descriptor. If the change was deliberate, pass --accept-harness-drift to record it and silence this warning."
        ),
        _ => format!(
            "harness descriptor drift: '{label}' resolves to digest {current}, but this iteration was prepared with digest {prepared} — descriptor files changed since prep. Stages resolve the descriptor by label, so continuing mixes two descriptors in one comparison. If the change was deliberate, pass --accept-harness-drift to record it and silence this warning."
        ),
    })
}

/// Record the descriptor digest this invocation resolved as accepted for the iteration, when it
/// differs from the prepared one and is not already recorded. Returns the confirmation line to
/// show, or `None` when there was nothing to record: no drift, an already-accepted digest, or a
/// record that predates descriptor provenance. An unreadable `conditions.json` is an error,
/// because the operator asked for something that cannot be done.
fn acknowledge_harness_descriptor_drift(
    ctx: &RunContext,
    iteration_dir: &Path,
    iteration: u32,
) -> anyhow::Result<Option<String>> {
    let path = iteration_dir.join("conditions.json");
    let raw = std::fs::read_to_string(&path).map_err(|error| {
        anyhow!(
            "--accept-harness-drift: cannot read {}: {error}",
            path.display()
        )
    })?;
    let mut conditions: crate::core::ConditionsRecord =
        serde_json::from_str(&raw).map_err(|error| {
            anyhow!(
                "--accept-harness-drift: {} is not a readable conditions record: {error}",
                path.display()
            )
        })?;
    let Some(prepared) = conditions.harness_descriptor_digest.clone() else {
        return Ok(None);
    };
    let current = crate::adapters::registry::descriptor_digest(ctx.harness);
    if prepared == current
        || conditions
            .harness_descriptor_acknowledged
            .contains(&current)
    {
        return Ok(None);
    }
    conditions
        .harness_descriptor_acknowledged
        .push(current.clone());
    crate::core::fs::write_json(&path, &conditions)?;
    Ok(Some(format!(
        "ℹ Acknowledged harness descriptor drift for iteration-{iteration}: '{}' now resolves to digest {current} (prepared with {prepared}); recorded in conditions.json.",
        ctx.harness.name()
    )))
}

/// Report descriptor drift for a stage that resolves the descriptor by label. With `accept`, a
/// drifted digest is recorded as acknowledged first, so the invocation that accepts it is silent
/// about it too; then any remaining drift warns.
pub(crate) fn report_harness_descriptor_drift(
    ctx: &RunContext,
    iteration_dir: &Path,
    iteration: u32,
    accept: bool,
) -> anyhow::Result<()> {
    if accept
        && let Some(line) = acknowledge_harness_descriptor_drift(ctx, iteration_dir, iteration)?
    {
        eprintln!("{line}");
    }
    if let Some(warning) = harness_descriptor_drift_warning(ctx, iteration_dir) {
        eprintln!("⚠ {warning}");
    }
    Ok(())
}

/// Resolve the explicit iteration, or default to the latest existing
/// `iteration-<n>` under `<workspace>/<skill>`.
pub(crate) fn resolve_iteration(ctx: &RunContext, iteration: Option<u32>) -> anyhow::Result<u32> {
    if let Some(iteration) = iteration {
        return Ok(iteration);
    }

    let skill_workspace = ctx.workspace_root.join(&ctx.skill_name);
    let entries = std::fs::read_dir(&skill_workspace).map_err(|_| {
        anyhow!(
            "missing --iteration (no iterations found for {})",
            ctx.skill_name
        )
    })?;
    entries
        .flatten()
        .filter_map(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .strip_prefix("iteration-")
                .and_then(|n| n.parse::<u32>().ok())
        })
        .max()
        .ok_or_else(|| {
            anyhow!(
                "missing --iteration (no iterations found for {})",
                ctx.skill_name
            )
        })
}

/// The iteration directory for a run: `<workspace>/<skill>/iteration-<n>`.
/// Defaults to the latest existing iteration when `--iteration` is absent.
pub(crate) fn iteration_dir(ctx: &RunContext, iteration: Option<u32>) -> anyhow::Result<PathBuf> {
    let iteration = resolve_iteration(ctx, iteration)?;
    let dir = ctx
        .workspace_root
        .join(&ctx.skill_name)
        .join(format!("iteration-{iteration}"));
    if !dir.is_dir() {
        bail!("not found: {}", dir.display());
    }
    Ok(dir)
}

/// The env directories a run staged for the iteration at `iteration_dir`: one
/// `env-<group>-<key>[-run-<k>]/` per task, listed from the iteration's scope
/// directory in the workspace's envs directory (`core::layout::envs_dir`). A
/// best-effort directory scan (returns empty when the dir can't be read), used by
/// `teardown-guard` to walk every env's write guard. Preferred over reading
/// `dispatch.json` because it has no parse-failure mode, needs no path re-basing
/// (recorded env dirs can be relative), and the only `env-*` children of the scope
/// directory are the staged envs.
pub(crate) fn staged_env_roots(iteration_dir: &Path) -> Vec<PathBuf> {
    env_roots_in(&crate::core::layout::envs_dir(iteration_dir))
}

/// The staged env directories directly inside one scope directory (a
/// `<workspace>/.envs/<scope>`): its `env` and `env-*` subdirectories. Never
/// looks outside `scope_dir`, so envs of other iterations and skills are not
/// listed.
fn env_roots_in(scope_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(scope_dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name == "env" || name.starts_with("env-")
        })
        .map(|e| e.path())
        .collect()
}

/// The task envs of one iteration, reached from a working directory.
pub(crate) struct EnvsInReach {
    pub(crate) iteration: u32,
    pub(crate) envs: Vec<PathBuf>,
}

/// The iteration whose task envs `start` stands in, found from the path alone.
///
/// Walks `start` and its ancestors, nearest first, and returns at the first of:
///
/// * a scope directory: its parent is the workspace's envs directory and its name
///   is an env scope (`core::layout::parse_env_scope`). This is the case for a task
///   env, a directory below one, or the scope directory itself.
/// * an iteration directory: named `iteration-<N>` and holding a `dispatch.json`.
///   This is the case for the iteration directory or a directory below it, such as
///   a cell. The `dispatch.json` requirement keeps a stray directory that merely
///   carries such a name from reading as a run with no envs.
///
/// An env's path does not name its skill or iteration directory (the scope hashes
/// the skill name), so nothing here goes from an env back to its iteration
/// directory; the envs are the scope directory's own children.
pub(crate) fn envs_in_reach(start: &Path) -> Option<EnvsInReach> {
    use crate::core::layout::{ENVS_DIR_NAME, parse_env_scope};

    for dir in start.ancestors() {
        let Some(name) = dir.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let in_envs_dir =
            dir.parent().and_then(Path::file_name) == Some(std::ffi::OsStr::new(ENVS_DIR_NAME));
        if in_envs_dir && let Some(iteration) = parse_env_scope(name) {
            return Some(EnvsInReach {
                iteration,
                envs: env_roots_in(dir),
            });
        }
        let iteration = name
            .strip_prefix("iteration-")
            .filter(|number| number.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|number| number.parse::<u32>().ok());
        // `layout::envs_dir` derives the workspace from two parent hops.
        let has_workspace = dir.parent().and_then(Path::parent).is_some();
        if let Some(iteration) = iteration
            && has_workspace
            && dir.join("dispatch.json").is_file()
        {
            return Some(EnvsInReach {
                iteration,
                envs: staged_env_roots(dir),
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    /// Create `<root>/<parent>/<name>/SKILL.md` and return the skill subdir.
    fn make_skill(root: &Path, parent: &str, name: &str) -> PathBuf {
        let subdir = root.join(parent).join(name);
        fs::create_dir_all(&subdir).unwrap();
        fs::write(
            subdir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: test\n---\n\nbody\n"),
        )
        .unwrap();
        subdir
    }

    /// Environments live under the iteration's scope in the workspace's `.envs`
    /// directory, not among the iteration's own children.
    #[test]
    fn staged_env_roots_lists_the_envs_under_the_iterations_scope() {
        let tmp = TempDir::new().unwrap();
        let iter = tmp.path().join("mr-review").join("iteration-2");
        let envs = crate::core::layout::envs_dir(&iter);
        fs::create_dir_all(&iter).unwrap();
        fs::create_dir_all(envs.join("env-g1-c1")).unwrap();
        fs::create_dir_all(envs.join("env-g1-c2-run-2")).unwrap();
        fs::write(envs.join("env-file"), "not a directory").unwrap();
        fs::create_dir_all(iter.join("env-g9-c3")).unwrap();

        let mut roots = staged_env_roots(&iter);
        roots.sort();

        assert_eq!(
            roots,
            vec![envs.join("env-g1-c1"), envs.join("env-g1-c2-run-2")]
        );
    }

    /// An iteration at `<tmp>/ws/mr-review/iteration-2` with two staged envs in its scope;
    /// returns `(iteration_dir, [env_a, env_b])`. Every path comes from `core::layout`.
    fn iteration_with_two_envs(tmp: &Path) -> (PathBuf, [PathBuf; 2]) {
        let iter = tmp.join("ws").join("mr-review").join("iteration-2");
        let scope = crate::core::layout::envs_dir(&iter);
        let envs = [scope.join("env-g1-a"), scope.join("env-g1-b")];
        fs::create_dir_all(&iter).unwrap();
        for env in &envs {
            fs::create_dir_all(env).unwrap();
        }
        (iter, envs)
    }

    fn reached(start: &Path) -> Option<(u32, Vec<PathBuf>)> {
        envs_in_reach(start).map(|found| {
            let mut envs = found.envs;
            envs.sort();
            (found.iteration, envs)
        })
    }

    /// Write `<dir>/conditions.json` as an iteration prepared with descriptor digest `prepared`,
    /// listing `acknowledged` digests. An empty list leaves the key out, so the file also reads
    /// as a record written before acknowledgement existed.
    fn write_conditions(dir: &Path, prepared: &str, acknowledged: &[&str]) {
        let mut record = serde_json::json!({
            "mode": "new-skill",
            "conditions": [],
            "timestamp": "2026-01-01T00:00:00Z",
            "harness_descriptor_digest": prepared,
        });
        if !acknowledged.is_empty() {
            record["harness_descriptor_acknowledged"] = serde_json::json!(acknowledged);
        }
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("conditions.json"), record.to_string()).unwrap();
    }

    /// A resolved context, the iteration directory it prepared, and the digest of the descriptor
    /// the context resolves.
    fn drift_fixture(tmp: &TempDir) -> (RunContext, PathBuf, String) {
        let root = fs::canonicalize(tmp.path()).unwrap();
        let skill_subdir = make_skill(&root, "skills", "mr-review");
        let ctx = detect_run_context(DetectInput {
            cwd: Some(skill_subdir),
            ..Default::default()
        })
        .unwrap();
        let current = crate::adapters::registry::descriptor_digest(ctx.harness);
        (ctx, root.join("iteration-3"), current)
    }

    fn acknowledged_in(dir: &Path) -> Vec<String> {
        let raw = fs::read_to_string(dir.join("conditions.json")).unwrap();
        let record: crate::core::ConditionsRecord = serde_json::from_str(&raw).unwrap();
        record.harness_descriptor_acknowledged
    }

    #[test]
    fn drift_warning_is_silent_for_an_acknowledged_digest() {
        let tmp = TempDir::new().unwrap();
        let (ctx, dir, current) = drift_fixture(&tmp);
        write_conditions(&dir, "deadbeef", &[&current]);

        assert_eq!(harness_descriptor_drift_warning(&ctx, &dir), None);
    }

    #[test]
    fn drift_warning_fires_for_a_digest_that_was_not_acknowledged_and_names_the_flag() {
        let tmp = TempDir::new().unwrap();
        let (ctx, dir, _current) = drift_fixture(&tmp);
        write_conditions(&dir, "deadbeef", &["cafe"]);

        let warning = harness_descriptor_drift_warning(&ctx, &dir).expect("drift warns");

        assert!(warning.contains("pass --accept-harness-drift"), "{warning}");
    }

    #[test]
    fn acknowledging_drift_records_the_current_digest_once() {
        let tmp = TempDir::new().unwrap();
        let (ctx, dir, current) = drift_fixture(&tmp);
        write_conditions(&dir, "deadbeef", &[]);

        let line = acknowledge_harness_descriptor_drift(&ctx, &dir, 3)
            .unwrap()
            .expect("a differing digest is recorded");

        assert!(line.contains("iteration-3"), "{line}");
        assert!(line.contains("recorded in conditions.json"), "{line}");
        assert_eq!(acknowledged_in(&dir), vec![current]);
        let recorded = fs::read(dir.join("conditions.json")).unwrap();

        assert_eq!(
            acknowledge_harness_descriptor_drift(&ctx, &dir, 3).unwrap(),
            None
        );
        assert_eq!(fs::read(dir.join("conditions.json")).unwrap(), recorded);
    }

    #[test]
    fn acknowledging_without_drift_leaves_the_file_untouched() {
        let tmp = TempDir::new().unwrap();
        let (ctx, dir, current) = drift_fixture(&tmp);
        write_conditions(&dir, &current, &[]);
        let before = fs::read(dir.join("conditions.json")).unwrap();

        assert_eq!(
            acknowledge_harness_descriptor_drift(&ctx, &dir, 3).unwrap(),
            None
        );
        assert_eq!(fs::read(dir.join("conditions.json")).unwrap(), before);

        // A record that predates descriptor provenance has nothing to compare.
        let legacy = serde_json::json!({
            "mode": "new-skill",
            "conditions": [],
            "timestamp": "2026-01-01T00:00:00Z",
        });
        fs::write(dir.join("conditions.json"), legacy.to_string()).unwrap();
        let before = fs::read(dir.join("conditions.json")).unwrap();

        assert_eq!(
            acknowledge_harness_descriptor_drift(&ctx, &dir, 3).unwrap(),
            None
        );
        assert_eq!(fs::read(dir.join("conditions.json")).unwrap(), before);
    }

    #[test]
    fn acknowledging_with_a_missing_conditions_file_is_an_error() {
        let tmp = TempDir::new().unwrap();
        let (ctx, dir, _current) = drift_fixture(&tmp);
        fs::create_dir_all(&dir).unwrap();

        let error = acknowledge_harness_descriptor_drift(&ctx, &dir, 3).unwrap_err();

        assert!(
            error
                .to_string()
                .contains("--accept-harness-drift: cannot read"),
            "{error}"
        );
    }

    #[test]
    fn envs_in_reach_finds_every_sibling_env_from_an_env_its_scope_or_below() {
        let tmp = TempDir::new().unwrap();
        let (iter, envs) = iteration_with_two_envs(tmp.path());
        let scope = crate::core::layout::envs_dir(&iter);
        let below = envs[0].join("sub").join("deeper");
        fs::create_dir_all(&below).unwrap();

        for start in [&envs[0], &below, &scope] {
            assert_eq!(
                reached(start),
                Some((2, envs.to_vec())),
                "from {}",
                start.display()
            );
        }
    }

    #[test]
    fn envs_in_reach_from_the_iteration_directory_uses_dispatch_json() {
        let tmp = TempDir::new().unwrap();
        let (iter, envs) = iteration_with_two_envs(tmp.path());
        fs::write(iter.join("dispatch.json"), "{}").unwrap();
        let cell = crate::core::layout::cell_dir(&iter, "e1", "with_skill");
        fs::create_dir_all(&cell).unwrap();

        for start in [&iter, &cell] {
            assert_eq!(
                reached(start),
                Some((2, envs.to_vec())),
                "from {}",
                start.display()
            );
        }

        fs::remove_file(iter.join("dispatch.json")).unwrap();
        assert_eq!(
            reached(&cell),
            None,
            "a directory that only happens to be named iteration-2 is not a run"
        );
        assert_eq!(reached(&iter), None);
    }

    #[test]
    fn envs_in_reach_is_none_outside_a_run() {
        let tmp = TempDir::new().unwrap();
        let (iter, _envs) = iteration_with_two_envs(tmp.path());
        fs::write(iter.join("dispatch.json"), "{}").unwrap();
        let unrelated = tmp.path().join("elsewhere");
        let not_numbered = tmp.path().join("other").join("iteration-x");
        fs::create_dir_all(&unrelated).unwrap();
        fs::create_dir_all(&not_numbered).unwrap();
        fs::write(not_numbered.join("dispatch.json"), "{}").unwrap();
        let workspace = tmp.path().join("ws");
        let envs_dir = workspace.join(crate::core::layout::ENVS_DIR_NAME);

        for start in [&unrelated, &envs_dir, &workspace, &not_numbered] {
            assert_eq!(reached(start), None, "from {}", start.display());
        }
        // No grandparent to derive a workspace from: must answer, not panic.
        assert_eq!(reached(Path::new("iteration-3")), None);
    }

    /// The selector must be copy-pasteable *and* behavior-preserving (#294):
    /// even when `run` was invoked from inside the skill dir (the case that
    /// used to render an empty selector), it names `--skill` as an absolute
    /// path and re-resolves to the same skill from an unrelated cwd. It must
    /// NOT invent a `--skill-dir` the invocation never used — `--skill-dir`
    /// sets `stage_siblings`, so re-running from that selector would stage
    /// every sibling skill ambiently and run a different experiment.
    #[test]
    fn target_args_are_self_sufficient_when_run_from_inside_skill_dir() {
        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let skill_subdir = make_skill(&root, "skills", "mr-review");

        // Mimic `run` started from inside the skill dir: no --skill-dir/--skill.
        let ctx = detect_run_context(DetectInput {
            cwd: Some(skill_subdir.clone()),
            ..Default::default()
        })
        .unwrap();

        let args = command_target_args(&ctx);
        assert!(
            !args.contains("--skill-dir"),
            "an invocation without --skill-dir must not gain one: {args}"
        );
        assert!(
            args.contains(&format!("--skill {}", artifact_path(&skill_subdir))),
            "selector names --skill as an absolute path: {args}"
        );

        // Round-trip: feeding the rendered selector back from an unrelated cwd
        // resolves the same skill with the same staging behavior.
        let other = root.join("elsewhere");
        fs::create_dir_all(&other).unwrap();
        let resolved = detect_run_context(DetectInput {
            skill: Some(ctx.skill_subdir.display().to_string()),
            cwd: Some(other),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(resolved.skill_subdir, ctx.skill_subdir);
        assert!(!resolved.stage_siblings);
    }

    /// `--skill-dir <dir> --skill <name>` is the sibling-staging form, so when
    /// the invocation used it the selector reproduces it exactly.
    #[test]
    fn target_args_keep_skill_dir_when_the_invocation_used_it() {
        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let skill_subdir = make_skill(&root, "skills", "mr-review");
        let skill_dir = skill_subdir.parent().unwrap().to_path_buf();

        let ctx = detect_run_context(DetectInput {
            skill_dir: Some(skill_dir.display().to_string()),
            skill: Some("mr-review".to_string()),
            cwd: Some(root.clone()),
            ..Default::default()
        })
        .unwrap();

        let args = command_target_args(&ctx);
        assert!(
            args.contains(&format!("--skill-dir {}", artifact_path(&skill_dir))),
            "selector keeps --skill-dir: {args}"
        );
        assert!(args.contains("--skill mr-review"), "{args}");
    }

    /// A suite given by `--evals-dir` belongs to no skill, so the selector names the skills
    /// directory and the suite and never a `--skill`, which would make one member own it.
    #[test]
    fn target_args_reemit_the_evals_dir_instead_of_a_skill() {
        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let skill_subdir = make_skill(&root, "skills", "mr-review");
        let skill_dir = skill_subdir.parent().unwrap().to_path_buf();
        let suite = root.join("evals").join("plugin");
        fs::create_dir_all(&suite).unwrap();

        let ctx = detect_run_context(DetectInput {
            skill_dir: Some(skill_dir.display().to_string()),
            evals_dir: Some(suite.display().to_string()),
            cwd: Some(root.clone()),
            ..Default::default()
        })
        .unwrap();

        let args = command_target_args(&ctx);
        assert!(
            args.starts_with(&format!(
                " --skill-dir {} --evals-dir {} --workspace-dir ",
                artifact_path(&skill_dir),
                artifact_path(&suite)
            )),
            "{args}"
        );
        assert!(!args.contains("--skill "), "{args}");

        // The selector resolves the same suite and namespace again.
        let reparsed = detect_run_context(DetectInput {
            skill_dir: Some(skill_dir.display().to_string()),
            evals_dir: Some(artifact_path(&suite)),
            cwd: Some(root),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(reparsed.skill_name, ctx.skill_name);
    }

    /// A run prepared with `--harness-file` must re-emit the flag in every
    /// generated follow-up command, or the follow-up silently resolves a
    /// different descriptor (#294).
    #[test]
    fn target_args_reemit_harness_file() {
        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let skill_subdir = make_skill(&root, "skills", "mr-review");
        let harness_file = root.join("overlay.toml");
        fs::write(
            &harness_file,
            r#"label = "claude-code"
"#,
        )
        .unwrap();

        let ctx = detect_run_context(DetectInput {
            cwd: Some(skill_subdir),
            harness_file: Some(harness_file.clone()),
            ..Default::default()
        })
        .unwrap();

        let args = command_target_args(&ctx);
        assert!(
            args.contains(&format!("--harness-file {}", artifact_path(&harness_file))),
            "selector re-emits --harness-file: {args}"
        );
    }

    /// The human runs `ingest`/`finalize` from a per-`(group, condition)` env dir.
    /// Without an explicit workspace root those commands default `workspace_root`
    /// to the derived eval home and bail "not found", so the selector must carry an
    /// absolute `--workspace-dir` pointing at the real workspace above the env.
    #[test]
    fn target_args_carry_absolute_workspace_dir() {
        let tmp = TempDir::new().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let skill_subdir = make_skill(&root, "skills", "mr-review");

        let ctx = detect_run_context(DetectInput {
            cwd: Some(skill_subdir),
            ..Default::default()
        })
        .unwrap();

        let args = command_target_args(&ctx);
        assert!(
            args.contains(&format!(
                "--workspace-dir {}",
                artifact_path(&ctx.workspace_root)
            )),
            "selector names absolute --workspace-dir: {args}"
        );
        assert!(
            ctx.workspace_root.is_absolute(),
            "workspace_root is absolute: {}",
            ctx.workspace_root.display()
        );

        // Round-trip from an env-like cwd below the workspace: feeding the
        // selector's roots back resolves the SAME workspace, not
        // the derived eval home.
        let env_like = ctx
            .workspace_root
            .join("mr-review")
            .join("iteration-1")
            .join("env");
        fs::create_dir_all(&env_like).unwrap();
        let resolved = detect_run_context(DetectInput {
            skill_dir: Some(ctx.skill_dir.display().to_string()),
            skill: Some(ctx.skill_name.clone()),
            workspace_dir: Some(ctx.workspace_root.display().to_string()),
            cwd: Some(env_like),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(resolved.workspace_root, ctx.workspace_root);
    }
}
