//! Shared helpers for the `cli` integration tests.

use assert_cmd::Command;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tempfile::TempDir;

/// The executables the built-in harness descriptors (and the codex and opencode skill-shadow
/// probes) invoke.
pub const HARNESS_CLIS: &[&str] = &["claude", "codex", "opencode", "cline", "agy"];

/// A directory of stand-ins named after every harness CLI, built once per test process. Each is a
/// one-line `#!/bin/sh` trampoline into the binary's hidden `__fixture` subcommand that names the
/// mistake and exits 97. The shell script is the one the project allows: a stand-in has to be an
/// executable file with the CLI's name.
pub fn harness_standins() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        use std::os::unix::fs::PermissionsExt;

        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness-standins-cli");
        fs::create_dir_all(&dir).expect("the stand-in directory should be creatable");
        let exe = env!("CARGO_BIN_EXE_eval-magic");
        for name in HARNESS_CLIS {
            let script = format!(
                "#!/bin/sh\nexec \"{exe}\" __fixture --exit 97 --stderr \"eval-magic test \
                 stand-in: a test reached the real \\`{name}\\` CLI. Stub the harness template, or \
                 put a stub directory first on PATH; see AGENTS.md, \\\"Spawning a child process \
                 from a test\\\".\"\n"
            );
            // Write under a temporary name and rename into place, so a concurrent reader never
            // sees a half-written file.
            let temporary = dir.join(format!(".{name}.{}", std::process::id()));
            fs::write(&temporary, script).expect("a stand-in should be writable");
            fs::set_permissions(&temporary, fs::Permissions::from_mode(0o755)).unwrap();
            fs::rename(&temporary, dir.join(name)).expect("a stand-in should rename into place");
        }
        dir
    })
}

/// `PATH` with the stand-ins first, then whatever the test process inherited.
fn path_with_standins() -> std::ffi::OsString {
    let mut entries = vec![harness_standins().to_path_buf()];
    if let Some(inherited) = std::env::var_os("PATH") {
        entries.extend(std::env::split_paths(&inherited));
    }
    std::env::join_paths(entries).expect("PATH entries should join")
}

/// Build a `Command` for the built `eval-magic` binary.
pub fn skill_eval() -> Command {
    let mut cmd = Command::cargo_bin("eval-magic").expect("binary `eval-magic` should build");
    // A test must never run a real harness CLI (real tokens, the developer's login); see the guard
    // test `skill_eval_puts_a_failing_standin_first_on_path_for_every_harness_cli`.
    cmd.env("PATH", path_with_standins());
    // Disable user-global descriptor discovery so a developer's
    // ~/.config/eval-magic/harnesses never leaks into the tests.
    cmd.env("EVAL_MAGIC_CONFIG_DIR", "");
    // Pin the eval home to the cwd the test runs in. The real default is a
    // per-skill directory under the user's data dir; a test must never write
    // there, and a relative value resolves against the cwd exactly as
    // `--workspace-dir` does. Tests that assert the real default clear this.
    cmd.env("EVAL_MAGIC_WORKSPACE_DIR", ".eval-magic");
    // Never inherit git's repository-local variables (set when the suite runs
    // from a git hook in a linked worktree); fixtures build their own repos.
    for name in eval_magic::core::GIT_ROUTING_ENV_VARS {
        cmd.env_remove(name);
    }
    cmd
}

/// A `git` command for building or inspecting fixture repositories, immune to
/// inherited repository-routing variables.
pub fn git_command() -> std::process::Command {
    let mut command = std::process::Command::new("git");
    eval_magic::core::clear_git_environment(&mut command);
    command
}

/// The canonical spelling the CLI resolves paths to.
///
/// Fixtures built on an alias of the same directory will not match paths the
/// CLI emits. This matters on macOS, where `/var` resolves to `/private/var`.
pub fn resolved(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap()
}

/// A temp root already in the spelling [`resolved`] describes.
pub fn canonical_root() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let root = resolved(tmp.path());
    (tmp, root)
}

/// Give a test-authored eval config the mandatory local codebase when its
/// subject is a later pipeline stage rather than environment provisioning.
pub fn with_default_codebase(evals: &Value) -> Value {
    let mut evals = evals.clone();
    if evals.get("codebase").is_none() {
        evals["codebase"] = json!({ "path": "." });
    }
    evals
}
