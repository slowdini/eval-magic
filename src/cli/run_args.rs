//! Arguments and help text for preparing an eval run.

use clap::Args;
use clap::builder::TypedValueParser;

use super::args::CommonArgs;
use crate::core::BootstrapScope;

/// `run` adds the build-time flags (mode/baseline selection, staging toggles,
/// guard, bootstrap) on top of the common set.
#[derive(Debug, Args)]
pub(crate) struct RunArgs {
    #[command(flatten)]
    pub common: CommonArgs,
    /// Baseline snapshot label (defaults to `baseline` in `--mode revision`).
    ///
    /// The snapshot label to use as the `old_skill` arm in revision mode (see
    /// `snapshot`).
    #[arg(long)]
    pub baseline: Option<String>,
    /// SessionStart-equivalent bootstrap file inlined into each dispatch.
    ///
    /// A Markdown file prepended verbatim to every dispatch prompt inside a
    /// `<session-start-context>` block — product-specific framing a SessionStart
    /// hook would inject. It does NOT enumerate skills (the auto-built
    /// available-skills block is the single source of the skill list). Omit it and
    /// dispatches carry only that inventory.
    ///
    /// By default (`--bootstrap-scope all`) every condition gets the file, and a
    /// condition without the treatment gets it with each treatment skill's bullet
    /// redacted. See `--bootstrap-scope` to keep it out of a skill-free arm.
    #[arg(long)]
    pub bootstrap: Option<String>,
    /// Which conditions receive the `--bootstrap` file: `all` (default) or `treatment`.
    ///
    /// `all` inlines it into every condition, redacting each treatment skill's
    /// bullet from the copy a condition without the treatment receives. Text that
    /// describes the treatment in any other form still reaches that arm.
    ///
    /// `treatment` gives the file only to the conditions that load the treatment
    /// skill set: `with_skill` in `--mode new-skill`, both arms in `--mode
    /// revision`, since each stages a version of it. A condition without the
    /// treatment gets no `<session-start-context>` block at all, so its prompt
    /// reads exactly as a run without `--bootstrap` would build it. Use it when the
    /// bootstrap belongs to the treatment, such as a plugin's own session-start
    /// text in a whole-plugin eval whose control has no plugin: the control then
    /// stays fixed when the bootstrap is revised. Works with `--neutral-prompt`,
    /// a multi-skill treatment and `--no-stage` (where the treatment is inlined
    /// rather than staged). Requires `--bootstrap`. Recorded as `bootstrap_scope`
    /// in `conditions.json` whenever a bootstrap is given, and in the provenance
    /// table `promote-baseline` writes to `BASELINE.md`.
    #[arg(
        long,
        value_name = "SCOPE",
        requires = "bootstrap",
        value_parser = clap::builder::PossibleValuesParser::new(["all", "treatment"])
            .map(|value| value.parse::<BootstrapScope>().expect("a listed scope parses"))
    )]
    pub bootstrap_scope: Option<BootstrapScope>,
    /// Print the run plan and exit, writing nothing.
    ///
    /// Validates the configuration and resolves the codebase, overlays and
    /// baseline exactly as `run` does, then prints the conditions, sources,
    /// dispatch count and statistical floor. No iteration, task environment or
    /// artifact is created, so a dry run needs no `teardown` and repeating it
    /// reports the same iteration number. With --codex-git-writes, preview the
    /// full-copy storage budget for inspectable local sources. Remote sources
    /// are measured during preparation. What only a built environment can
    /// check does not run: the plugin-shadow preflight, ignore-file detection,
    /// task-environment setup, the codebase checkout, and each eval's
    /// `starting_state`, `setup` and `baseline_check`. `run` spends no model
    /// usage, so to inspect `dispatch-manifest.md`, the dispatch prompts or
    /// `RUNBOOK.md`, run it without `--dry-run` and discard the iteration with
    /// `eval-magic teardown`.
    #[arg(long)]
    pub dry_run: bool,
    /// Inline each condition's SKILL.md into the dispatch prompt instead of
    /// staging it under the harness skills dir.
    ///
    /// For harnesses without project-local skill discovery. Forces the LLM-judge
    /// meta-check tier and inlines only SKILL.md (not sibling skills or sibling
    /// asset files); use the staged (default) path when the measured behavior
    /// depends on sibling files. The isolated env (`env/`) is still built either
    /// way — `--no-stage` only skips populating the harness skills dir. Also
    /// disables the write guard (auto-armed or explicit) — it requires staging —
    /// so no-stage runs are unguarded and rely on `detect-stray-writes` after
    /// the fact.
    #[arg(long)]
    pub no_stage: bool,
    /// Arm the write guard explicitly (it auto-arms when the harness supports it).
    ///
    /// The write guard arms automatically on guard-capable built-in harnesses
    /// whenever staging is active, so this flag only makes the request explicit:
    /// where auto-arm quietly stays off (no declared guard, or `--no-stage`), an
    /// explicit `--guard` warns, and a harness defined only by user-supplied
    /// descriptors rejects it in preflight (rerun without it;
    /// `detect-stray-writes` audits after the fact). Opt out with `--no-guard`.
    /// The preparation state is written as `guard_armed` in `conditions.json`,
    /// mirrored as `guard` in `dispatch.json` and `guard_armed` in
    /// `benchmark.json`, and included in promoted baseline provenance.
    ///
    /// When loaded, the guard is a harness-native `PreToolUse` hook that blocks subagent
    /// writes/installs outside the isolated run env (the agent-under-test's cwd)
    /// while dispatches run. The task env is its sole allowed write root; host temp
    /// directories are out of bounds. Dispatch prompts name `<eval-root>/tmp` as
    /// the task-local scratch directory (create it when needed); eval-magic does
    /// not rewrite `TMPDIR`, `TMP`, or `TEMP`. Because the framework designates
    /// that directory, what an agent puts there is excluded from diff scope and
    /// from the project's own ignore files — so a `diff_scope` budget covers the
    /// change, not the scratch work, and judges never read scratch notes as the
    /// deliverable.
    /// Because the harness already cwd-bounds the agent's direct file tools to the
    /// env, the guard's main remaining value is blocking Bash-subprocess escapes the
    /// cwd boundary doesn't cover and acting as a backstop when the isolated session
    /// runs with relaxed permissions. Recognized development mutations require an
    /// allowance from the eval's `guard` configuration. `allow_commands` grants
    /// literal shell-token prefixes; `allow_tools` grants every invocation of an
    /// executable basename and, on Claude Code, names the MCP tools the agent may
    /// call. Matching skips leading assignments such as `HOME="$PWD/tmp/home"`,
    /// including those passed to `env`. Redirect targets are checked separately
    /// from command arguments. A per-eval block replaces the config-level default. With
    /// no explicit block, eval-magic composes packaged profiles detected from the
    /// staged task tree. See `eval-magic docs guard` for configuration, matching,
    /// packaged profiles, and examples.
    ///
    /// Command allowances never bypass containment checks. Known destination options
    /// with dynamic, missing, or outside values are blocked, as are global/user
    /// install modes that do not have a supported in-env destination. Recognized
    /// destinations include npm `--prefix`, pnpm `-C`/`--dir`, Yarn/Bun `--cwd`,
    /// pip `--target`/`--prefix`/`--root`/`--src`, and Cargo `-C`/`--target-dir`
    /// plus its target-dir environment variables. The filesystem mutators `touch`,
    /// `mkdir`, `rm`, `cp`, `mv`, and `install` are read the same way: their
    /// operands, their `-t`/`--target-directory` destinations, and the sources a
    /// `mv` unlinks must all resolve inside the environment. A glob confined to one
    /// path component under an in-env directory stays allowed; a variable or command
    /// expansion names no path and is blocked.
    ///
    /// The guard allows an unresolved executable name such as `"$TOOL"` unless
    /// another check blocks the call. `detect-stray-writes` warns when the shared
    /// scanner finds an expansion in the executable name. A literal tool with
    /// dynamic arguments or a leading assignment still gets its usual checks.
    /// A clean audit means the scanner found no issues in the calls it checked.
    /// It can miss writes through scripts, interpreters, shell functions, or
    /// unrecognized utilities.
    ///
    /// Local Git operations such as status, diff, add, commit, and branching are
    /// allowed inside the task repository. Repository-routing escapes and remote Git
    /// operations are blocked; `--no-guard` opts out of those blocks, though task
    /// repositories still begin with no remotes. Literal relative redirect and `tee`
    /// targets resolve from the tool invocation cwd; dynamic, malformed, or outside
    /// targets are blocked. Commands inside an unquoted `( ... )` group or
    /// `$( ... )` substitution, and the script of a `sh`, `bash`, `dash`, `ksh`, or
    /// `zsh` run with `-c` or a flag cluster such as `-lc`, are checked as commands
    /// of their own. On Claude Code, every MCP tool (`mcp__*`) is blocked unless
    /// `allow_tools` names it or its `mcp__<server>` prefix, and `EnterWorktree` is
    /// blocked when its `path` is outside the task environment. Every denial
    /// appends metadata to the task's `.eval-magic-outputs/guard-denials.jsonl`:
    /// the tool, the reason, the resolved targets, the input keys, and, for
    /// shell-tool denials only, the command text capped at 300 bytes (never a
    /// patch body or file content); `ingest` joins those logs into
    /// `guard-denials.json`, and `aggregate` emits one validity warning per
    /// affected task. Re-arming truncates stale raw records; disarming the guard
    /// preserves the current log. The marker auto-expires after 6h and is torn
    /// down at the next run; while armed the
    /// hook fires on your own tool calls too. If it remains armed after `finalize`,
    /// `finalize` reminds you to run `teardown` before editing source (which disarms
    /// the cwd guard and every per-`(group, condition)` Cli env's guard). Requires
    /// staging — with `--no-stage` the guard stays off and the run is unguarded.
    /// Hook loading and enforcement are unverified for ordinary Codex CLI tasks.
    /// They require project-local configuration and use `--dangerously-bypass-hook-trust`.
    /// Interactive Codex and fresh --codex-git-writes tasks check a session hook
    /// through app-server. Judges and responders omit the trust bypass.
    /// Unguarded, stray writes are only *detected* after the fact by
    /// `detect-stray-writes`, never blocked.
    /// Under Claude Code the `PreToolUse` hook is staged in each env's
    /// `.claude/settings.local.json`, and each `claude -p` dispatch loads it from
    /// that cwd (`cd <eval-root>` — the recipe never passes `--bare`). Under
    /// Antigravity the hook is staged under `.agents/hooks.json`
    /// (`write-guard`).
    /// When invoking this from inside Codex, staging writes `.agents/skills` and
    /// default guarded runs also write `.codex/hooks.json`. Codex protects those paths in
    /// its default workspace-write sandbox, so approval/escalation may be needed.
    #[arg(long)]
    pub guard: bool,
    /// Opt out of the write guard for this run.
    ///
    /// The guard arms automatically on harnesses that declare one (see
    /// `--guard`). Pass this to run unguarded — e.g. when the skill under test
    /// legitimately writes outside the isolated run env — and to silence the
    /// unguarded-harness preflight warning. Unguarded, out-of-bounds writes are
    /// only *detected* after the fact by `detect-stray-writes` (folded into
    /// `ingest`), never blocked.
    ///
    /// Dispatches deliberately run with relaxed harness permissions so the
    /// agent-under-test can actually execute commands, which makes the guard
    /// the only enforcement boundary. Opting out therefore leaves the dispatch
    /// with no boundary at all, not merely a weaker one.
    #[arg(long, conflicts_with = "guard")]
    pub no_guard: bool,
    /// Let the Codex agent branch, stage and commit in its private task repository.
    ///
    /// Requires the built-in Codex launch templates, staging and the write guard.
    /// Both arms receive private Git objects, which can cost a copy of the history
    /// per task. Use --dry-run to estimate local storage. Preparation checks space
    /// and available inodes for the remaining copies and baseline files before
    /// each task. Move the workspace or reduce --runs if the budget exceeds capacity.
    /// Fresh iterations use Codex app-server for non-interactive agents. Before
    /// each prompt, including resumes, dispatch checks the private checkout,
    /// post-setup baseline, permission profile and trusted runner hook. A failed
    /// check stops that task. Project configuration stays inactive and unrelated
    /// hooks keep their own trust settings. Previously prepared CLI plans, judges
    /// and responders keep their launch paths. Verify a disposable commit and a
    /// guard denial on the host before scoring. The default stays off.
    /// See `eval-magic docs isolation` for compatibility and verification.
    #[arg(long, conflicts_with_all = ["no_guard", "no_stage"])]
    pub codex_git_writes: bool,
    /// Stage the skill under this verbatim name. Built-ins default to `local-<skill-name>`.
    ///
    /// For name-confound experiments. A scalar `skill_name` and one staging
    /// condition are required; a multi-skill treatment is rejected because one
    /// override cannot name every member. Refuses to clobber an existing dir and
    /// registers the staged name for next-run cleanup. Mutually exclusive with
    /// --neutral-prompt, which stages every skill under test under its real name.
    /// Built-ins use the same identifier across iterations and revisions. OpenCode and
    /// Antigravity add a stable suffix when sanitizing or truncating a name. Two staged
    /// skills cannot share a destination, including a sibling. See `eval-magic docs isolation`.
    #[arg(long)]
    pub stage_name: Option<String>,
    /// Keep the dispatch prompt free of eval framing and of the subject skill's staged name.
    ///
    /// Omits, in both arms: the "single test case for a skill evaluation framework" opener, the
    /// `Codebase overlay files:` list (the files are still placed in the environment, so the eval's
    /// `prompt` must name any file the agent needs), the `No skill is loaded.` line a skill-free
    /// arm carries when it has neither an inventory nor a `--bootstrap` file. Both prompt styles
    /// wrap bootstrap content in `<session-start-context>`. The treatment arm also omits the
    /// staged identifier and fallback path to SKILL.md. To make that safe, the runner stages
    /// every skill under test under its real name (`.claude/skills/<name>/`) instead of the
    /// generated identifier, so the harness's own skill listing, the prompt's inventory and
    /// the Skill tool agree. The subject still appears in the available-skills inventory: that is
    /// the treatment. The task environment and scratch lines, the `Instructions:` block and the
    /// path of the prompt file stay. Works in both modes, with a multi-skill treatment and with
    /// `--no-stage`; mutually exclusive with `--stage-name`.
    ///
    /// A real name can collide with a live copy: a user-scope skill of the same name can shadow the
    /// staged one, and a transcript cannot prove it absent from the treatment arm. Exclude live
    /// copies and declare it; see `eval-magic docs isolation`. A name the harness rejects (OpenCode
    /// and Antigravity allow lowercase letters, digits and single hyphens, up to 64 characters)
    /// fails the run instead of being renamed. Recorded as `neutral_prompt` in `conditions.json`.
    #[arg(long, conflicts_with = "stage_name")]
    pub neutral_prompt: bool,
    /// Runs per condition cell, for variance reduction (default: 1).
    ///
    /// Dispatches every eval N times per condition, so an iteration needs
    /// `evals × 2 conditions × N` dispatches. Each run gets its own
    /// `run-<k>/` directory under the cell directory (own `inputs/`, `outputs/`,
    /// `run.json`, `timing.json`, `grading.json`) and a unique
    /// `agent_description` carrying an `r<k>` segment. With N=1 the layout is
    /// unchanged (artifacts sit directly in the cell directory). A cell
    /// directory is `eval-<id>/<key>/`, named by the condition's opaque
    /// `blind_key` from `conditions.json`, so the paths a judge reads do not
    /// name the arm. The benchmark's per-condition `mean`/`stddev`/`n` then
    /// reflect all runs. A per-eval `runs` field in evals.json overrides this
    /// flag for that eval.
    /// Before staging, a fully binary run summary prints the minimum attainable
    /// two-sided Fisher exact p-value for each effective run count, assuming
    /// perfect separation between the two conditions. A run with sampled LLM
    /// assertions that count toward the pass rate instead identify vote
    /// proportion and pass^k as non-binary endpoints. Evals with
    /// `rubric_judge` assertions leave the Fisher line;
    /// one line gives the smallest two-sided p the stratified Mann-Whitney test
    /// of their rubric score can reach, which multiplies across evals. Only that
    /// rubric test reports an observed p-value, in `benchmark.json`; eval-magic
    /// never applies a significance threshold. With two or more evals and no
    /// `rubric_judge` assertion, the plan also prints one hypothetical line: the
    /// smallest two-sided p a rubric endpoint would let those evals reach, so
    /// the run count can be chosen before the rubrics exist.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    pub runs: u32,
    /// Agent-under-test model for CLI dispatches; otherwise recorded as
    /// provenance.
    ///
    /// The commands `dispatch` spawns include the harness-native model flag when
    /// the adapter supports one (e.g. Codex's `-m`, Claude Code's `--model`);
    /// otherwise the value is persisted to `conditions.json` for
    /// `promote-baseline`.
    #[arg(long)]
    pub agent_model: Option<String>,
    /// Environment override for eval-agent, responder, and judge dispatches
    /// (`KEY=VALUE`, repeatable).
    ///
    /// Descriptor defaults from `[dispatch.env]` apply first; repeated CLI
    /// entries override them by key, with the last occurrence winning. Values
    /// may be empty and may contain `=`. The resolved map is recorded in
    /// `conditions.json` and `dispatch.json`, so do not use this flag for
    /// secrets. Runner-owned `command_check` and `mutation_check` assertions are
    /// unaffected. Unset
    /// keys keep inheriting the operator's environment.
    #[arg(long, value_name = "KEY=VALUE")]
    pub agent_env: Vec<String>,
    /// Default judge model for emitted judge tasks.
    ///
    /// `grade` writes this into `judge-tasks.json` for judge tasks that do not
    /// have an assertion-level `model` override, and `dispatch --judges` passes
    /// it through using the harness-native model flag. Also persists to
    /// `conditions.json` for `promote-baseline`.
    #[arg(long)]
    pub judge_model: Option<String>,
    /// Default verdict count for authored LLM-judge assertions (default: 1).
    ///
    /// An assertion-level `samples` value overrides this option. Counts above one
    /// dispatch independent judges over the same bounded evidence bundle. For
    /// `llm_judge` they are reported as vote proportion p plus pass^k = p^N; a
    /// `rubric_judge` score is the mean over its verified verdicts. The framework-injected
    /// skill-invocation meta-check remains single-shot. See
    /// `eval-magic docs judging`.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    pub judge_samples: u32,
    /// Model that answers the agent for evals declaring a `responder`.
    ///
    /// `dispatch` consults it once after every round, through the same harness
    /// as the agent under test, using the harness-native model flag. It is
    /// run-level on purpose: answering one eval with a different model than its
    /// neighbours puts a second uncontrolled variable inside the comparison.
    /// Omit it to answer on the harness's default model. Also persists to
    /// `conditions.json` for `promote-baseline`. See
    /// `eval-magic docs conversations`.
    #[arg(long)]
    pub responder_model: Option<String>,
    /// Provenance label for this run, persisted into `conditions.json`.
    ///
    /// Surfaced in `BASELINE.md` by `promote-baseline` (its own `--label` flag
    /// still overrides).
    #[arg(long)]
    pub label: Option<String>,
}
