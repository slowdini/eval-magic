//! Shared fixtures and helpers for the `run` integration tests.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use assert_cmd::Command;
use serde_json::{Value, json};

pub const STAGED_MANIFEST: &str = ".skills-manifest.json";
pub const DEFAULT_EVALS: &str = r#"{ "skill_name": "mr-review", "evals": [ { "id": "e1", "prompt": "review this MR", "expected_output": "a review" } ] }"#;
pub const RUNNER_READY_NO_RESUME_DESCRIPTOR: &str = r#"label = "cool-custom-harness"

[dispatch]
exec_template = "cool-cli run --cd <eval-root>{model_arg} <dispatch_prompt_path> > <outputs_dir>/cool-events.jsonl"

[tools]
write = ["file_change"]
shell = ["command_execution"]

[transcript]
events_filename = "cool-events.jsonl"
parser = "codex-items"
"#;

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

        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness-standins-run");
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

pub fn skill_eval() -> Command {
    let mut cmd = Command::cargo_bin("eval-magic").expect("binary `eval-magic` should build");
    // A test must never run a real harness CLI (real tokens, the developer's login); see the guard
    // test `dispatch_without_a_stub_reaches_the_harness_standin_not_the_real_cli`.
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

/// Build `<root>/skill-dir/mr-review/{SKILL.md,evals/evals.json}` and a `work`
/// cwd; returns `(skill_dir, cwd)`.
pub fn setup(root: &Path, evals_json: &str) -> (PathBuf, PathBuf) {
    setup_inner(root, evals_json, true)
}

/// Write an authored config byte-for-byte for tests that exercise invalid
/// configuration before any environment can be built.
pub fn setup_raw(root: &Path, evals_json: &str) -> (PathBuf, PathBuf) {
    setup_inner(root, evals_json, false)
}

fn setup_inner(root: &Path, evals_json: &str, add_default_codebase: bool) -> (PathBuf, PathBuf) {
    let skill_dir = root.join("skill-dir");
    let skill_sub = skill_dir.join("mr-review");
    fs::create_dir_all(skill_sub.join("evals")).unwrap();
    fs::write(
        skill_sub.join("SKILL.md"),
        "---\nname: mr-review\ndescription: review merge requests\n---\n\nbody\n",
    )
    .unwrap();
    let rendered = if add_default_codebase {
        let codebase = root.join("codebase");
        fs::create_dir_all(&codebase).unwrap();
        fs::write(codebase.join("README.md"), "# Test codebase\n").unwrap();
        let mut config: Value = serde_json::from_str(evals_json).unwrap();
        if config.get("codebase").is_none() {
            config["codebase"] = json!({ "path": codebase.to_string_lossy() });
        }
        serde_json::to_string_pretty(&config).unwrap()
    } else {
        evals_json.to_string()
    };
    fs::write(skill_sub.join("evals").join("evals.json"), rendered).unwrap();
    let cwd = root.join("work");
    fs::create_dir_all(&cwd).unwrap();
    (skill_dir, cwd)
}

pub fn iteration_dir(cwd: &Path) -> PathBuf {
    cwd.join(".eval-magic")
        .join("mr-review")
        .join("iteration-1")
}

/// A per-`(group, condition)` env dir — the cwd each `claude -p`/`codex exec`
/// subprocess runs from. Its name carries the condition's opaque blind key, not the
/// condition name, and the library builds it. Each holds only that condition's skill
/// (or none, for the control arm) and its eval's overlays. Staging, overlays, and the
/// guard marker all land under here, in the workspace's `.envs/<scope>/` directory;
/// `RUNBOOK.md` lives in `iteration_dir`, which does not contain it.
pub fn cli_env_dir(cwd: &Path, group: &str, condition: &str) -> PathBuf {
    eval_magic::core::layout::env_dir(&iteration_dir(cwd), group, condition, None)
}

/// `cli_env_dir` for run `run` (1-based) of a multi-run task.
pub fn cli_env_dir_for_run(cwd: &Path, group: &str, condition: &str, run: u32) -> PathBuf {
    eval_magic::core::layout::env_dir(&iteration_dir(cwd), group, condition, Some(run))
}

/// The last path component of `cli_env_dir`.
pub fn cli_env_name(cwd: &Path, group: &str, condition: &str) -> String {
    cli_env_dir(cwd, group, condition)
        .file_name()
        .expect("an env dir has a name")
        .to_string_lossy()
        .into_owned()
}

/// Prefix of every generated staged-skill slug (mirrors `STAGED_SKILL_PREFIX` in the library,
/// which this crate cannot reach: `cli::run` is private).
pub const STAGED_SLUG_PREFIX: &str = "slow-powers-eval-";

/// The identifier the runner stages `skill` under for `condition` in `iteration-1` on `harness`
/// (`claude-code`, `codex`, `cline`, `opencode` or `antigravity`), for example
/// `slow-powers-eval-1-c9b2e7d41__mr-review`. It calls the library, so the harness's slug
/// template and the condition's blind key are followed, not copied.
pub fn cli_staged_slug(cwd: &Path, harness: &str, condition: &str, skill: &str) -> String {
    let harness = eval_magic::core::Harness::resolve(harness).unwrap();
    eval_magic::adapters::adapter_for(harness).staged_slug(
        STAGED_SLUG_PREFIX,
        1,
        &eval_magic::core::layout::blind_key(&iteration_dir(cwd), condition),
        skill,
    )
}

/// Staged skill names under the default single-group `with_skill` env's harness
/// skills dir, excluding the staging manifest, sorted.
pub fn env_staged_entries(cwd: &Path) -> Vec<String> {
    staged_entries(&cli_env_dir(cwd, "g1", "with_skill").join(".claude/skills"))
}

/// A local path as the artifacts spell it: forward slashes on every host, since
/// generated artifacts are a wire format shared across platforms. Mirrors
/// `eval_magic::core::fs::artifact_path` for the integration tests, which build
/// their expectations with `Path::join`.
pub fn wire_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// A `__fixture` invocation as a `command_check` command line.
///
/// The grader hands the string to the POSIX shell's `-c`. Double-quoting the program path and
/// arguments preserves spaces and literal fixture values.
pub fn fixture(args: &[&str]) -> String {
    let mut command = format!("\"{}\" __fixture", env!("CARGO_BIN_EXE_eval-magic"));
    for arg in args {
        command.push_str(&format!(" \"{arg}\""));
    }
    command
}

/// A judge command that records where it ran and what it found there before it answers: its
/// working directory and the listing of that directory go to `cwd.txt` and `files.txt` in the
/// judge's capture directory, then `verdict` goes to `verdict.json` in the working directory. The
/// trailing `:` names the two paths a role template must reference besides `<outputs_dir>`; the
/// builtin ignores the words it expands to.
pub fn probing_judge_command(verdict: &str) -> String {
    format!(
        "{} && {} && {} && : <eval-root> <dispatch_prompt_path>",
        fixture(&["--emit-cwd", "--write", "<outputs_dir>/cwd.txt"]),
        fixture(&["--list-dir", ".", "--write", "<outputs_dir>/files.txt"]),
        fixture(&["--text", verdict, "--write", "verdict.json"]),
    )
}

/// What a judge's working directory holds before the judge writes anything, for the cell at
/// `cell`, sorted: the bundle, the judge-facing run record, the diff metrics and each patch they
/// name, the plan of a plan-mode run (those the cell has), and the copy of the prompt.
pub fn judge_directory_files(cell: &Path) -> Vec<String> {
    let mut names = vec![
        "judge-evidence.md".to_string(),
        "judge-run.json".to_string(),
        "diff-scope.json".to_string(),
    ];
    let scope = cell.join("diff-scope.json");
    if scope.is_file() {
        for diff in read_json(&scope)["diffs"].as_array().unwrap() {
            names.push(diff["patch"]["path"].as_str().unwrap().to_string());
        }
    } else {
        names.push("diff.patch".to_string());
    }
    names.push("plan.md".to_string());
    names.retain(|name| cell.join(name).exists());
    names.push("prompt.txt".to_string());
    names.sort();
    names.dedup();
    names
}

/// Swap the dispatch `exec_template` in the frozen `dispatch.json` a run wrote.
/// Every other field of the envelope, `agent_env` included, stays as recorded.
pub fn set_dispatch_exec_template(cwd: &Path, template: &str) {
    set_dispatch_field(cwd, "exec_template", template);
}

/// Swap one field of the frozen descriptor's `[dispatch]` table in `dispatch.json`.
pub fn set_dispatch_field(cwd: &Path, field: &str, value: &str) {
    edit_dispatch_table(cwd, |table| {
        table.insert(field.to_string(), json!(value));
    });
}

/// Drop one field of the frozen descriptor's `[dispatch]` table in `dispatch.json`, so a
/// role falls back to `exec_template` even when the built-in descriptor declares its own.
pub fn remove_dispatch_field(cwd: &Path, field: &str) {
    edit_dispatch_table(cwd, |table| {
        table.remove(field);
    });
}

fn edit_dispatch_table(cwd: &Path, edit: impl FnOnce(&mut serde_json::Map<String, Value>)) {
    let path = iteration_dir(cwd).join("dispatch.json");
    let mut dispatch = read_json(&path);
    edit(
        dispatch["harness_descriptor"]["dispatch"]
            .as_object_mut()
            .unwrap(),
    );
    fs::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&dispatch).unwrap()),
    )
    .unwrap();
}

