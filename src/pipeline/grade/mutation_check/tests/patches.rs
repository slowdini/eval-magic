//! Patch mutants and references, applied and reversed by real `git apply`.
//!
//! A patch is a claim about what Git does with a diff, so these cases drive the real thing: a
//! stubbed Git would only restate this module's own assumptions.

use super::*;
use crate::core::IsolatedGit;
use std::os::unix::fs::PermissionsExt;

/// The seven lines the environment and `expected.txt` start from.
const GOOD: &str = "a\nb\nc\ngood\ne\nf\ng\n";

/// A one-hunk patch that turns line four from `good` into `bad`. Each context line starts with
/// one space, and the last line ends with a newline.
const GOOD_TO_BAD: &str = concat!(
    "--- a/src/lib.txt\n",
    "+++ b/src/lib.txt\n",
    "@@ -1,7 +1,7 @@\n",
    " a\n",
    " b\n",
    " c\n",
    "-good\n",
    "+bad\n",
    " e\n",
    " f\n",
    " g\n",
);

/// A file's bytes and permission bits.
type Entry = (Vec<u8>, u32);

/// Run git in `root`, failing the test with git's own diagnostic.
fn git(isolated: &IsolatedGit, root: &Path, args: &[&str]) -> String {
    let output = isolated.run(root, args, &[]);
    assert_eq!(
        output.status,
        Some(0),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn init_repository(isolated: &IsolatedGit, root: &Path) {
    let template = isolated.template_dir().to_string_lossy().into_owned();
    git(
        isolated,
        root,
        &[
            "init",
            "--quiet",
            "--initial-branch",
            "work",
            "--template",
            &template,
            ".",
        ],
    );
}

fn write_file(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

/// A task whose environment is a Git repository holding `src/lib.txt` and `expected.txt`, both
/// [`GOOD`], with the patch of [`GOOD_TO_BAD`] at `evals/patches/bad.patch`.
fn patch_world(root: &Path) -> World {
    let world = world(root);
    write_file(&world.lib(), GOOD);
    write_file(&world.eval_root.join("expected.txt"), GOOD);
    write_file(&world.evals_dir.join("patches/bad.patch"), GOOD_TO_BAD);
    write_file(&world.evals_dir.join("reference/good.txt"), GOOD);
    init_repository(&IsolatedGit::new().unwrap(), &world.eval_root);
    world
}

/// Exits 0 only while `src/lib.txt` and `expected.txt` are identical.
fn unchanged_suite() -> String {
    fixture(&["--files-equal", "src/lib.txt", "expected.txt"])
}

/// A command that records that it ran.
fn marker_command() -> String {
    fixture(&["--text", "x", "--append", "marker.txt"])
}

fn patch(path: &str) -> MutationChange {
    MutationChange::Patch {
        patch: path.to_string(),
    }
}

fn patch_check(command: &str, path: &str) -> AssertionMutationCheck {
    AssertionMutationCheck {
        mutant: patch(path),
        ..mutant_check(command)
    }
}

/// The patch Git writes for what `edit` does to a repository holding `files`, so create, delete,
/// rename and mode patches are never written by hand.
fn make_patch(files: &[(&str, &str)], edit: impl FnOnce(&Path)) -> String {
    let scratch = tempfile::TempDir::new().unwrap();
    let isolated = IsolatedGit::new().unwrap();
    init_repository(&isolated, scratch.path());
    for (name, text) in files {
        write_file(&scratch.path().join(name), text);
    }
    for (name, value) in [("user.name", "t"), ("user.email", "t@t")] {
        git(
            &isolated,
            scratch.path(),
            &["config", "--local", name, value],
        );
    }
    git(&isolated, scratch.path(), &["add", "--all"]);
    git(
        &isolated,
        scratch.path(),
        &[
            "commit",
            "--quiet",
            "--no-gpg-sign",
            "--no-verify",
            "-m",
            "base",
        ],
    );
    edit(scratch.path());
    git(&isolated, scratch.path(), &["add", "--all"]);
    git(
        &isolated,
        scratch.path(),
        &["diff", "--cached", "-M", "--binary"],
    )
}

/// Every file under `root` except `.git`, with its bytes and permission bits.
fn tree(root: &Path) -> BTreeMap<PathBuf, Entry> {
    fn walk(root: &Path, dir: &Path, found: &mut BTreeMap<PathBuf, Entry>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            if relative == Path::new(".git") {
                continue;
            }
            let metadata = fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                walk(root, &path, found);
            } else if metadata.is_file() {
                let mode = metadata.permissions().mode() & 0o777;
                found.insert(relative, (fs::read(&path).unwrap(), mode));
            } else {
                found.insert(relative, (Vec::new(), 0o120_000));
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(root, root, &mut found);
    found
}

fn verdict(world: &World, check: &AssertionMutationCheck) -> MutationVerdict {
    execute_mutation_check(
        check,
        &world.evals_dir,
        &world.eval_root,
        &world.outputs(),
        None,
    )
    .unwrap()
}

fn error(world: &World, check: &AssertionMutationCheck) -> String {
    execute_mutation_check(
        check,
        &world.evals_dir,
        &world.eval_root,
        &world.outputs(),
        None,
    )
    .unwrap_err()
    .to_string()
}

#[test]
fn a_patch_mutant_that_fails_the_suite_is_killed_and_the_tree_is_restored() {
    let root = tempfile::TempDir::new().unwrap();
    let world = patch_world(root.path());
    let before = tree(&world.eval_root);

    let verdict = verdict(
        &world,
        &patch_check(&unchanged_suite(), "patches/bad.patch"),
    );

    assert!(verdict.passed, "{}", verdict.evidence);
    assert_eq!(verdict.unverifiable, None);
    assert_eq!(
        verdict.evidence,
        "mutant killed: the command exited 1 with the mutant applied"
    );
    assert_eq!(tree(&world.eval_root), before);
}

#[test]
fn a_patch_mutant_the_suite_does_not_notice_survives() {
    let root = tempfile::TempDir::new().unwrap();
    let world = patch_world(root.path());
    let before = tree(&world.eval_root);

    let verdict = verdict(
        &world,
        &patch_check(&fixture(&["--exit", "0"]), "patches/bad.patch"),
    );

    assert!(!verdict.passed);
    assert_eq!(verdict.unverifiable, None);
    assert_eq!(
        verdict.evidence,
        "mutant survived: the command exited 0 with the mutant applied"
    );
    assert_eq!(tree(&world.eval_root), before);
}

#[test]
fn a_reference_may_be_a_replace_while_the_mutant_is_a_patch() {
    let root = tempfile::TempDir::new().unwrap();
    let world = patch_world(root.path());
    let mut check = patch_check(&unchanged_suite(), "patches/bad.patch");
    check.reference = Some(replace(&[("src/lib.txt", "reference/good.txt")]));

    let verdict = verdict(&world, &check);

    assert!(verdict.passed, "{}", verdict.evidence);
    assert_eq!(verdict.reference.unwrap().exit_code, Some(0));
    assert_eq!(verdict.mutant.unwrap().exit_code, Some(1));
}

#[test]
fn a_patch_that_does_not_apply_is_could_not_run_with_gits_own_first_line() {
    let root = tempfile::TempDir::new().unwrap();
    let world = patch_world(root.path());
    write_file(&world.lib(), "a\nb\nc\nedited\ne\nf\ng\n");
    let before = tree(&world.eval_root);

    let verdict = verdict(&world, &patch_check(&marker_command(), "patches/bad.patch"));

    assert!(!verdict.passed);
    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert!(
        verdict
            .evidence
            .starts_with("mutant does not apply: error:"),
        "{}",
        verdict.evidence
    );
    assert!(
        verdict.evidence.contains("src/lib.txt"),
        "{}",
        verdict.evidence
    );
    assert!(verdict.mutant.is_none());
    assert!(!world.eval_root.join("marker.txt").exists());
    assert_eq!(tree(&world.eval_root), before);
}

#[test]
fn a_reference_patch_that_does_not_apply_stops_before_the_mutant() {
    let root = tempfile::TempDir::new().unwrap();
    let world = patch_world(root.path());
    write_file(&world.lib(), "a\nb\nc\nedited\ne\nf\ng\n");
    let before = tree(&world.eval_root);
    let mut check = mutant_check(&marker_command());
    check.reference = Some(patch("patches/bad.patch"));

    let verdict = verdict(&world, &check);

    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert!(
        verdict.evidence.starts_with("reference does not apply: "),
        "{}",
        verdict.evidence
    );
    assert!(verdict.reference.is_none() && verdict.mutant.is_none());
    assert!(!world.eval_root.join("marker.txt").exists());
    assert_eq!(tree(&world.eval_root), before);
}

#[test]
fn patches_that_create_delete_rename_chmod_or_rewrite_binary_files_are_fully_undone() {
    let base = [
        ("src/lib.txt", GOOD),
        ("expected.txt", GOOD),
        ("blob.bin", "a\0b"),
    ];
    let cases = [
        (
            "binary",
            make_patch(&base, |dir| write_file(&dir.join("blob.bin"), "a\0b\0c")),
        ),
        (
            "create",
            make_patch(&base, |dir| {
                write_file(&dir.join("src/extra.txt"), "extra\n")
            }),
        ),
        (
            "delete",
            make_patch(&base, |dir| {
                fs::remove_file(dir.join("src/lib.txt")).unwrap()
            }),
        ),
        (
            "rename",
            make_patch(&base, |dir| {
                fs::rename(dir.join("src/lib.txt"), dir.join("src/renamed.txt")).unwrap();
            }),
        ),
        (
            "chmod",
            make_patch(&base, |dir| {
                let lib = dir.join("src/lib.txt");
                fs::set_permissions(lib, fs::Permissions::from_mode(0o755)).unwrap();
            }),
        ),
    ];

    for (name, text) in cases {
        let root = tempfile::TempDir::new().unwrap();
        let world = patch_world(root.path());
        write_file(&world.eval_root.join("blob.bin"), "a\0b");
        write_file(&world.evals_dir.join("patches/case.patch"), &text);
        let before = tree(&world.eval_root);

        let verdict = verdict(
            &world,
            &patch_check(&fixture(&["--exit", "1"]), "patches/case.patch"),
        );

        // A kill means the patch applied and the command ran on the patched tree.
        assert!(verdict.passed, "{name}: {}", verdict.evidence);
        assert_eq!(tree(&world.eval_root), before, "{name}");
    }
}

#[test]
fn a_command_that_edits_a_patched_file_makes_reversal_fail_loudly() {
    let root = tempfile::TempDir::new().unwrap();
    let world = patch_world(root.path());
    let check = patch_check(
        &fixture(&["--text", "clobbered", "--write", "src/lib.txt"]),
        "patches/bad.patch",
    );

    let error = error(&world, &check);

    assert!(
        error.contains("could not restore the task environment"),
        "{error}"
    );
    assert!(error.contains("contaminated"), "{error}");
    assert!(error.contains("catches"), "{error}");
}

#[test]
fn an_invalid_or_missing_patch_is_a_hard_error() {
    let root = tempfile::TempDir::new().unwrap();
    let world = patch_world(root.path());
    let before = tree(&world.eval_root);

    for path in [
        "../x.patch",
        ".git/x.patch",
        "patches/missing.patch",
        "patches",
    ] {
        let error = error(&world, &patch_check(&marker_command(), path));
        assert!(error.contains("mutation_check"), "{path}: {error}");
        assert_eq!(tree(&world.eval_root), before, "{path}");
    }
    assert!(!world.eval_root.join("marker.txt").exists());
}

/// Patches whose paths leave the environment or reach its Git metadata are refused by `git apply`
/// itself, before it writes anything.
#[test]
fn a_patch_reaching_outside_the_environment_or_into_git_metadata_is_refused() {
    let escaping = |path: &str| format!("--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+planted\n");
    for path in [
        "../outside/new.txt",
        ".git/hooks/pre-commit",
        ".GIT/hooks/pre-commit",
    ] {
        let root = tempfile::TempDir::new().unwrap();
        let world = patch_world(root.path());
        write_file(
            &world.evals_dir.join("patches/escape.patch"),
            &escaping(path),
        );
        let before = tree(&world.eval_root);

        let verdict = verdict(
            &world,
            &patch_check(&marker_command(), "patches/escape.patch"),
        );

        assert_eq!(
            verdict.unverifiable,
            Some(CheckUnverifiable::CouldNotRun),
            "{path}"
        );
        assert!(
            verdict
                .evidence
                .starts_with("mutant does not apply: error: invalid path"),
            "{path}: {}",
            verdict.evidence
        );
        assert!(!world.eval_root.join("marker.txt").exists(), "{path}");
        assert_eq!(tree(&world.eval_root), before, "{path}");
        assert!(!world.eval_root.join(".git/hooks/pre-commit").exists());
        assert!(!world.iteration_dir.join("outside").exists());
    }
}

#[test]
fn a_patch_is_not_applied_through_a_symlinked_directory() {
    let root = tempfile::TempDir::new().unwrap();
    if crate::core::fs::skip_without_symlinks(
        root.path(),
        "a_patch_is_not_applied_through_a_symlinked_directory",
    ) {
        return;
    }
    let world = patch_world(root.path());
    let outside = root.path().join("outside");
    write_file(&outside.join("lib.txt"), GOOD);
    fs::remove_dir_all(world.eval_root.join("src")).unwrap();
    std::os::unix::fs::symlink(&outside, world.eval_root.join("src")).unwrap();

    let verdict = verdict(&world, &patch_check(&marker_command(), "patches/bad.patch"));

    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert!(
        verdict
            .evidence
            .starts_with("mutant does not apply: error:"),
        "{}",
        verdict.evidence
    );
    assert!(!world.eval_root.join("marker.txt").exists());
    assert_eq!(fs::read_to_string(outside.join("lib.txt")).unwrap(), GOOD);
}

#[test]
fn a_patch_is_not_applied_through_a_symlinked_file() {
    let root = tempfile::TempDir::new().unwrap();
    if crate::core::fs::skip_without_symlinks(
        root.path(),
        "a_patch_is_not_applied_through_a_symlinked_file",
    ) {
        return;
    }
    let world = patch_world(root.path());
    let outside = root.path().join("outside.txt");
    write_file(&outside, GOOD);
    fs::remove_file(world.lib()).unwrap();
    std::os::unix::fs::symlink(&outside, world.lib()).unwrap();

    let verdict = verdict(&world, &patch_check(&marker_command(), "patches/bad.patch"));

    assert_eq!(verdict.unverifiable, Some(CheckUnverifiable::CouldNotRun));
    assert!(
        verdict
            .evidence
            .starts_with("mutant does not apply: error:"),
        "{}",
        verdict.evidence
    );
    assert!(!world.eval_root.join("marker.txt").exists());
    assert_eq!(fs::read_to_string(&outside).unwrap(), GOOD);
}

fn patch_check_json(command: &str) -> Value {
    json!({
        "id": "catches",
        "type": "mutation_check",
        "command": command,
        "mutant": { "patch": "patches/bad.patch" }
    })
}

#[test]
fn editing_the_patch_file_executes_the_check_again() {
    let root = tempfile::TempDir::new().unwrap();
    let world = patch_world(root.path());
    let config = || config_with(vec![patch_check_json(&fixture(&["--exit", "1"]))]);
    let grade = |config| {
        grade_mutation_checks(
            &world.iteration_dir,
            &GradingInstrument::frozen(config, &world.evals_dir),
            false,
        )
        .unwrap()
    };

    let first = grade(config());
    assert_eq!((first.executed, first.reused), (1, 0));
    let second = grade(config());
    assert_eq!((second.executed, second.reused), (0, 1));

    let worse = GOOD_TO_BAD.replace("+bad", "+worse");
    write_file(&world.evals_dir.join("patches/bad.patch"), &worse);

    let third = grade(config());
    assert_eq!((third.executed, third.reused), (1, 0));
}
