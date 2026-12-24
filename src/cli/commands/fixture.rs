//! The hidden `__fixture` subcommand: a predictable child process for the test
//! suite to spawn.
//!
//! Tests that exercise `command_check` grading need a program that exits with a
//! chosen status, emits chosen bytes, or writes a chosen file. Reaching for
//! external utilities such as `true`, `printf`, or `sleep` would make their
//! platform-specific output and availability part of the test. The fixture
//! keeps those effects predictable. It can also report where it ran and which
//! files sit under a directory, so a test can see what a runner handed a child
//! process without a shell script.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process;

use anyhow::Context;

use crate::cli::args::FixtureArgs;

/// Run the fixture and leave the process with its exit code. Streams are
/// flushed explicitly: `process::exit` does not run destructors, so buffered
/// output would otherwise be dropped.
pub(crate) fn run_fixture(args: FixtureArgs) -> anyhow::Result<()> {
    let mut out = io::stdout();
    let mut err = io::stderr();
    let code = execute_fixture(&args, &mut out, &mut err)?;
    out.flush()?;
    err.flush()?;
    process::exit(code)
}

/// Perform the fixture's effects against `out`/`err`, returning the exit code.
/// Split from [`run_fixture`] so tests can drive it with in-memory buffers.
fn execute_fixture(
    args: &FixtureArgs,
    out: &mut impl Write,
    err: &mut impl Write,
) -> anyhow::Result<i32> {
    if let Some(path) = &args.append_started {
        write_to(path, "started\n", true)?;
    }
    if let Some(path) = &args.write_pid {
        write_to(path, &process::id().to_string(), false)?;
    }
    if let Some(path) = &args.capture_stdin {
        let mut file = fs::File::create(path)
            .with_context(|| format!("creating stdin capture {}", path.display()))?;
        if let Some(script) = &args.stdio_replay {
            let responses: Vec<String> = serde_json::from_slice(&fs::read(script)?)?;
            let mut lines = io::stdin().lock().lines();
            for response in responses {
                let line = lines.next().context("expected another line of stdin")??;
                writeln!(file, "{line}")?;
                out.write_all(response.as_bytes())?;
                out.flush()?;
            }
        } else {
            io::copy(&mut io::stdin().lock(), &mut file)
                .with_context(|| format!("capturing stdin to {}", path.display()))?;
        }
    }
    if let Some(millis) = args.sleep_ms {
        std::thread::sleep(std::time::Duration::from_millis(millis));
    }
    let satisfied = requirements_met(args)?;
    let emitted = emitted_output(args)?;

    out.write_all(emitted.as_bytes())?;
    if let Some(text) = &args.stderr {
        err.write_all(text.as_bytes())?;
    }
    if let Some(path) = &args.write {
        write_to(path, &emitted, false)?;
    }
    if let Some(path) = &args.append {
        write_to(path, &emitted, true)?;
    }

    Ok(if satisfied { args.exit } else { 1 })
}

/// The single output string: `--pad`, then each `--text`, then each
/// `--echo-env`, then `--emit-cwd`, then the `--list-dir` listing, joined by
/// `--separator`. No site needs the fragment kinds interleaved, so a fixed order
/// keeps the result independent of argv order — which `clap` does not preserve
/// across distinct flags.
fn emitted_output(args: &FixtureArgs) -> anyhow::Result<String> {
    let mut fragments = Vec::new();
    if let Some(count) = args.pad {
        fragments.push("x".repeat(count));
    }
    fragments.extend(args.text.iter().cloned());
    fragments.extend(args.echo_env.iter().map(|name| {
        std::env::var(name).unwrap_or_else(|_| args.default.clone().unwrap_or_default())
    }));
    if args.emit_cwd {
        fragments.push(
            std::env::current_dir()
                .context("reading the current directory")?
                .to_string_lossy()
                .into_owned(),
        );
    }
    if let Some(dir) = &args.list_dir {
        fragments.push(list_dir(dir)?);
    }
    let mut emitted = fragments.join(&args.separator);
    if args.newline {
        emitted.push('\n');
    }
    Ok(emitted)
}

