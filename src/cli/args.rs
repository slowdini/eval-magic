//! The `clap` derive command tree: the top-level parser, the shared/per-command
//! argument groups, and the subcommand enum.
//!
//! Flags are intentionally permissive (mostly optional); each handler tightens
//! them to what it actually requires (see the handlers in [`super::commands`]).

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

pub(crate) use super::fixture_args::FixtureArgs;
pub(crate) use super::harness_args::{HarnessArgs, HarnessCommands};
pub(crate) use super::init_args::InitArgs;
pub(crate) use super::pipeline_args::{DispatchArgs, GradeArgs, IngestArgs, RecordRunsArgs};
pub(crate) use super::run_args::RunArgs;
pub(crate) use super::workspace_args::{PromoteBaselineArgs, SnapshotArgs, TeardownArgs};

/// Run skill evals — measure whether an agent skill actually shifts behavior.
///
/// Compare the same task with and without a skill, or with two revisions.
/// Each run starts a fresh agent session in an isolated workspace. The CLI
/// stages skills for discovery, dispatches sessions through your chosen
/// harness, and grades both conditions against the same assertions.
///
/// Read `eval-magic docs evaluation` to decide when to run an eval, what to
/// measure and which conclusions the results support.
///
/// The run loop is one canonical workflow in both modes:
///
///   run → dispatch agents → ingest → dispatch judges → finalize → teardown
///
/// The default target is the skill in the current directory. Pass
/// `--skill <path-or-name>` to select one skill from elsewhere. Pass
/// `--skill-dir <dir>` only when you want every other skill in that directory
/// staged as part of the eval environment. With no subcommand, the default
/// action is `run`.
#[derive(Debug, Parser)]
#[command(
    name = "eval-magic",
    version,
    about = "Run skill evals — measure whether an agent skill actually shifts behavior.",
    after_help = super::help::AFTER_HELP
)]
pub(crate) struct Cli {
    /// Load a one-off harness descriptor file as the top registry layer.
    ///
    /// The file merges field-by-field onto any registered harness with the same
    /// `label` (or defines a new one), exactly like a project-local descriptor
    /// in `.eval-magic/harnesses/`, and — when `--harness` is omitted — its
    /// label becomes the invocation's default harness. Unlike discovered
    /// descriptor files (skipped with a warning when broken), errors in this
    /// explicitly named file are fatal.
    ///
    /// Every command `run` generates — the printed Next: steps and the
    /// RUNBOOK.md — re-emits this flag, because the descriptor it loads can
    /// decide whether a comparison is valid (dispatch templates, shadow
    /// isolation). Follow those commands verbatim: `run` records the resolved
    /// descriptor's digest in conditions.json, and `dispatch`/`ingest` warn
    /// when a follow-up resolves a different one. When the difference is a
    /// deliberate descriptor edit, pass `--accept-harness-drift` to `dispatch`
    /// or `ingest` once to record the new digest in conditions.json and silence
    /// the general descriptor drift warning for it. Launch templates stay
    /// frozen at preparation.
    #[arg(long, global = true, value_name = "PATH")]
    pub harness_file: Option<String>,
    #[command(subcommand)]
    pub command: Option<Commands>,
}

/// Flags shared by most subcommands.
#[derive(Debug, Args)]
pub struct CommonArgs {
    /// Optional directory of skills to stage as the eval environment.
    ///
    /// Use this when the skill under test needs sibling skills available. The
    /// built-in harnesses normally stage each treatment as `local-<skill-name>`. Each sibling
    /// folder inside this directory is staged under its natural name so
    /// cross-references resolve. The roster is read once, when the run resolves,
    /// and copied into the eval home with the skill itself; `conditions.json`
    /// records it, so what a report claims and what the environments held cannot
    /// disagree. Omit it for the default single-skill isolated run.
    #[arg(long)]
    pub skill_dir: Option<String>,
    /// Eval owner and, for a multi-skill treatment, one member of the set.
    ///
    /// With `--skill-dir`, this is the child folder name, inferred when the
    /// directory contains exactly one skill. Without `--skill-dir`, this is a
    /// skill directory path, or a child directory name relative to the current
    /// directory. Omit it when running from inside the skill directory.
    #[arg(long)]
    pub skill: Option<String>,
    /// Suite directory: read `evals.json` here instead of from a skill's own `evals/`.
    ///
    /// For a suite that belongs to no single skill, such as a whole-plugin suite at
    /// `evals/plugin/` beside a `skills/` directory. Needs `--skill-dir`, which supplies the
    /// skills, and excludes `--skill`: the suite's `skill_name` (one name or a list) is the
    /// whole treatment, and no member has to own the suite. Every suite-relative path resolves
    /// against this directory: overlay `files` and `files_root`, `setup_files`, `starting_state`
    /// files, `plan_source`, mutation sources, `EVAL_MAGIC_EVALS_DIR`, `calibration/` fixtures and
    /// the `baseline/` that `promote-baseline` writes. The suite also names the workspace
    /// namespace (its directory name plus a path digest), `conditions.json` (`skill_source.suite`)
    /// and `BASELINE.md`. Pass the same value to every command of a run; every command the run
    /// prints carries it. See `eval-magic docs isolation`.
    #[arg(
        long,
        value_name = "DIR",
        requires = "skill_dir",
        conflicts_with = "skill"
    )]
    pub evals_dir: Option<String>,
    /// Iteration number for post-dispatch steps (defaults to latest existing).
    #[arg(long)]
    pub iteration: Option<u32>,
    /// Comparison mode: `new-skill` (default, with vs. without) or `revision`
    /// (old vs. new).
    ///
    /// Mode A (`new-skill`) validates the skill or ordered skill set declared by
    /// `skill_name` against baseline behavior with none of those treatment skills
    /// loaded. Mode B (`revision`) snapshots and compares every treatment member.
    /// `revision` defaults `--baseline` to `baseline`.
    #[arg(long)]
    pub mode: Option<String>,
    /// Target harness: `claude-code` (default), `antigravity`, `cline`,
    /// `codex`, or `opencode`.
    ///
    /// All five built-ins support staged skills, transcript ingest, runner
    /// dispatch, and the automatically armed write guard; `claude-code`,
    /// `antigravity`, `codex`, and `opencode` additionally support scripted
    /// same-session follow-ups. Each reads its own per-task events file;
    /// Antigravity and Codex stage skills under `.agents/skills`, Claude Code
    /// under `.claude/skills`, Cline under `.cline/skills`, and OpenCode
    /// under `.opencode/skills`.
    /// The name is resolved against the harness descriptor registry after
    /// parsing; an unknown name errors listing every registered harness.
    #[arg(long)]
    pub harness: Option<String>,
    /// Workspace directory — the eval home (defaults outside the skill's repo).
    ///
    /// The artifact root. Iterations, envs, and campaign artifacts live here, so
    /// it deliberately defaults outside the skill under test: a run never writes
    /// into the repository it is measuring. The default is
    /// `$XDG_DATA_HOME/eval-magic` (or `~/.local/share/eval-magic`) plus a
    /// directory naming the skill directory it belongs to; `EVAL_MAGIC_WORKSPACE_DIR`
    /// overrides that, and this flag overrides both. `run` prints the path it
    /// chose, and every command it suggests already carries it. Pass the same
    /// value to every command of a run, including `teardown`.
    #[arg(long)]
    pub workspace_dir: Option<String>,
    /// Restrict to these eval ids (comma-separated).
    ///
    /// `run` and `dispatch` both honor it: `dispatch` runs only the selected
    /// evals' agent tasks, or with `--judges` only their judge tasks, and
    /// reports completion for that selection alone. `calibrate` honors it too,
    /// among the evals that have calibration fixtures. Mutually exclusive with
    /// `--skip`; every named id must exist, or the command aborts with the
    /// available ids listed. For cost-conscious reduced-set runs without editing
    /// `evals.json`.
    #[arg(long)]
    pub only: Option<String>,
    /// Skip these eval ids (comma-separated). Mutually exclusive with `--only`.
    /// `run` and `dispatch` both honor it, with the same selection rules, and
    /// `calibrate` honors it with the same rule among the evals that have
    /// calibration fixtures.
    #[arg(long)]
    pub skip: Option<String>,
}