/// Mirrors `eval_magic::core::fs::real_path`, which the CLI applies to its own
/// roots. A test that compares a path the CLI emitted against one it built from
/// `TempDir` has to resolve its side the same way. On macOS, for example, temp
/// directories under `/var` resolve to `/private/var/...`.
pub fn resolved(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap()
}

/// The ref a task environment carries at the state the agent started from.
/// Mirrors `eval_magic::core::BASELINE_REF` for the integration tests, which
/// observe the environment through git rather than through the library.
pub const BASELINE_REF: &str = "refs/eval-magic/baseline";

/// Ask git about a task environment, as an operator inspecting one would.
/// Panics with git's own diagnostic, so a broken environment names itself.
pub fn git_stdout(root: &Path, args: &[&str]) -> String {
    let output = git_command()
        .args(args)
        .current_dir(root)
        .output()
        .unwrap_or_else(|error| panic!("git {} could not start: {error}", args.join(" ")));
    assert!(
        output.status.success(),
        "git {} failed in {}: {}",
        args.join(" "),
        root.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

pub fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

pub fn resolve_task_path(cwd: &Path, value: &Value) -> PathBuf {
    let path = PathBuf::from(value.as_str().expect("dispatch path is a string"));
    if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    }
}

/// Write the runner-owned one-shot completion artifact for a dispatch task.
pub fn write_task_completion(cwd: &Path, task: &Value) {
    let path = resolve_task_path(cwd, &task["conversation_path"]);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        serde_json::to_string_pretty(&serde_json::json!({
            "status": "completed",
            "delivered_followups": 0,
            "events": [{
                "type": "user_message",
                "ordinal": 0,
                "round": 1,
                "text": task["user_prompt"]
            }]
        }))
        .unwrap(),
    )
    .unwrap();
}

