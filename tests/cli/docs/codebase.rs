//! Contract checks for the shipped codebase guide.

use crate::helpers::skill_eval;
use predicates::str::contains;

/// The parts a config author cannot infer have to survive an edit: init's
/// source modes and project choices, the required git ref, overlay semantics,
/// local-path portability, cache provisioning, and the measured baseline.
#[test]
fn keeps_declaration_rules_project_choices_caveat_and_provisioning_contract() {
    skill_eval()
        .args(["docs", "codebase"])
        .assert()
        .success()
        .stdout(contains("# Sourcing a codebase into a task environment"))
        .stdout(contains("eval-magic init"))
        .stdout(contains("--codebase-url"))
        .stdout(contains("--codebase-ref"))
        .stdout(contains("--codebase-path"))
        .stdout(contains("--codebase-cwd"))
        .stdout(contains("Weeknight"))
        .stdout(contains("eval-magic as a complex project"))
        .stdout(contains("\"ref\""))
        .stdout(contains("`ref` is required"))
        .stdout(contains("overlay"))
        .stdout(contains("refs/eval-magic/baseline"))
        .stdout(contains("host_local"))
        .stdout(contains("not reproducible"))
        .stdout(contains("materialized once"))
        .stdout(contains("hard-link"))
        .stdout(contains("independent working tree"))
        .stdout(contains("diff-scope.json"))
        .stdout(contains("diff.patch"))
        .stdout(contains(".gitignore"))
        .stdout(contains("exclude_skill_sources"))
        .stdout(contains("codebase-sourced"))
        .stdout(contains("CLAUDE.md"))
        .stdout(contains(".opencode/skills"));
}

/// An author recording an overlay as ordinary history has to find the key, the
/// two-commit history it produces, and the limit that the overlay's diff stays
/// visible, without reading the source.
#[test]
fn keeps_the_files_commit_contract() {
    skill_eval()
        .args(["docs", "codebase"])
        .assert()
        .success()
        .stdout(contains("files_commit"))
        .stdout(contains("eval-magic task baseline"))
        .stdout(contains("still shows the overlay's diff"))
        .stdout(contains("the same two commits"));
}

/// A reader of `diff-scope.json` has to learn that each entry is one diff and
/// how to reproduce an entry's patch from the ids it records.
#[test]
fn keeps_the_per_diff_artifact_contract() {
    skill_eval()
        .args(["docs", "codebase"])
        .assert()
        .success()
        .stdout(contains("one entry per diff"))
        .stdout(contains("git diff <base> <tree>"));
}

/// A reader of `diff-scope.json` has to learn what `final_content` holds, why
/// a file's text can be missing, and the limits that decide it.
#[test]
fn keeps_the_final_content_contract() {
    skill_eval()
        .args(["docs", "codebase"])
        .assert()
        .success()
        .stdout(contains("final_content"))
        .stdout(contains("modified regular file"))
        .stdout(contains("too_large"))
        .stdout(contains("not_text"))
        .stdout(contains("run_cap"))
        .stdout(contains("16 KiB"))
        .stdout(contains("64 files"))
        .stdout(contains("96 KiB"));
}

/// An author whose agent makes a worktree or a branch has to learn that its
/// work is measured, which refs count, how attribution avoids double-counting,
/// where the patches go, and what the cap leaves out.
#[test]
fn keeps_the_per_ref_diff_contract() {
    skill_eval()
        .args(["docs", "codebase"])
        .assert()
        .success()
        .stdout(contains("refs/stash"))
        .stdout(contains("merge-base"))
        .stdout(contains("omitted"))
        .stdout(contains("diff.<kind>-<slug>.patch"));
}

/// A codebase's own linters must not be able to see the framework's staged
/// files, and an author has to be able to find both the detected set and the
/// override without reading the source.
#[test]
fn keeps_the_framework_ignore_contract_and_its_override() {
    skill_eval()
        .args(["docs", "codebase"])
        .assert()
        .success()
        .stdout(contains("ignore_files"))
        .stdout(contains(".prettierignore"))
        .stdout(contains(".eslintignore"))
        .stdout(contains("flat config"))
        .stdout(contains("`eslint .` lints the staged skill's"))
        .stdout(contains(">>> eval-magic framework files >>>"))
        .stdout(contains("both arms"))
        .stdout(contains("replaces detection"))
        .stdout(contains("`.gitignore` is never a target"))
        .stdout(contains("refs/eval-magic/baseline:.prettierignore"));
}

/// An author who wants the project's own check run before the agent starts has to learn the
/// field, where it runs, what it leaves behind, and where the evidence goes.
#[test]
fn keeps_the_environment_preparation_contract() {
    skill_eval()
        .args(["docs", "codebase"])
        .assert()
        .success()
        .stdout(contains("baseline_check"))
        .stdout(contains("env-prep.json"))
        .stdout(contains("EVAL_MAGIC_EVALS_DIR"))
        .stdout(contains("outside the write guard"))
        .stdout(contains("eval-magic start state"))
        .stdout(contains("Install dependencies with `setup`"))
        .stdout(contains("npm ci"))
        .stdout(contains("rerun with --iteration"))
        .stdout(contains("starting_state"))
        .stdout(contains("uncommitted_files"))
        .stdout(contains("Start from someone else's uncommitted work"));
}