/// `validate` only needs to know where to look.
#[derive(Debug, Args)]
pub struct ValidateArgs {
    /// Directory whose child skills' `evals.json` files should be batch validated.
    ///
    /// With `--evals-dir`, the skills the suite's `skill_name` has to name instead: each member
    /// must be a skill directory here, as `run --skill-dir` will need it to be.
    #[arg(long)]
    pub skill_dir: Option<String>,
    /// Skill directory to validate when `--skill-dir` is omitted.
    #[arg(long)]
    pub skill: Option<String>,
    /// Suite directory to validate: its `evals.json`, which lives in no skill's own `evals/`.
    ///
    /// The same directory `run --evals-dir` reads. Add `--skill-dir` to check the suite's
    /// treatment roster against the skills too.
    #[arg(long, value_name = "DIR", conflicts_with = "skill")]
    pub evals_dir: Option<String>,
}

/// Every subcommand on the CLI.
#[derive(Debug, Subcommand)]
pub(crate) enum Commands {
    /// Build dispatches and run evals (the default action).
    ///
    /// Builds the iteration workspace, copies and stages the treatment skill set, and
    /// emits `dispatch.json` (machine-readable) alongside `dispatch-manifest.md`
    /// (human-readable). It prepares the run but does not dispatch agents —
    /// `eval-magic dispatch` does. After setup, read `RUNBOOK.md` end to end; that
    /// generated file is the authority for the dispatch, ingest, judge, finalize,
    /// and teardown commands for the selected harness.
    ///
    /// See `eval-magic docs evaluation` to choose a comparison, budget for
    /// agent and judge sessions, and decide when to stop.
    ///
    /// A case with effective run count `R` creates `2R` native agent sessions: one
    /// per condition and repetition. Scripted follow-ups add up to `2R × F` model
    /// turns for `F` declared follow-ups. A `responder` case instead adds one
    /// agent turn and one small responder dispatch per round, up to its
    /// `max_turns` bound. A `plan_mode` case starts each session in the
    /// harness's native plan mode and adds one runner-authored approval turn
    /// before implementation; `plan_mode: "plan_only"` stops at the plan
    /// instead, costing one round. Check `eval-magic harness list` for `plan-mode`.
    /// Codex supports `plan_mode: true` only with `interaction` through app-server. A `plan_source` case costs one ordinary
    /// act-mode round and needs no capability. An `interaction` case lets the agent
    /// ask questions inside its session and present plans for policy review.
    /// Interactive Codex can also start in Default and select Plan once on
    /// a scripted turn with `mode: "plan"`. Omit `plan_source` and leave
    /// `plan_mode` off for that shape. Both modes keep
    /// workspace-write. Use a planning check to catch edits before approval.
    /// Omit `--codex-git-writes` and `plan_only` for interactive Codex. Each request
    /// left to a `responder` adds one small responder dispatch. The setting gives the
    /// agent tools it otherwise lacks, so do not compare its results with those of
    /// one-shot runs. Each `llm_judge` or
    /// `rubric_judge` assertion creates its effective sample count of judge tasks
    /// per condition and repetition. Review the printed run summary and obtain
    /// confirmation before spending model usage. `--dry-run`
    /// prints that summary (the plan, the dispatch count and the statistical
    /// floor) and writes nothing. Both modes check the selected evals'
    /// `planning_check` alternatives against the launch and observation
    /// capabilities before staging, including the project history, request
    /// source, and stop evidence required by bounded routes. See
    /// `eval-magic docs assertions`.
    ///
    /// Git is required. Every task environment is an independent, clean
    /// repository with a deterministic baseline commit and no remotes (clean
    /// unless the eval declares `starting_state` or a preparation command left
    /// files behind). Each is
    /// created under `<workspace>/.envs/`, named by an opaque key, so its path
    /// does not name the skill or the arm; `dispatch.json` lists them. An eval
    /// that declares `files_commit` has its `files` overlay committed
    /// separately, under the author, date and message the suite supplies; see
    /// `eval-magic docs codebase`. A source
    /// with no Git history of its own is initialized on branch work; a Git
    /// codebase keeps its own branch, or the repository's default branch when
    /// its ref is a tag or commit, unless `starting_state` names a new branch.
    /// The runner owns its root `.git`; task outputs
    /// remain ignored, and rebuilding an explicit iteration resets prior Git
    /// history, branches, and remotes before dispatch. The runner clears each
    /// environment's reflog after it has made its commits, so the reflog
    /// records only the agent's own work.
    ///
    /// Before dispatch, a shadow preflight scans every task environment for other
    /// discoverable copies of evaluated skills. Schema-v3 `plugin-shadow.json`
    /// distinguishes operator-environment sources (installed plugins, global and
    /// cross-harness directories) from project skills preserved from a sourced
    /// codebase. A codebase keeps its instructions, harness config, and project
    /// skills by default; set its `exclude_skill_sources` field to remove only the
    /// selected harness's project skill roots symmetrically before staging. See
    /// `eval-magic docs codebase` for configuration and provenance, and
    /// `eval-magic docs isolation` for operator-source remedies and verification.
    /// Codex looks up installed plugins once per preparation, with a five-second
    /// deadline. A failed lookup warns, records the result in plugin-shadow.json,
    /// and preparation continues.
    ///
    /// Staged skills, guard files, and framework outputs sit inside the task
    /// repository, so every environment also gets the project's own ignore files
    /// (`.prettierignore` and friends, detected from the codebase's tooling)
    /// taught to skip them — identically in both arms, so a project lint step
    /// cannot fail in the treatment arm alone. Set the codebase's `ignore_files`
    /// to name those files yourself, or to `[]` to opt out. Where a detected
    /// tool's ignore file is missing and may not be created (ESLint's
    /// `.eslintignore`), `run` warns instead and names the remedies. See
    /// `eval-magic docs codebase`.
    ///
    /// An eval, or the config as a default, can declare two shell commands that
    /// `run` executes once in each task environment after the baseline commit
    /// and before dispatch. Each runs from the environment root, outside the
    /// write guard, with your own environment plus `EVAL_MAGIC_EVALS_DIR`,
    /// bounded by `timeout_seconds` (default 600). `setup` runs first, to
    /// install dependencies (for example `npm ci`): a non-zero exit or a
    /// timeout stops `run` before anything is dispatched. `baseline_check` runs
    /// next, to learn whether the project's own checks already pass: a failure
    /// only warns, including when the two arms disagree. `env-prep.json`
    /// records each exit code and the full output is kept under `env-prep/`.
    /// Files a command leaves behind are part of the start state, so the
    /// baseline ref is moved to a snapshot of them. See
    /// `eval-magic docs codebase`.
    ///
    /// An eval can also declare `starting_state`, for tasks that continue
    /// someone else's unfinished work: a `branch` the environment starts on,
    /// and `uncommitted_files` copied in after `setup` and left uncommitted
    /// (modified or untracked). They are not listed in the agent's prompt. The
    /// baseline ref is moved to a snapshot of them, so only the agent's own
    /// edits are measured. A branch git rejects, or a missing source file,
    /// fails `run` before anything is built. See `eval-magic docs codebase`.
    Run(RunArgs),
    /// Run every task in a prepared iteration through its harness CLI.
    ///
    /// Reads `dispatch.json`, executes each task in its own private environment,
    /// and writes the task's `conversation.json` completion artifact. Its
    /// `duration_ms` is time inside eval-agent harness subprocesses, summed across
    /// resumed rounds. It excludes waits for a responder, judges, queueing and
    /// runner bookkeeping. `responder_ms` counts all consultations, including
    /// those that overlap Codex's work on an async question. A task that already has an artifact
    /// is skipped, so rerunning after a failure retries only what did not finish;
    /// `--overwrite` redispatches regardless, deleting the old artifact first.
    ///
    /// A task that fails is recorded and the batch continues — one bad dispatch
    /// does not abandon the campaign. The command exits nonzero if any task
    /// failed. A timeout stops the harness and writes a typed `timed_out`
    /// completion artifact with its elapsed harness time. A conversation that
    /// stops at a scripted gate is valid eval data, not a failure.
    ///
    /// Interrupting `dispatch`, for example with Ctrl-C, stops every running
    /// harness before the command exits, which can take 5 seconds. The tasks it
    /// cut short get no completion artifact, so a rerun retries them.
    ///
    /// A multi-turn task — one declaring scripted `turns`, or a `responder` that
    /// derives them — resumes the same native session for every turn it
    /// delivers, and each round must report the same native session ID or that
    /// task fails. A completed or normally stopped conversation records
    /// `delivered_followups`; a harness failure commits no artifact, so a rerun
    /// picks it up.
    ///
    /// In interactive Codex, a scripted follow-up with `mode: "plan"` changes
    /// mode only when `deliver_when` and `agent_response_matches` allow delivery.
    /// Text answers leave the mode unchanged. Plan revisions and approval do
    /// not consume the next scripted turn.
    ///
    /// After each round, a responder task consults `run --responder-model` through
    /// `responder_exec_template` or, by default, `exec_template`. Each consultation
    /// runs unguarded with only `prompt.txt` in a fresh directory under
    /// `<workspace>/.responders/` and writes `verdict.json` beside it. The runner keeps
    /// the prompt, verdict and logs under the run's `responder/turn-N/`. If the responder
    /// gives no usable reply or hits `max_turns`, check the warning and last assistant
    /// message before trusting the result. See `eval-magic docs conversations`.
    ///
    /// A task whose eval declares `interaction` gets answers during the session.
    /// Claude Code records them in `interaction/decisions.jsonl`. Codex records
    /// them in `codex-events.jsonl` and links each reply to the input echoed in
    /// the same turn. An undecided request or missed delivery fails the task.
    /// A rerun starts it over. `ingest` adds the replies and plan
    /// reviews to the run record. See `eval-magic docs conversations`.
    ///
    /// Subject prompt delivery comes from the preparation snapshot. The default
    /// is a file reference. A harness descriptor can opt into supplying the
    /// prepared prompt on stdin for the first round. See `eval-magic docs byoh`.
    ///
    /// In Codex Plan mode, a blocking question group needs one answer per ID.
    /// Use a single reply string or a JSON array encoded in that string for
    /// multiple questions. A completed native proposal is required for approval.
    /// A revision resumes Plan. Approval starts Default on the same thread.
    /// A refusal stops the run. See `eval-magic docs conversations`.
    ///
    /// A `plan_mode` task runs its opening round in the harness's plan mode
    /// and saves the presented plan as `outputs/plan.md`. It then approves the
    /// plan with one fixed message and continues the same session in act mode,
    /// unless the eval declared `plan_mode: "plan_only"`, which stops there
    /// with the plan as its output. Outside interactive review, the runner uses a verified plan file, a
    /// responder's verdict, or the planning round's final message, in that
    /// order. `conversation.json` records which. At task end, `dispatch`
    /// removes files under the plan directory when it can verify the task
    /// created them and confirm their identity and contents.
    ///
    /// Nested Codex sandboxes: if the same generated task command succeeds in
    /// an ordinary terminal with equivalent inputs and configuration, but
    /// fails inside the operator Codex session with `Operation not permitted`,
    /// the outer sandbox may be responsible. This error alone does not establish
    /// the cause. The inner sandbox cannot grant access denied by the outer process.
    ///
    /// Prefer running the generated `eval-magic dispatch` command from that
    /// ordinary terminal. Alternatively, approve or escalate the outer launch of
    /// `eval-magic dispatch` where the operator surface and policy support it,
    /// limited to the required workspace and process access. Keep the task's
    /// generated sandbox and eval guard enabled. Codex uses `--sandbox workspace-write`
    /// by default. For a run prepared with `--codex-git-writes`, dispatch verifies
    /// each task repository and guard before starting or resuming Codex, then
    /// supplies a workspace profile with private Git access. Fresh plans use
    /// app-server to check the profile and loaded hook before every prompt.
    /// A failed check stops the task. Inspect codex-stderr.log for details.
    /// Older plans keep their original CLI commands and layouts. An expired marker
    /// requires a fresh run. The earlier of the task timeout and marker expiry
    /// limits each agent turn. See
    /// `eval-magic docs isolation` for diagnosis and limits on creating the inner sandbox.
    /// For guarded Codex CLI batches, dispatch warns that hook enforcement is unverified.
    /// See `eval-magic docs guard`.
    Dispatch(DispatchArgs),
    /// Snapshot a workspace baseline.
    ///
    /// Snapshots the treatment as a Mode B baseline under
    /// `<workspace>/<eval-owner>/snapshots/<label>/`. A list-authored treatment
    /// snapshots every member atomically. Snapshots persist across iterations;
    /// delete them by hand when no longer needed.
    Snapshot(SnapshotArgs),
    /// Tear down one iteration and report remaining guards.
    ///
    /// Disarm the guard and remove staged skills in the selected iteration. Stop
    /// that run before cleanup. With --iteration, only that iteration is cleaned
    /// and a missing target is an error. Otherwise, cleanup selects the latest
    /// iteration and may also reclaim idle scaffolding, promoted iterations with
    /// no task environments or scratch, and reproducible ref snapshots.
    /// Prepared siblings and their scratch are preserved.
    ///
    /// Iterations holding unpromoted results keep their task environments. Use
    /// `promote-baseline` to save results, or name the iteration with `--discard`
    /// to delete it permanently. Usage totals (`run_summary.<condition>.usage`)
    /// survive in the promoted baseline's `benchmark.json`. See `eval-magic docs judging`.
    /// Cleanup removes calibration, judge and responder scratch for the selected iteration.
    /// The report lists retained runs and their on-disk marker state. See
    /// `eval-magic docs guard` for marker status and `eval-magic docs codebase`
    /// for inspecting and removing generated dependencies in stopped task repos.
    Teardown(TeardownArgs),
    /// Disarm the write guard.
    ///
    /// Removes only the write guard (e.g. mid-run, before hand-editing files the
    /// guard would block) — at the invocation cwd, and in every
    /// per-`(group, condition)` env of one iteration.
    ///
    /// With none of the target flags (`--skill-dir`, `--skill`, `--workspace-dir`,
    /// `--iteration`), run it from inside a task env, from the iteration
    /// directory, or from any directory below either: it disarms every env guard
    /// of that iteration, not only the one it stands in. With target flags it
    /// uses them to select the iteration (`--iteration` defaults to the latest),
    /// and a flagged invocation that resolves no run is never redirected to the
    /// iteration the cwd is in. Where neither the flags nor the working directory
    /// reach a run, it sweeps the cwd alone and says which guards it could not
    /// check, rather than reporting an all-clear for them. The full `teardown`
    /// removes the guard AND the staged skill set, and reclaims the workspace.
    TeardownGuard(CommonArgs),
    /// Ingest recorded transcripts into run records.
    ///
    /// New records include ordered observations, per-round coverage, and the
    /// effective reader's provenance. Attributable interrupted attempts may
    /// retain partial observations. Supported readers record project effects
    /// and their action intervals beside tool attempts. See
    /// `eval-magic docs conversations`.
    /// Ingest warns when the observed launch or capture coverage differs from
    /// the capabilities frozen at preparation. See `eval-magic docs byoh`.
    /// Permission-denial warnings use the observed mode at the refused action.
    ///
    /// Fixed-order chain: record-runs → detect-stray-writes → grade. Assembles
    /// each task's `run.json` + `timing.json`, scans for stray
    /// writes, and maps raw per-env guard logs through `dispatch.json` into
    /// `guard-denials.json` (including tasks without `run.json`). Malformed raw
    /// records fail with their source path and line number. It measures the
    /// finished environment against the `eval-magic/baseline` ref it was marked
    /// with, writing always-on files/lines/hunks totals and, per diff, the
    /// changed-file list (each modified file with its final text, within size
    /// limits) to `diff-scope.json` and the environment's diff to
    /// `diff.patch`, with one more patch beside it for each worktree or branch the
    /// agent moved, grades
    /// `transcript_check` assertions (tool patterns match native names plus the
    /// portable spellings the descriptors declare for that tool's role), prepares
    /// `diff_scope` grading for finalize (its counts include those worktrees and
    /// branches), injects held-out
    /// `command_check.setup_files` (removed again after each check), and executes each
    /// runner-owned command check in its task environment by default.
    /// Set `command_check.result` to `working` to include uncommitted work or
    /// `committed` to require a new commit. Checks then run in temporary
    /// checkouts of recorded results, including linked worktrees and moved
    /// branches. One checkout must pass every environment matrix cell. `EVAL_MAGIC_TASK_ROOT`
    /// points back to the original environment in those checkouts. Each
    /// command sees `EVAL_MAGIC_OUTPUTS_DIR`, the run's outputs directory, which
    /// can include `plan.md` for a presented plan or verified draft. It also sees
    /// `EVAL_MAGIC_DIFF_SCOPE`, the path of the run's `diff-scope.json`.
    /// Every assertion field is documented in
    /// `eval-magic docs assertions`. A command is bounded by `timeout_seconds`
    /// (default 1800); a timeout, or a command that could not run (exit 126 or 127, or
    /// its `unverifiable_exit_code`), is an unverifiable result that counts as failed and
    /// is tallied separately, and the `Command checks:` line gains `N unverifiable` when
    /// there are any. A task
    /// is eligible only after its runner-owned `run.json` exists, so a partial
    /// ingest leaves incomplete task environments untouched. A cached result is
    /// reused only when its authored definition, run-record and setup-file content digests
    /// match, plus the diff-scope digest when selecting a result. Diff scope is captured before
    /// held-out files are injected or any mutant is swapped in. A `mutation_check`
    /// assertion then swaps its mutant (replacement files or a patch) into the
    /// environment, runs its command, restores the files, and passes when the
    /// command fails; see
    /// `eval-magic docs assertions`. Mutation results depend on the definition,
    /// run record and mutation sources. The line `Mutation checks:` reports them. Then stops at the
    /// judge hand-off, writing one bounded `judge-evidence.md` per recorded run
    /// and listing the effective sample count of judge tasks per `llm_judge` or
    /// `rubric_judge` assertion. The exact evidence bundle is shared by that run's tasks and
    /// inlined into their prompts. Requires `--iteration`; reads each task's
    /// `outputs/<harness>-events.jsonl` when the harness exposes transcripts,
    /// under `outputs/turn-<n>/`. Dispatch the judge tasks it lists with
    /// `eval-magic dispatch --judges`.
    /// Attributable observations from an interrupted attempt can supply
    /// `planning_check` evidence to `grade --finalize`. A partial-only attempt
    /// supplies no command, mutation, diff, timing, or judge results.
    /// Re-running after a fix is safe — every sub-step skips work already done.
    Ingest(IngestArgs),
    #[command(about = super::compare_args::ABOUT, long_about = super::compare_args::LONG_ABOUT)]
    Compare(super::compare_args::CompareArgs),
    #[command(about = super::calibrate_args::ABOUT, long_about = super::calibrate_args::LONG_ABOUT)]
    Calibrate(super::calibrate_args::CalibrateArgs),
    /// Finalize grading after judge responses are in.
    ///
    /// See `eval-magic docs evaluation` to check whether the runs are comparable
    /// and interpret the results against your goals.
    ///
    /// Fixed-order chain: grade `--finalize` → aggregate. Merges judge verdicts,
    /// runner-owned `command_check` and `mutation_check` results, and deterministic
    /// `diff_scope` files/lines thresholds, and grades `planning_check` from
    /// current full or attributable partial observations before writing `grading.json` and
    /// `benchmark.json` with per-assertion rollups from observed assertion
    /// results. Planning cells also report `verified` and `unverifiable`.
    /// When the selected slot has only partial planning evidence, its command,
    /// mutation, and diff assertions are unverifiable and prior responses are
    /// ignored. Binary assertions keep their `passed`/`n` rollup; sampled LLM
    /// assertions retain every verdict, pooled vote counts, vote proportion, and
    /// pass^k; `rubric_judge` assertions report per-run score means, their
    /// unverifiable counts, and the distribution of chosen levels. Raw per-run
    /// metrics come from `diff-scope.json`.
    /// Each pass/fail result counts by its assertion's `weight` (default 1; `0`
    /// records the result without counting it), so `pass_rate` is the weighted
    /// mean while `passed`/`failed`/`total` stay plain counts. See
    /// `eval-magic docs assertions`.
    /// An unverifiable runner check, including a `planning_check` with
    /// incomplete evidence, is a failed
    /// result in `grading.json` with an `unverifiable` field; it is tallied in
    /// `summary.unverifiable`, kept out of the "substantive assertion(s) graded" count, and
    /// reported on its own line for each type.
    /// Each run's per-diff changed-file lists and its `diff.patch` (the
    /// environment's diff) stay beside the run rather than being rolled up, as do
    /// the patches of any worktree or branch the agent moved, which `diff_scope`
    /// thresholds count with the environment's. The benchmark also carries
    /// `run_summary.<condition>.usage`, the per-role token and cost totals (see
    /// `aggregate`). If a live
    /// guard remains armed — the cwd guard, or any per-task Cli env guard — prints
    /// a `teardown` reminder before source edits. Requires `--iteration`.
    Finalize(CommonArgs),
    /// Assemble run records from a dispatch and its transcripts.
    ///
    /// Assembles a schema-valid `run.json` and backfills `timing.json` for every
    /// task in a runner-built iteration, from `dispatch.json`,
    /// `conversation.json`, and each task's
    /// `outputs/turn-<n>/<harness>-events.jsonl`.
    /// An existing `run.json` is kept, and `timing.json` is only backfilled where
    /// missing, unless `--overwrite` regenerates both. New timing records
    /// carry independent `token_source` and `duration_source` fields: runner
    /// dispatches normally pair transcript-normalized tokens with runner-measured
    /// duration. Historical completion artifacts fall back to transcript duration
    /// when available. Regenerate records and timing after accounting changes
    /// with `--overwrite`, here or on `ingest`, which runs this step first.
    /// New records carry ordered `observations`, per-round signal coverage, and
    /// the reader provenance from this invocation. Claude stream-json and Codex JSONL
    /// can locate tool calls and results separately. Codex JSONL preserves assistant
    /// message phases and native turn ends. Supported readers record project
    /// effects with action intervals and gaps where outcomes are uncertain.
    /// Existing records keep their provenance until regenerated. Attributable
    /// interrupted attempts may write `partial-observations.json` without a full
    /// record or timing. See `eval-magic docs conversations`.
    /// Prepared capabilities are compared with observed launch facts and current
    /// reader coverage. Warnings identify the task, round, and evidence source.
    ///
    /// When the harness's transcript reports a breakdown beneath the token
    /// total, `timing.json` also records a `usage` object beside `total_tokens`:
    /// input, cache-write, cache-read and output tokens, and cost where the
    /// harness reports one. A figure the harness does not report is absent, not
    /// zero. A resumed conversation combines its rounds the way it combines the
    /// token total (see `eval-magic docs conversations`).
    ///
    /// For harnesses whose captures identify a refused tool call, it also writes
    /// `permission-denials.json` and warns on
    /// stderr: the dispatch can exit 0 either way, so a run the harness refused
    /// — and which therefore fell back to static reasoning — is otherwise
    /// invisible. Each shell-tool denial in it carries the refused command,
    /// capped at 300 bytes (see `eval-magic docs guard`). `aggregate` lifts one
    /// validity warning per affected task from
    /// that file. Entries carry the round and available native call ID. A
    /// refusal attributed to the guard, a confirmed planning write or patch, or a
    /// question or plan that the eval's `interaction` policy declined stays in the
    /// report outside the harness warning count. Harness shell refusals
    /// and refusals with unresolved mode attribution remain in that count.
    /// Report availability depends on the harness's denial reader.
    ///
    /// For harnesses whose captures report the session's discoverable skills and
    /// plugins, it also writes `session-surface.json` — one
    /// entry per dispatch and per resumed turn — and uses it to resolve the
    /// build-time shadow preflight's findings, writing `resolved_severity` back
    /// into `plugin-shadow.json`. A finding refuted in every expected cell
    /// becomes `isolated` and raises no validity warning; refuting requires every
    /// cell to have reported, so a missing transcript leaves it unverified rather
    /// than isolated. No file is written for a harness that cannot report a
    /// surface, so its absence never reads as "nothing loaded". For Claude Code
    /// it also lists, under `mcp_servers`, the MCP servers each dispatch showed
    /// (from the `init` and `commands_changed` events), and warns when a dispatch
    /// had one an agent could call. That list is a lower bound, so an empty one
    /// never proves that none loaded. See `eval-magic docs isolation`.
    RecordRuns(RecordRunsArgs),
    /// Detect writes outside each private task environment.
    ///
    /// Scans each run's `tool_invocations` and writes `stray-writes.json` with
    /// out-of-bounds file writes (violations), shell warnings, and reads of the
    /// live skill instead of its staged copy. Shell warnings cover containment
    /// and command policy findings. The audit also warns when shell expansion
    /// prevents the scanner from identifying the executable. See
    /// `eval-magic docs guard` for examples and limits.
    ///
    /// The audit also maps each guarded task's
    /// `.eval-magic-outputs/guard-denials.jsonl` through `dispatch.json` and writes
    /// the schema-gated iteration-level `guard-denials.json`, even without
    /// `run.json`. Normal edits inside the task environment are allowed.
    /// `aggregate` lifts violations, live-source reads, and one warning per
    /// denial-affected task into `benchmark.json`'s `validity_warnings`.
    DetectStrayWrites(CommonArgs),
    /// Grade run records (runner checks + LLM-judge task emission).
    ///
    /// Captures always-on final-environment files/lines/hunks totals plus, per
    /// diff, the changed-file list in `diff-scope.json` (each modified file with
    /// its final text, within size limits), writes the environment's
    /// diff to `diff.patch` beside it (truncated with a marker past its size cap)
    /// and one more patch for each worktree or branch the agent moved, which
    /// `diff_scope` counts with the environment's,
    /// and evaluates `transcript_check` assertions directly: regex against
    /// tool invocations or, for scripted evals, assistant messages across rounds.
    /// Checks can require a match before the final completion claim or before the
    /// first write — a write or patch tool call, or a shell command that writes a
    /// file in a recognized form (redirect, `tee`, `sed -i`, `touch`, `mkdir`, `rm`,
    /// `cp`, `mv`, `install`). `must_follow: last_write` requires a match at or
    /// after the last write, and `write_pattern` narrows the writes that
    /// `first_write` and `last_write` anchor on to those whose target path matches.
    /// Tool patterns are harness-portable: a miss on
    /// the native tool name is retried against the other spellings the harness
    /// descriptors declare for that tool's role (write/patch/shell/read), and the
    /// evidence names the alias that matched. See `eval-magic docs judging`. A `diff_scope` assertion gates the captured file count
    /// and/or added-plus-removed line count. Git supplies both, so the codebase's
    /// own `.gitignore` decides what counts and ignored build output stays out.
    /// `planning_check` uses typed observations of attempts, entry, drafts,
    /// presentations, approvals, and requests. A bounded check requires clean
    /// recorded project history through its outcome. A request-and-wait check
    /// also requires a linked user decision or a normal turn end.
    /// `grade --finalize` grades the alternatives from the current full or
    /// attributable partial record and counts unavailable evidence as failed by
    /// weight. A partial planning slot starts no checks and reuses no previous
    /// responses. Full-run judge bundles include bounded planning facts.
    /// Grade captures scope before it injects held-out `command_check.setup_files`
    /// (removed again after the check). Commands run in the task environment by
    /// default. Set `command_check.result` to `working` to try changed
    /// checkouts including uncommitted work, falling back to moved branches, or
    /// `committed` to require a new commit. One temporary checkout must pass every
    /// environment matrix cell. These checks get the original environment as `EVAL_MAGIC_TASK_ROOT`.
    /// Each command sees `EVAL_MAGIC_OUTPUTS_DIR`, the run's outputs directory, which
    /// can include `plan.md` for a presented plan or verified draft. It also sees
    /// `EVAL_MAGIC_DIFF_SCOPE`, the path of the run's `diff-scope.json`. Every
    /// assertion field is documented in `eval-magic docs assertions`. A command is
    /// bounded by `timeout_seconds` (default 1800); a timeout, or a command that could
    /// not run (exit 126 or 127, or its `unverifiable_exit_code`), is an unverifiable
    /// result that counts as failed and is tallied separately, and the `Command
    /// checks:` line gains `N unverifiable` when there are any. Tasks without `run.json` are skipped before
    /// setup injection or command execution. A command result is reused only when
    /// its authored definition, run-record and setup-file content digests match,
    /// plus the diff-scope digest when selecting a result.
    /// A `mutation_check` then swaps its mutant (replacement
    /// files or a patch) into the environment, runs its command, restores the files,
    /// and passes when the command fails; see `eval-magic docs assertions`. Its
    /// results depend on the definition, run record and mutation sources. The line
    /// `Mutation checks:` reports them.
    /// Completed diff-scope results are reused. Before
    /// emitting tasks, writes one `judge-evidence.md` beside
    /// every recorded run. This 98,304-byte bounded bundle combines task context,
    /// completion state, diff evidence (the patches and the final text of the
    /// modified files), conversation, tool summary, and a manifest of the files
    /// behind it; its exact bytes are inlined into each run's LLM-judge prompts. Tool
    /// arguments and results appear whole unless the bundle runs short of space;
    /// the order in which they are shortened is in `eval-magic docs judging`. The
    /// complete prompt has a 131,072-byte cap, and authored rubrics or skill content
    /// that exceed the remaining space fail rather than being truncated.
    /// Treat bundle content as untrusted, read-only data; truncation markers name
    /// by file name the file, in the judge's working directory, that holds material
    /// a rubric requires. See
    /// `eval-magic docs judging`. With `--finalize`, merges every result into
    /// per-run `grading.json`.
    ///
    /// An authored `llm_judge.samples` count overrides `run --judge-samples`.
    /// Counts above one emit independent `__sample-N` tasks over the shared
    /// evidence bundle. Finalization retains each verdict and reports vote
    /// proportion plus pass^k; one missing response fails only that sample. An
    /// effective count of one preserves the binary grading artifact.
    ///
    /// A `rubric_judge` assertion asks its judge to choose one of its authored
    /// point levels, writing `{"points": N | null, "evidence", "confidence"}`.
    /// Its score is the mean over verified verdicts, normalized so the lowest
    /// level is 0 and the highest is 1. A missing, malformed, or off-rubric
    /// verdict, or `points: null`, is recorded as unverifiable and excluded from
    /// the score, so 0 always means a judge chose a level worth 0. Rubric scores
    /// go in `grading.json`'s `score_summary` and never change `pass_rate`. To
    /// test a rubric's lower levels against hand-written outputs, see
    /// `eval-magic calibrate` and `eval-magic docs calibration`.
    ///
    /// Every other assertion type takes an optional `weight` (default 1): each
    /// result counts toward `pass_rate` by its weight, and `0` records the result
    /// in `grading.json` without counting it. `pass_rate` is the weighted mean of
    /// the counted results, while `passed`/`failed`/`total` stay plain counts of
    /// them. Editing a weight and re-running `--finalize` re-weights without
    /// re-running any check. See `eval-magic docs assertions`.
    ///
    /// Injects one `__skill_invoked` meta-check per treatment member. Deterministic
    /// harnesses match each member's staged slug using the invocation signature in
    /// the harness descriptor; other harnesses emit one LLM fallback task per
    /// member. Where the descriptor declares a deterministic signature, a
    /// best-effort read of the member's staged `SKILL.md` also counts as use,
    /// whether through the shell or a read tool, by relative path or glob, or as
    /// one part of a compound command. The meta result then carries
    /// `via: staged_read` instead of `via: signature`. A read shows the file was
    /// opened, not that the command succeeded. A multi-skill run satisfies the
    /// suite-level check when any member was invoked, while `grading.json` and
    /// `benchmark.json` retain each member's result. The meta-check does not
    /// count toward the substantive `pass_rate`.
    ///
    /// For an eval with `skill_should_trigger: false`, `grade` writes a
    /// `__skill_not_invoked` result per treatment member from the transcript instead,
    /// and emits no judge task for it. `passed` means the transcript is complete and
    /// shows no use of the skill. A skill found in use fails with `via`, even when
    /// the transcript is incomplete. A missing or incomplete transcript (`timed_out`,
    /// no conversation record, a round with no events) or a harness with no
    /// deterministic signal is `unverifiable`, never a pass. `finalize` prints a
    /// line for each case. For an eval with `skill_should_trigger: null` (multi-skill
    /// treatments only), `grade` writes a `__skill_invocation_observed` result per
    /// member the same way: `passed` means the skill was seen in use, neither outcome
    /// is a failure, and a member with no deterministic signal is `unverifiable`
    /// rather than judged. See `eval-magic docs judging`.
    ///
    /// Assertions come from the live `evals.json`, not the copy the iteration froze:
    /// `assertions` and `skill_should_trigger` are read from `<skill>/evals/evals.json`
    /// (or `<evals-dir>/evals.json` with `--evals-dir`) per eval id, while everything the run was defined by — prompt, files, turns,
    /// codebase, guard, runs — stays as the run captured it. The judging loop authors
    /// assertions from the run's own evidence, after the dispatch they grade. Every
    /// invocation prints the file it read them from, and each `grading.json` records it
    /// under `assertion_source`. An unreadable live file leaves the run-time copy in
    /// place with a warning; an invalid one stops grading. Cached judge verdicts are
    /// keyed by assertion id, so `dispatch --judges --overwrite` re-judges an edited
    /// assertion. Command checks and mutation checks invalidate automatically when
    /// their definition, replacement files, patches or run record change; `grade --overwrite`
    /// also re-executes an exact cache match.
    /// See `eval-magic docs judging`.
    Grade(GradeArgs),
    /// Aggregate before/after benchmark deltas.
    ///
    /// Reads grading + timing from an iteration and writes `benchmark.json` with
    /// grading / duration / token stats per condition, a per-assertion binary
    /// `passed`/`n`, sampled-vote, or rubric-score rollup from observed assertion
    /// results, the delta,
    /// `validity_warnings` (including incomplete timing sample counts, one per
    /// task in `guard-denials.json`, and one per task in
    /// `permission-denials.json` with refusals of the harness's own, plus
    /// grouped findings in schema-v3 `plugin-shadow.json` (v2 and legacy
    /// unversioned reports remain readable). Findings distinguish
    /// `operator-environment` sources from `codebase-sourced` project skills.
    /// The resolved descriptor's `isolates_live_sources = true` assertion
    /// suppresses only operator-environment findings; codebase findings require
    /// the eval's separate `codebase.exclude_skill_sources` policy. Incomplete Codex
    /// plugin inventory adds a validity warning even when the descriptor asserts
    /// isolation. The benchmark
    /// also carries raw per-run files/lines/hunks totals from `diff-scope.json`. Each
    /// run's per-diff changed-file lists, the environment's `diff.patch`, and the
    /// patch of each worktree or branch the agent moved stay in the run directory.
    /// Shadow
    /// findings retain their intrinsic warning or comparison-invalid severity,
    /// per-cell appearances, resolution, and remediation. A timing metric with
    /// `n: 0` is unavailable, not a measured zero. The top-level `diff_scope` field
    /// is omitted for compatible older iterations that predate metric capture.
    /// Source-mixing warnings are evaluated separately for token and duration
    /// metrics, so consistently split provenance is not treated as a mismatch.
    /// `responder_ms`, present when runs had a `responder`, is the time spent on it,
    /// including time that overlaps an async Codex turn. Only blocking waits
    /// reduce `duration_ms` and its delta.
    ///
    /// Compare the results of an eval that declares `interaction` only with runs that
    /// had the same setting, never with one-shot runs. A run that its `refuse` policy
    /// stopped while planning ended as intended and raises no warning, unless other
    /// runs of the same eval went on to implement. See `eval-magic docs conversations`.
    ///
    /// A campaign with `rubric_judge` assertions also reports each condition's
    /// per-run `rubric_score` and `rubric_unverifiable` counts, the score's
    /// delta, and `rubric_test`: a Mann-Whitney test stratified by eval, with an
    /// exact two-sided p-value and the probability that a run of the first
    /// condition outscores a run of the second on the same eval. A run with no
    /// scored pass/fail assertion, whether its assertions are all rubrics or all
    /// weight 0, adds no `pass_rate` sample. `benchmark.json` also reports each
    /// case's own `pass_rate` per condition under `cases`, from the same
    /// per-run samples. A planning cell's `verified` count includes proven
    /// failures and its `unverifiable` count includes weight-zero results.
    /// A partial planning slot contributes its grade without earlier timing,
    /// diffs, or usage. A result with an `unverifiable` marker (a timed-out or
    /// could-not-run `command_check`, an unverifiable `mutation_check`, or incomplete evidence for an
    /// absence `transcript_check` or a `planning_check`) still counts as failed; its per-assertion cell gains an
    /// `unverifiable` count, and each condition that lost a counted check gets a validity
    /// warning, because conditions that lose different numbers of checks are not compared
    /// like for like. See `eval-magic docs judging` and
    /// `eval-magic docs assertions`.
    ///
    /// For a condition with a skill loaded, `skill_invocation_n` and
    /// `skill_invocation_rate` count the runs whose `__skill_invoked` check
    /// passed, and `skill_read_only_n` counts those that passed only through a
    /// staged `SKILL.md` read rather than a host-reported invocation. A rate below
    /// 1 adds a validity warning, which names the read-only count when it is above
    /// 0. See `eval-magic docs judging`.
    ///
    /// Runs of a `skill_should_trigger: false` eval stay out of those fields and
    /// are reported as `skill_non_invocation` instead: `n` is the runs whose
    /// outcome was determined (skill unused or used), `rate` the share that did
    /// not use the skill (`null` when `n` is 0), and `unverifiable` the runs that
    /// could not be checked, which `n` and `rate` leave out. Unverifiable runs add
    /// a validity warning; a run that used the skill does not. Runs of a
    /// `skill_should_trigger: null` eval are also outside the rate and its warning,
    /// but their verified per-skill results count in `skill_invocations`. See
    /// `eval-magic docs judging`.
    ///
    /// Read `validity_warnings` before trusting the delta. See `eval-magic docs evaluation`
    /// for how to interpret a tie, a regression or an inconclusive result.
    /// When reading raw `diff_scope` entries, remember that smaller is not
    /// necessarily better. In rendered JSON, `n: 0` means unavailable, never a
    /// measured zero.
    ///
    /// Each condition's `run_summary.<condition>.usage` totals the tokens and
    /// cost its dispatches reported, by role: the eval agent from `timing.json`,
    /// judges from `judge-responses/`, responders from `responder/`. The figures
    /// are totals over every run, not means, and a figure the harness did not
    /// report is absent, not zero. `unreported` counts dispatches with no usable
    /// log; a role with any prints a warning here, not a validity warning. See
    /// `eval-magic docs judging`.
    ///
    /// Isolating dispatches from the live sources a shadow finding names, and
    /// confirming it worked, is `eval-magic docs isolation`.
    Aggregate(CommonArgs),
    /// Scaffold a first `evals/evals.json` for a skill.
    ///
    /// Creates `<skill>/evals/evals.json` with one schema-valid seed eval, then
    /// prints the next run/ingest/finalize/promote commands. Prompts
    /// interactively for any missing seed fields, and refuses to overwrite an
    /// existing eval file unless `--force` is passed. This is scaffold-only: it
    /// does not run agents, ingest transcripts, finalize, or promote results.
    ///
    /// Before writing the first prompt, see `eval-magic docs evaluation`
    /// for how to turn a goal into realistic cases and observable checks.
    ///
    /// With no codebase option, the scaffold uses eval-magic's default example
    /// codebase at a pinned commit. Choose an explicit remote with
    /// `--codebase-url` plus `--codebase-ref`, a local directory with
    /// `--codebase-path`, or the invocation directory with `--codebase-cwd`. See
    /// `eval-magic docs codebase` for source and reproducibility details.
    ///
    /// Extend the seed in `evals/evals.json`: `turns` scripts same-session
    /// follow-ups and `responder` derives them instead, `plan_mode` starts the
    /// session in the harness's plan mode and `plan_source` hands it a plan
    /// written beforehand, `interaction` answers questions and plan approvals
    /// inside the session (see `eval-magic docs conversations`),
    /// `files_root` resolves overlay sources
    /// applied at the codebase root, `files_commit` records that overlay as its
    /// own commit under an author, date and message you supply (see
    /// `eval-magic docs codebase`), `setup` is a command run once in each
    /// environment before dispatch, to install dependencies, `baseline_check`
    /// is a command run after it, to learn whether the project's own check is
    /// already red (see `eval-magic docs codebase`), `starting_state` starts
    /// the environment on a branch with files left uncommitted, for a task that
    /// continues someone else's work (see `eval-magic docs codebase`), and a
    /// per-eval `runs` value overrides `run --runs`. Add
    /// assertions after the first iteration, then check the file with
    /// `eval-magic validate`.
    Init(InitArgs),
    /// Promote a benchmark, gradings, and judge evidence into a committed baseline.
    ///
    /// Copies the iteration's `benchmark.json`, per-run `grading.json`, and
    /// bounded `judge-evidence.md` bundles to `<skill>/evals/baseline/`, or to
    /// `<evals-dir>/baseline/` for an iteration run with `--evals-dir`. The
    /// benchmark stays at that directory's root, gradings land under `grading/`,
    /// evidence bundles land under `evidence/`, and `BASELINE.md` records
    /// provenance. Missing bundles from compatible legacy iterations warn without
    /// blocking promotion. An existing hand-authored `NOTES.md` is retained; one
    /// is scaffolded when absent. The promoted `benchmark.json` carries
    /// `run_summary.<condition>.usage`, so a baseline keeps its token and cost
    /// totals after `teardown`. Promote before teardown when the result is worth
    /// keeping. Every file written is meant to be committed, so local paths are
    /// replaced with placeholders: `<workspace>` for the eval home, `<suite>`,
    /// `<skill>` and `<codebase>` for the recorded sources, `<home>` for the home
    /// directory, and `<user>` for the user name. The iteration's own files keep
    /// the real paths. See `eval-magic docs judging` for the evidence contract.
    PromoteBaseline(PromoteBaselineArgs),
    /// Validate `evals.json` files against the bundled schemas.
    ///
    /// For schema IDs and how to update external validators, see `eval-magic docs schemas`.
    Validate(ValidateArgs),
    /// Inspect and validate harness descriptors (built-in and user-supplied).
    ///
    /// Harnesses are described by layered TOML descriptor files: embedded
    /// built-ins → user-global (`$EVAL_MAGIC_CONFIG_DIR`,
    /// `$XDG_CONFIG_HOME/eval-magic`, or `~/.config/eval-magic`, each under
    /// `harnesses/*.toml`) → project-local (`.eval-magic/harnesses/*.toml`) →
    /// a one-off `--harness-file <path>`. A later file whose `label` matches an
    /// earlier descriptor overrides individual fields (field-level merge, not
    /// whole-file shadowing); a new `label` defines a new harness usable with
    /// `--harness`. `list` surveys the registry, `show` prints one resolved
    /// descriptor, `capabilities` inspects subject launches and evidence
    /// offline, and `lint` validates a descriptor file or registered name.
    Harness(HarnessArgs),
    /// Print an embedded guide, or list the available topics.
    ///
    /// Run `eval-magic docs` to list the offline guides for this version.
    /// Start with `eval-magic docs evaluation` to design a suite or read a
    /// benchmark. See `eval-magic docs byoh` to adapt a harness and
    /// `eval-magic docs isolation` for sandbox boundaries, nested Codex
    /// dispatches and excluding live skill sources.
    Docs {
        /// Topic to print (bare `docs` lists the available topics).
        topic: Option<String>,
    },
    /// Internal PreToolUse hook entry point. Invoked by the installed write-guard
    /// hook as `eval-magic guard <marker>`, not by users; hidden from help.
    ///
    /// Reads the hook payload (JSON) from stdin and prints a deny verdict, or
    /// nothing to allow. To test a policy by hand, pass `--check`: it prints
    /// the same verdict and exits with the same code, but records no denial.
    /// Without it, every denial is appended to the task's live
    /// `guard-denials.jsonl`, so a hand-run test pollutes the denial report.
    #[command(hide = true)]
    Guard {
        /// Decide and print the verdict without recording a denial, so a
        /// manual policy test leaves the marker's denial log untouched.
        #[arg(long)]
        check: bool,
        /// Path to the guard marker file. Defaults to
        /// `<cwd>/.claude/skills/.write-guard.json`.
        marker: Option<String>,
    },
    /// Internal Codex PreToolUse hook entry point. Invoked by the installed
    /// write-guard hook as `eval-magic guard-codex <marker>`, not by users;
    /// hidden from help.
    #[command(hide = true)]
    GuardCodex {
        /// Path to the guard marker file. Defaults to
        /// `<cwd>/.agents/skills/.write-guard.json`.
        marker: Option<String>,
    },
    /// Internal test fixture. A predictable child process for the suite to
    /// spawn — one that exits with a chosen code, emits chosen bytes, or writes
    /// a chosen file — so tests do not depend on the output conventions of
    /// utilities such as `true` or `printf`. Not for users; hidden from help.
    #[command(hide = true, name = "__fixture")]
    Fixture(FixtureArgs),
    /// Internal generic PreToolUse hook entry point. Invoked by the installed
    /// write-guard hook as `eval-magic guard-hook --harness <name> <marker>`,
    /// not by users; hidden from help. `guard` / `guard-codex` are frozen
    /// aliases of this for the claude-code and codex harnesses.
    #[command(hide = true, name = "guard-hook")]
    GuardHook {
        /// Harness whose embedded descriptor supplies the verdict shape; an
        /// unknown name fails open (allows the call).
        #[arg(long)]
        harness: String,
        /// Path to the guard marker file. Defaults to the harness's
        /// `<skills_dir>/.write-guard.json` under the cwd.
        marker: Option<String>,
    },
    /// (internal) Run one Codex app-server turn for the conversation driver.
    #[command(hide = true)]
    CodexRound {
        /// Runner-owned JSON input for this attempt and round.
        #[arg(long)]
        config: PathBuf,
    },
    /// (internal) MCP server that answers Claude Code's questions and plan
    /// approvals from a policy file — started by `claude`, not by users; hidden
    /// from help.
    #[command(hide = true, name = "permission-host")]
    PermissionHost {
        /// JSON file with the eval's `interaction` setting and what the round
        /// needs besides it.
        #[arg(long)]
        policy: PathBuf,
        /// JSONL file each request and decision is appended to. A host started
        /// again with the same file continues where the last one stopped.
        #[arg(long)]
        log: PathBuf,
    },
}