/// The names of everything below `dir`, recursively, one per line: sorted by path, relative to
/// `dir`, `/` separated, a directory suffixed `/`. An empty directory lists as the empty string.
fn list_dir(dir: &Path) -> anyhow::Result<String> {
    fn walk(root: &Path, relative: &Path, found: &mut Vec<(PathBuf, bool)>) -> anyhow::Result<()> {
        let current = root.join(relative);
        for entry in
            fs::read_dir(&current).with_context(|| format!("listing {}", current.display()))?
        {
            let entry = entry?;
            let path = relative.join(entry.file_name());
            let is_dir = entry.file_type()?.is_dir();
            found.push((path.clone(), is_dir));
            if is_dir {
                walk(root, &path, found)?;
            }
        }
        Ok(())
    }

    let mut found = Vec::new();
    walk(dir, Path::new(""), &mut found)?;
    found.sort();
    let names: Vec<String> = found
        .iter()
        .map(|(path, is_dir)| {
            let parts: Vec<_> = path.iter().map(|part| part.to_string_lossy()).collect();
            let name = parts.join("/");
            if *is_dir { format!("{name}/") } else { name }
        })
        .collect();
    Ok(names.join("\n"))
}

/// Whether every `--require-*` check holds. Errors are reserved for the fixture
/// being unusable (an unreadable path, a malformed flag pairing); an unmet
/// requirement is an ordinary `false`, because that is the behavior under test.
fn requirements_met(args: &FixtureArgs) -> anyhow::Result<bool> {
    for path in &args.require_file {
        if !path.is_file() {
            return Ok(false);
        }
    }
    for pair in args.require_file_text.chunks(2) {
        let [path, expected] = pair else {
            anyhow::bail!("--require-file-text takes <path> <text>");
        };
        match fs::read_to_string(path) {
            Ok(actual) if &actual == expected => {}
            _ => return Ok(false),
        }
    }
    for spec in &args.require_env {
        let met = match spec.split_once('=') {
            Some((name, expected)) => std::env::var(name).is_ok_and(|value| value == expected),
            None => std::env::var(spec).is_ok_and(|value| !value.is_empty()),
        };
        if !met {
            return Ok(false);
        }
    }
    if let Some(paths) = &args.files_equal {
        let [left, right] = paths.as_slice() else {
            anyhow::bail!("--files-equal takes <left> <right>");
        };
        match (fs::read(left), fs::read(right)) {
            (Ok(left), Ok(right)) if left == right => {}
            _ => return Ok(false),
        }
    }
    Ok(true)
}

