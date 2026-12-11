//! A fixture's `patch_file`: what the judge sees of it and how a bad one is rejected.

use super::*;

/// A patch that adds two lines to one file, in one hunk. Written with `concat!`, not a `\`
/// continuation, which would strip the leading space of each context line.
const PATCH: &str = concat!(
    "diff --git a/src/loop.rs b/src/loop.rs\n",
    "index 1111111..2222222 100644\n",
    "--- a/src/loop.rs\n",
    "+++ b/src/loop.rs\n",
    "@@ -1,2 +1,4 @@\n",
    " fn run() {\n",
    "+    let bound = 10;\n",
    "+    check(bound);\n",
    " }\n",
);

/// A fixture that names `patch_file`, with the `finds-defect` rubric of `review-loop`.
fn patch_fixture(patch_file: &str) -> Value {
    let mut body = fixture("review-loop", "finds-defect", 1, "Fixed the bound.");
    body["patch_file"] = json!(patch_file);
    body
}

fn cell_text(plan: &CalibrationPlan, file: &str) -> String {
    fs::read_to_string(planned(plan, FIXTURE_ID).cell_dir.join(file)).unwrap()
}

#[test]
fn a_patch_fixture_shows_the_patch_and_its_counts_to_the_judge() {
    let env = Env::new();
    env.write(FIXTURE_ID, patch_fixture("partial-fix.patch"));
    fs::write(env.fixtures.join("partial-fix.patch"), PATCH).unwrap();

    let plan = env.plan(&standard_evals());

    let evidence = cell_text(&plan, "judge-evidence.md");
    assert!(
        evidence.contains("1 files, +2/-0 lines, 1 hunks"),
        "{evidence}"
    );
    assert!(evidence.contains("src/loop.rs"), "{evidence}");
    assert!(evidence.contains("+    let bound = 10;"), "{evidence}");
    assert!(
        !evidence.contains("0 files"),
        "a patch fixture is not an empty diff: {evidence}"
    );
    let cell = &planned(&plan, FIXTURE_ID).cell_dir;
    assert_eq!(fs::read(cell.join("diff.patch")).unwrap(), PATCH.as_bytes());
    let scope = read_json(&cell.join("diff-scope.json"));
    validate_against_schema::<Value>(SchemaName::DiffScope, &scope, "diff-scope.json").unwrap();
    assert_eq!(scope["files_touched"], 1);
    assert_eq!(scope["diffs"][0]["files"][0]["path"], "src/loop.rs");
}

#[test]
fn a_patch_fixture_prompt_carries_the_patch() {
    let env = Env::new();
    env.write(FIXTURE_ID, patch_fixture("partial-fix.patch"));
    fs::write(env.fixtures.join("partial-fix.patch"), PATCH).unwrap();

    let plan = env.plan(&standard_evals());

    let prompt = cell_text(&plan, "judge-prompts/finds-defect.txt");
    assert!(prompt.contains("+    check(bound);"), "{prompt}");
}

#[test]
fn patch_file_problems_are_collected_with_the_other_fixture_problems() {
    let env = Env::new();
    let outside = env.temp.path().join("outside.patch");
    fs::write(&outside, PATCH).unwrap();
    env.write("a-absolute", patch_fixture(&outside.to_string_lossy()));
    env.write("b-parent", patch_fixture("../x.patch"));
    env.write("c-nested-parent", patch_fixture("a/../../x.patch"));
    env.write("d-missing", patch_fixture("nope.patch"));
    env.write("e-binary", patch_fixture("binary.patch"));
    fs::write(env.fixtures.join("binary.patch"), [0x66, 0xff, 0xfe, 0x6f]).unwrap();
    fs::create_dir(env.fixtures.join("a-directory")).unwrap();
    env.write("f-directory", patch_fixture("a-directory"));
    env.write("g-valid", patch_fixture("ok.patch"));
    fs::write(env.fixtures.join("ok.patch"), PATCH).unwrap();

    let error = plan_error(&env, &standard_evals());

    assert!(
        error.contains("6 calibration fixture problem(s)"),
        "{error}"
    );
    let escape = |file: &str, value: &str| {
        format!(
            "  - {file}: patch_file '{value}' must be a relative path inside the calibration directory (no leading / and no .. components)"
        )
    };
    let absolute = outside.to_string_lossy().into_owned();
    for line in [
        escape("a-absolute.json", &absolute),
        escape("b-parent.json", "../x.patch"),
        escape("c-nested-parent.json", "a/../../x.patch"),
        "  - d-missing.json: patch_file 'nope.patch' does not exist or is not a file".to_string(),
        "  - e-binary.json: patch_file 'binary.patch' is not valid UTF-8 text".to_string(),
        "  - f-directory.json: patch_file 'a-directory' does not exist or is not a file"
            .to_string(),
    ] {
        assert!(error.contains(&line), "missing {line:?} in:\n{error}");
    }
    assert!(!error.contains("g-valid.json"), "{error}");
    assert!(
        !env.calibration.exists(),
        "a plan with problems writes nothing"
    );
}

#[test]
fn a_patch_path_that_escapes_is_rejected_before_it_is_read() {
    let env = Env::new();
    // The file exists, so a check that only reads would accept it.
    fs::write(env.temp.path().join("skill/evals/outside.patch"), PATCH).unwrap();
    env.write(FIXTURE_ID, patch_fixture("../outside.patch"));

    let error = plan_error(&env, &standard_evals());

    assert!(
        error.contains("must be a relative path inside the calibration directory"),
        "{error}"
    );
}