/// Write one canonical turn-1 transcript and its matching completion artifact.
pub fn write_task_transcript(cwd: &Path, task: &Value, filename: &str, contents: &str) {
    let outputs = resolve_task_path(cwd, &task["outputs_dir"]);
    let turn = outputs.join("turn-1");
    fs::create_dir_all(&turn).unwrap();
    fs::write(turn.join(filename), contents).unwrap();
    write_task_completion(cwd, task);
}

/// Minimal Claude transcript for integration tests whose subject is a later
/// pipeline stage rather than transcript parsing.
pub fn write_default_task_result(cwd: &Path, task: &Value, final_text: &str) {
    write_task_transcript(
        cwd,
        task,
        "claude-events.jsonl",
        &format!(
            "{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":{},\"duration_ms\":1,\"usage\":{{\"input_tokens\":1,\"output_tokens\":1}}}}\n",
            serde_json::to_string(final_text).unwrap()
        ),
    );
}

/// Every path under `root`, directories included. For asserting that
/// something is absent from an artifact tree, where a targeted `exists()` check
/// would only cover the one place it was expected.
pub fn walk_paths(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(root) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walk_paths(&path));
        }
        found.push(path);
    }
    found
}

/// Every file under `root` whose relative path or contents contain one of `needles`,
/// as `"<relative path>: <needle>"`, sorted. Walks with `fs::read_dir`, never follows a
/// symlink (use `symlink_metadata`), and skips every directory named `objects` that is a
/// direct child of a directory named `.git`. Reads files with `fs::read` and matches on
/// `String::from_utf8_lossy`. Never shells out to `grep`.
///
/// A leak can hide in any file, dotfiles and `.git/` included, and a shell `grep` may skip
/// dot-directories.
pub fn files_naming(root: &Path, needles: &[&str]) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, needles: &[&str], found: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                let is_git_objects = path.file_name().is_some_and(|name| name == "objects")
                    && dir.file_name().is_some_and(|name| name == ".git");
                if !is_git_objects {
                    walk(root, &path, needles, found);
                }
            } else if metadata.is_file() {
                let relative = wire_path(path.strip_prefix(root).unwrap());
                let contents = fs::read(&path)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .unwrap_or_default();
                for needle in needles {
                    if relative.contains(needle) || contents.contains(needle) {
                        found.push(format!("{relative}: {needle}"));
                    }
                }
            }
        }
    }

    let mut found = Vec::new();
    walk(root, root, needles, &mut found);
    found.sort();
    found
}

pub fn read_str(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

/// Names directly under `.claude/skills` (or `.agents/skills`), excluding
/// dotfiles (the staging manifest and the guard marker), sorted.
pub fn staged_entries(skills_dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(skills_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort();
    names
}