/// Write `contents` to `path`, creating missing parents so a fixture can target
/// a directory the test has not made yet.
fn write_to(path: &Path, contents: &str, append: bool) -> anyhow::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating fixture output dir {}", parent.display()))?;
    }
    OpenOptions::new()
        .write(true)
        .create(true)
        .append(append)
        .truncate(!append)
        .open(path)
        .and_then(|mut file| file.write_all(contents.as_bytes()))
        .with_context(|| format!("writing fixture output {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn args() -> FixtureArgs {
        FixtureArgs::default()
    }

    /// Runs the fixture against in-memory streams and returns
    /// `(exit_code, stdout, stderr)`.
    fn run(args: &FixtureArgs) -> (i32, String, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute_fixture(args, &mut out, &mut err).unwrap();
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    /// `--sleep-ms` delays the fixture before it does anything else, which is
    /// what lets a dispatch-timeout test overrun a deadline without depending
    /// on an external `sleep` binary.
    #[test]
    fn sleep_ms_delays_the_fixture_before_it_emits() {
        let started = std::time::Instant::now();
        let (code, out, _) = run(&FixtureArgs {
            sleep_ms: Some(120),
            text: vec!["done".into()],
            ..args()
        });
        assert_eq!((code, out.as_str()), (0, "done"));
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(120),
            "expected the fixture to sleep at least 120ms, took {:?}",
            started.elapsed()
        );
    }

    /// The ID a termination test polls is the fixture's own, not its shell's.
    #[test]
    fn write_pid_records_the_fixture_process() {
        let tmp = tempfile::TempDir::new().unwrap();
        let target = tmp.path().join("fixture.pid");
        run(&FixtureArgs {
            write_pid: Some(target.clone()),
            ..args()
        });
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            std::process::id().to_string()
        );
    }

    #[test]
    fn emits_nothing_and_exits_zero_by_default() {
        assert_eq!(run(&args()), (0, String::new(), String::new()));
    }

    #[test]
    fn exit_code_is_reported_when_every_requirement_holds() {
        let (code, _, _) = run(&FixtureArgs { exit: 3, ..args() });
        assert_eq!(code, 3);
    }

    #[test]
    fn text_and_stderr_fragments_reach_their_own_streams() {
        let (code, out, err) = run(&FixtureArgs {
            text: vec!["hello world".into()],
            stderr: Some("diagnostic".into()),
            ..args()
        });
        assert_eq!(
            (code, out, err),
            (0, "hello world".into(), "diagnostic".into())
        );
    }

    /// No trailing newline unless asked: `command-runs.txt` is compared byte for
    /// byte against `"x"`, so an implicit newline would break it.
    #[test]
    fn fragments_are_joined_by_the_separator_and_newline_is_opt_in() {
        let (_, out, _) = run(&FixtureArgs {
            echo_env: vec!["EVAL_MAGIC_UNSET_A".into(), "EVAL_MAGIC_UNSET_B".into()],
            default: Some("v".into()),
            separator: "|".into(),
            ..args()
        });
        assert_eq!(out, "v|v");

        let (_, terminated, _) = run(&FixtureArgs {
            text: vec!["x".into()],
            newline: true,
            ..args()
        });
        assert_eq!(terminated, "x\n");
    }

    #[test]
    fn pad_emits_its_byte_count_ahead_of_the_other_fragments() {
        let (_, out, _) = run(&FixtureArgs {
            pad: Some(3000),
            text: vec!["TAIL".into()],
            ..args()
        });
        assert_eq!(out.len(), 3004);
        assert!(out.ends_with("TAIL"));
        assert!(out.starts_with("xxx"));
    }

    #[test]
    fn echo_env_reads_the_real_environment_and_falls_back_to_the_default() {
        let path = std::env::var("PATH").unwrap();
        let (_, present, _) = run(&FixtureArgs {
            echo_env: vec!["PATH".into()],
            ..args()
        });
        assert_eq!(present, path);

        let (_, absent, _) = run(&FixtureArgs {
            echo_env: vec!["EVAL_MAGIC_DEFINITELY_UNSET".into()],
            default: Some("unset".into()),
            ..args()
        });
        assert_eq!(absent, "unset");
    }

    /// The listing a judge-directory test compares to its expected file set: nested names carry
    /// their parent directory, directories end in `/`, and the order is by path.
    #[test]
    fn list_dir_emits_sorted_relative_names_with_directories_marked() {
        let tmp = tempfile::TempDir::new().unwrap();
        fs::write(tmp.path().join("b.txt"), "b").unwrap();
        fs::write(tmp.path().join("a.txt"), "a").unwrap();
        fs::create_dir_all(tmp.path().join("sub/inner")).unwrap();
        fs::write(tmp.path().join("sub/inner/deep.txt"), "deep").unwrap();
        fs::write(tmp.path().join("sub/z.txt"), "z").unwrap();

        let (code, out, _) = run(&FixtureArgs {
            list_dir: Some(tmp.path().to_path_buf()),
            ..args()
        });

        assert_eq!(code, 0);
        assert_eq!(
            out,
            "a.txt\nb.txt\nsub/\nsub/inner/\nsub/inner/deep.txt\nsub/z.txt"
        );
    }

    #[test]
    fn list_dir_emits_nothing_for_an_empty_directory() {
        let tmp = tempfile::TempDir::new().unwrap();

        let (code, out, _) = run(&FixtureArgs {
            list_dir: Some(tmp.path().to_path_buf()),
            ..args()
        });

        assert_eq!((code, out.as_str()), (0, ""));
    }

    #[test]
    fn emit_cwd_emits_the_current_directory() {
        let (code, out, _) = run(&FixtureArgs {
            emit_cwd: true,
            ..args()
        });

        assert_eq!(code, 0);
        assert_eq!(
            out,
            std::env::current_dir().unwrap().to_string_lossy().as_ref()
        );
    }

    #[test]
    fn write_replaces_and_append_extends_the_target_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let target = tmp.path().join("nested").join("out.txt");

        run(&FixtureArgs {
            text: vec!["first".into()],
            write: Some(target.clone()),
            ..args()
        });
        assert_eq!(fs::read_to_string(&target).unwrap(), "first");

        run(&FixtureArgs {
            text: vec!["second".into()],
            write: Some(target.clone()),
            ..args()
        });
        assert_eq!(fs::read_to_string(&target).unwrap(), "second");

        run(&FixtureArgs {
            text: vec!["x".into()],
            append: Some(target.clone()),
            ..args()
        });
        run(&FixtureArgs {
            text: vec!["x".into()],
            append: Some(target.clone()),
            ..args()
        });
        assert_eq!(fs::read_to_string(&target).unwrap(), "secondxx");
    }

    #[test]
    fn require_env_checks_presence_for_a_bare_name_and_equality_for_a_pair() {
        let path = std::env::var("PATH").unwrap();
        for (spec, expected) in [
            ("PATH".to_string(), 0),
            ("EVAL_MAGIC_DEFINITELY_UNSET".to_string(), 1),
            (format!("PATH={path}"), 0),
            ("PATH=not-the-real-path".to_string(), 1),
        ] {
            let (code, _, _) = run(&FixtureArgs {
                require_env: vec![spec.clone()],
                ..args()
            });
            assert_eq!(code, expected, "{spec}");
        }
    }

    #[test]
    fn require_file_checks_existence() {
        let tmp = tempfile::TempDir::new().unwrap();
        let present = tmp.path().join("present.txt");
        fs::write(&present, "body").unwrap();

        let (ok, _, _) = run(&FixtureArgs {
            require_file: vec![present],
            ..args()
        });
        assert_eq!(ok, 0);

        let (missing, _, _) = run(&FixtureArgs {
            require_file: vec![tmp.path().join("absent.txt")],
            ..args()
        });
        assert_eq!(missing, 1);
    }

    #[test]
    fn require_file_text_compares_contents_to_a_literal() {
        let tmp = tempfile::TempDir::new().unwrap();
        let state = tmp.path().join("state.txt");
        fs::write(&state, "ready").unwrap();

        let (ok, _, _) = run(&FixtureArgs {
            require_file_text: vec![state.to_string_lossy().into_owned(), "ready".into()],
            ..args()
        });
        assert_eq!(ok, 0);

        let (mismatch, _, _) = run(&FixtureArgs {
            require_file_text: vec![state.to_string_lossy().into_owned(), "waiting".into()],
            ..args()
        });
        assert_eq!(mismatch, 1);
    }

    #[test]
    fn files_equal_compares_two_files_byte_for_byte() {
        let tmp = tempfile::TempDir::new().unwrap();
        let answer = tmp.path().join("answer.txt");
        let expected = tmp.path().join("expected.txt");
        fs::write(&answer, "same").unwrap();
        fs::write(&expected, "same").unwrap();

        let (matching, _, _) = run(&FixtureArgs {
            files_equal: Some(vec![answer.clone(), expected.clone()]),
            ..args()
        });
        assert_eq!(matching, 0);

        fs::write(&expected, "different").unwrap();
        let (differing, _, _) = run(&FixtureArgs {
            files_equal: Some(vec![answer, expected]),
            ..args()
        });
        assert_eq!(differing, 1);
    }

    /// A failed requirement must not suppress the effects: the matrix suite
    /// reads `matrix-runs.txt` to prove every cell ran, including the cells that
    /// are expected to fail.
    #[test]
    fn a_failed_requirement_still_performs_the_effects() {
        let tmp = tempfile::TempDir::new().unwrap();
        let log = tmp.path().join("matrix-runs.txt");

        let (code, out, _) = run(&FixtureArgs {
            text: vec!["ran".into()],
            newline: true,
            append: Some(log.clone()),
            require_env: vec!["EVAL_MAGIC_DEFINITELY_UNSET".into()],
            exit: 0,
            ..args()
        });

        assert_eq!(code, 1);
        assert_eq!(out, "ran\n");
        assert_eq!(fs::read_to_string(&log).unwrap(), "ran\n");
    }

    /// A failed requirement outranks an explicit `--exit 0`, so a cell cannot
    /// report success while its precondition is unmet.
    #[test]
    fn a_failed_requirement_overrides_the_requested_exit_code() {
        let (code, _, _) = run(&FixtureArgs {
            exit: 0,
            require_env: vec!["EVAL_MAGIC_DEFINITELY_UNSET=value".into()],
            ..args()
        });
        assert_eq!(code, 1);
    }
}
