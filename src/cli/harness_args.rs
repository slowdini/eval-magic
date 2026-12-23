//! Arguments and help text for the descriptor-inspection subcommands.

use clap::{Args, Subcommand};

/// `harness` groups the descriptor-inspection subcommands.
#[derive(Debug, Args)]
pub struct HarnessArgs {
    #[command(subcommand)]
    pub command: HarnessCommands,
}

#[derive(Debug, Subcommand)]
pub(crate) enum HarnessCommands {
    /// Scaffold a commented descriptor template and notes skeleton for a new
    /// harness.
    ///
    /// Writes two files into the project-local descriptor layer:
    /// `.eval-magic/harnesses/<name>.toml`, pre-filled with `label = "<name>"`
    /// and every optional table present as a commented-out, inline-explained
    /// example; and `.eval-magic/harnesses/<name>-notes.md`, the
    /// verification-record skeleton where each filled-in value's source is
    /// recorded. Transcript examples include flat mappings and a named passive reader.
    /// The scaffold is lint-clean exactly as written — `harness
    /// lint` passes before a single field is filled in, and the file registers
    /// `<name>` as a baseline harness immediately. Values must be verified
    /// against the harness's own documentation or observed output, never
    /// guessed. Scaffolding an already-registered name (e.g. the built-in
    /// `claude-code`) is allowed with a note: descriptor layers merge
    /// field-by-field, so the file overlays the registered harness instead of
    /// defining a new one. The `[guard]` table is never scaffolded —
    /// user-supplied descriptors may not declare it. The authoring guide is
    /// `eval-magic docs byoh`; its "Upstreaming your descriptor" section covers
    /// contributing the finished descriptor.
    Init {
        /// Label for the new harness (kebab-case, e.g. `cool-cli`); becomes
        /// the descriptor's `label` and both file names.
        name: String,
        /// Print the rendered descriptor template to stdout instead of
        /// writing files.
        ///
        /// Prints only the template (no notes skeleton, no next steps), so
        /// the output is redirectable — e.g. into a user-global layer
        /// (`~/.config/eval-magic/harnesses/`) or a one-off `--harness-file`.
        #[arg(long)]
        stdout: bool,
        /// Overwrite existing scaffold files.
        #[arg(long)]
        force: bool,
    },
    /// List every registered harness: name, source layer(s), enhancements.
    ///
    /// One line per harness with the layers that contributed to it (built-in,
    /// user, project, file — a merged descriptor shows all of them, e.g.
    /// `built-in + project`) and the enhancements the resolved descriptor
    /// declares (staging, skills-block, transcript, model-flag, guard,
    /// shadow-preflight, dispatch-recipes, conversation-resume, plan-mode,
    /// interaction; `baseline` when none). For subject launches and transcript evidence,
    /// use `harness capabilities NAME`. The session's
    /// default harness — `claude-code`, or the `--harness-file` descriptor when
    /// one is loaded — is marked `(default)`.
    List,
    /// Print one harness's resolved descriptor (after layer merging) as TOML.
    ///
    /// The output is authorable: the provenance header lists every contributing
    /// file as `#` comments, and the body is valid descriptor TOML you can copy
    /// into a layer file (`.eval-magic/harnesses/<name>.toml`) and edit. Fields
    /// at their baseline defaults are omitted. When reusing a guarded built-in's
    /// output as a user layer, drop its `[guard]` table and
    /// `run.supports_guard` first — user-supplied descriptors may not declare
    /// them.
    Show {
        /// Registered harness name (see `harness list`).
        name: String,
    },
    /// Inspect a resolved harness's subject launches and capture coverage offline.
    ///
    /// Shows the runner's start and resume modes, prompt delivery, subject
    /// switch control, and which signals the readers can capture. Matching
    /// structured records can supply direct evidence. Message text can supply
    /// request wording. An unverified launch override leaves tool availability
    /// unknown, even when a configured reader can still parse matching records.
    ///
    ///   eval-magic harness capabilities claude-code
    ///   eval-magic --harness-file overlay.toml harness capabilities claude-code
    ///
    /// Uses the same merged layers as `harness show`. Version-specific
    /// observations describe particular launches and may differ on your setup.
    /// This inspection launches no harness. The separate opt-in
    /// `harness lint --probe` checks final-response recovery. See
    /// `eval-magic docs byoh` for details.
    #[command(verbatim_doc_comment)]
    Capabilities {
        /// Registered harness label after descriptor merging.
        name: String,
    },
    /// Validate a descriptor file, or every layer of a registered harness.
    ///
    /// Descriptor file targets are linted as user-supplied by default and run
    /// the full load pipeline with one ✓/✗ line per check: TOML syntax + schema
    /// (unknown fields, bad capability names), the user-layer restrictions
    /// (`[guard]` and `run.supports_guard = true` stay built-in-only; unguarded
    /// runs fall back to the detect-stray-writes audit), and the cross-field
    /// invariants — merged onto the registered harness with the same `label`
    /// when one exists, so a partial override is checked against its real merge
    /// target. Observation readers and mappings require a primary transcript
    /// reader. Lint checks required selectors, dotted paths, and conflicts
    /// between readers and mappings after layer merging. A name target
    /// re-lints every discovered layer file strictly,
    /// preserving each source's actual layer and surfacing descriptors that
    /// registry initialization skipped with a warning. Exits non-zero when any
    /// check fails.
    ///
    /// For eval-magic developers checking an on-disk built-in source before a
    /// rebuild, `--as-builtin` skips only the user-layer restriction. It requires
    /// a positional file target, cannot be combined with `--harness-file`, and
    /// does not change registry loading; user-supplied descriptors remain unable
    /// to register built-in-only guard data.
    ///
    /// With `--probe`, and only after every static check passes, also exercises
    /// the descriptor end-to-end: renders `dispatch.exec_template` with a
    /// trivial prompt in a throwaway temp dir, runs it via `sh -c` from
    /// the temp `eval_root`, parses the configured transcript capture, and
    /// verifies it contains a non-empty final response.
    ///
    /// For `[dispatch.initial_subject]`, static lint checks the alternate
    /// template's slots. Author it to read stdin directly and redirect stdout
    /// and stderr to separate files under `<outputs_dir>`. The live probe
    /// exercises the base template. See `eval-magic docs byoh`.
    ///
    /// `--probe` invokes the real harness CLI (network, tokens, usage
    /// limits), so it is opt-in and never runs as part of standard CI checks
    /// — it is a one-time BYOH check. Before exec it prints an "about to
    /// execute" banner with the rendered command and asks `y/N`; pass `--yes`
    /// to skip the prompt, and `--probe-timeout <SECS>` (default 300 = 5 min)
    /// to cap the run.
    Lint {
        /// Descriptor file path, or a registered harness name.
        ///
        /// Optional when `--harness-file` is passed: that file is then the
        /// target, since it already names exactly one descriptor.
        target: Option<String>,
        /// Treat a descriptor file as a built-in source for this lint only.
        ///
        /// Skips the user-layer restriction so eval-magic developers can check
        /// an edited source under `harnesses/` without rebuilding first. Schema
        /// and cross-field invariant checks still run. This does not change
        /// registry loading, requires a positional file target, and cannot be
        /// combined with `--harness-file`.
        #[arg(long, requires = "target")]
        as_builtin: bool,
        /// Execute the dispatch exec template with a trivial prompt and verify
        /// transcript-owned final-response recovery (opt-in; costs real CLI usage). See the
        /// subcommand description above for the full contract.
        #[arg(long)]
        probe: bool,
        /// Skip the interactive `y/N` confirm before a `--probe` exec.
        /// Default-deny when stdin is not a TTY, so the probe never runs
        /// unattended inside a pipe or CI step.
        #[arg(long)]
        yes: bool,
        /// Override the `--probe` exec timeout in seconds (default 300 = 5 min).
        #[arg(long, value_name = "SECS")]
        probe_timeout: Option<u64>,
    },
}
