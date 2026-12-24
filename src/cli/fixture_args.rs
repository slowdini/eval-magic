//! Arguments for the hidden `__fixture` subcommand that tests spawn.

use std::path::PathBuf;

use clap::Args;

/// Flags for the hidden `__fixture` subcommand.
///
/// Each flag stands in for a POSIX construct a test would otherwise spawn.
/// The fixture emits one output string built from `--pad`, then `--text`, then
/// `--echo-env`, `--emit-cwd`, `--list-dir` (in that order, joined by `--separator`), sends it to
/// stdout and optionally to `--write`/`--append`, and exits with `--exit` — or `1` when any
/// `--require-*` check failed.
///
/// Requirements never suppress the effects. The matrix suites read their append
/// log to prove every cell ran, including the cells expected to fail.
#[derive(Debug, Args, Default)]
pub struct FixtureArgs {
    /// Exit code to leave with when every requirement holds.
    #[arg(long, default_value_t = 0)]
    pub exit: i32,
    /// Literal output fragment; repeatable.
    #[arg(long)]
    pub text: Vec<String>,
    /// Emit the value of this environment variable; repeatable.
    #[arg(long = "echo-env")]
    pub echo_env: Vec<String>,
    /// Value emitted by `--echo-env` for a variable that is not set. Without it
    /// an unset variable contributes an empty fragment.
    #[arg(long)]
    pub default: Option<String>,
    /// Emit the process's current working directory.
    #[arg(long = "emit-cwd")]
    pub emit_cwd: bool,
    /// Emit the name of everything below this directory, recursively: sorted by path, one per
    /// line, directories suffixed `/`, relative to the directory, `/` separated.
    #[arg(long = "list-dir")]
    pub list_dir: Option<PathBuf>,
    /// Emit this many `x` bytes ahead of the other fragments, for exercising
    /// output larger than the diagnostic truncation limit.
    #[arg(long)]
    pub pad: Option<usize>,
    /// Append a fixed started marker before sleeping.
    #[arg(long, value_name = "FILE")]
    pub append_started: Option<PathBuf>,
    /// Write this process's ID to a file before sleeping, so a test can ask whether the
    /// process is still alive.
    #[arg(long, value_name = "FILE")]
    pub write_pid: Option<PathBuf>,
    /// Copy stdin to a file until EOF.
    #[arg(long, value_name = "FILE")]
    pub capture_stdin: Option<PathBuf>,
    /// Respond to each line of captured stdin with the next string from a
    /// JSON array, then close the stream after the last response.
    #[arg(long, requires = "capture_stdin", value_name = "FILE")]
    pub stdio_replay: Option<PathBuf>,
    /// Sleep this many milliseconds before producing output or checking requirements.
    #[arg(long = "sleep-ms")]
    pub sleep_ms: Option<u64>,
    /// Joins the fragments. Empty by default.
    #[arg(long, default_value = "")]
    pub separator: String,
    /// Terminate the emitted output with a newline.
    #[arg(long)]
    pub newline: bool,
    /// Write this text to stderr.
    #[arg(long = "stderr")]
    pub stderr: Option<String>,
    /// Also write the emitted output to this path, replacing it.
    #[arg(long)]
    pub write: Option<PathBuf>,
    /// Also append the emitted output to this path.
    #[arg(long)]
    pub append: Option<PathBuf>,
    /// Fail unless this path exists; repeatable.
    #[arg(long = "require-file")]
    pub require_file: Vec<PathBuf>,
    /// Fail unless `<path>` holds exactly `<text>`.
    #[arg(long = "require-file-text", num_args = 2, value_names = ["PATH", "TEXT"])]
    pub require_file_text: Vec<String>,
    /// Fail unless the variable is set (`NAME`) or holds a value (`NAME=VALUE`);
    /// repeatable.
    #[arg(long = "require-env")]
    pub require_env: Vec<String>,
    /// Fail unless the two paths hold identical bytes.
    #[arg(long = "files-equal", num_args = 2, value_names = ["LEFT", "RIGHT"])]
    pub files_equal: Option<Vec<PathBuf>>,
}