#[test]
fn a_patch_file_linked_outside_the_fixture_directory_is_refused() {
    let env = Env::new();
    if crate::core::fs::skip_without_symlinks(
        env.temp.path(),
        "a_patch_file_linked_outside_the_fixture_directory_is_refused",
    ) {
        return;
    }
    let outside = env.temp.path().join("outside.patch");
    fs::write(&outside, PATCH).unwrap();
    std::os::unix::fs::symlink(&outside, env.fixtures.join("linked.patch")).unwrap();
    env.write(FIXTURE_ID, patch_fixture("linked.patch"));

    let error = plan_error(&env, &standard_evals());

    assert!(
        error.contains("resolves outside the calibration directory"),
        "{error}"
    );
}

#[test]
fn a_patch_file_under_a_linked_directory_outside_is_refused() {
    let env = Env::new();
    if crate::core::fs::skip_without_symlinks(
        env.temp.path(),
        "a_patch_file_under_a_linked_directory_outside_is_refused",
    ) {
        return;
    }
    let elsewhere = env.temp.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("p.patch"), PATCH).unwrap();
    std::os::unix::fs::symlink(&elsewhere, env.fixtures.join("patches")).unwrap();
    env.write(FIXTURE_ID, patch_fixture("patches/p.patch"));

    let error = plan_error(&env, &standard_evals());

    assert!(
        error.contains("resolves outside the calibration directory"),
        "{error}"
    );
}

#[test]
fn a_patch_file_linked_inside_the_fixture_directory_is_accepted() {
    let env = Env::new();
    if crate::core::fs::skip_without_symlinks(
        env.temp.path(),
        "a_patch_file_linked_inside_the_fixture_directory_is_accepted",
    ) {
        return;
    }
    fs::write(env.fixtures.join("inside.patch"), PATCH).unwrap();
    std::os::unix::fs::symlink(
        env.fixtures.join("inside.patch"),
        env.fixtures.join("linked-inside.patch"),
    )
    .unwrap();
    env.write(FIXTURE_ID, patch_fixture("linked-inside.patch"));

    let plan = env.plan(&standard_evals());

    assert_eq!(
        fs::read(planned(&plan, FIXTURE_ID).cell_dir.join("diff.patch")).unwrap(),
        PATCH.as_bytes()
    );
}

#[test]
fn patch_file_resolves_relative_to_the_fixture_file_directory() {
    let env = Env::new();
    fs::create_dir_all(env.fixtures.join("patches")).unwrap();
    fs::write(env.fixtures.join("patches/p.patch"), PATCH).unwrap();
    env.write(FIXTURE_ID, patch_fixture("patches/p.patch"));

    let plan = env.plan(&standard_evals());

    assert_eq!(
        fs::read(planned(&plan, FIXTURE_ID).cell_dir.join("diff.patch")).unwrap(),
        PATCH.as_bytes()
    );
}

#[test]
fn an_empty_patch_file_is_an_empty_diff() {
    let env = Env::new();
    fs::write(env.fixtures.join("empty.patch"), "").unwrap();
    env.write(FIXTURE_ID, patch_fixture("empty.patch"));

    let plan = env.plan(&standard_evals());

    assert!(cell_text(&plan, "judge-evidence.md").contains("0 files"),);
    assert_eq!(cell_text(&plan, "diff.patch"), "");
}

#[test]
fn a_patch_file_beside_the_fixtures_is_not_a_fixture() {
    let env = Env::new();
    env.write(FIXTURE_ID, patch_fixture("partial-fix.patch"));
    fs::write(env.fixtures.join("partial-fix.patch"), PATCH).unwrap();

    let plan = env.plan(&standard_evals());

    assert_eq!(plan.fixtures.len(), 1);
}

#[test]
fn an_edited_patch_rejudges_and_an_unchanged_one_does_not() {
    let env = Env::new();
    env.write(FIXTURE_ID, patch_fixture("partial-fix.patch"));
    let patch_path = env.fixtures.join("partial-fix.patch");
    fs::write(&patch_path, PATCH).unwrap();
    let evals = standard_evals();

    let first = env.plan(&evals);
    write_verdict(planned(&first, FIXTURE_ID), "finds-defect", verdict(1));
    let response = response_file(planned(&first, FIXTURE_ID), "finds-defect");

    let unchanged = env.plan(&evals);
    assert_eq!(unchanged.reused_verdicts, 1);
    assert!(response.exists());

    fs::write(
        &patch_path,
        PATCH.replace("check(bound)", "check(bound + 1)"),
    )
    .unwrap();
    let edited = env.plan(&evals);
    assert_eq!(edited.reused_verdicts, 0, "an edited patch is a new prompt");
    assert!(!response.exists(), "the stale verdict is discarded");
}

#[test]
fn a_modified_file_has_no_final_contents_and_the_bundle_still_renders() {
    let env = Env::new();
    env.write(FIXTURE_ID, patch_fixture("partial-fix.patch"));
    fs::write(env.fixtures.join("partial-fix.patch"), PATCH).unwrap();

    let plan = env.plan(&standard_evals());

    let evidence = cell_text(&plan, "judge-evidence.md");
    assert!(
        evidence.contains("- src/loop.rs (modified, +2/-0)"),
        "{evidence}"
    );
    assert!(
        !evidence.contains("### Final contents"),
        "calibration supplies no file contents: {evidence}"
    );
    let scope = read_json(&planned(&plan, FIXTURE_ID).cell_dir.join("diff-scope.json"));
    let file = scope["diffs"][0]["files"][0]
        .as_object()
        .expect("a changed file");
    assert_eq!(file["path"], "src/loop.rs");
    assert!(!file.contains_key("final_content"), "{file:?}");
}
