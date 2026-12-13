//! A fixture file that is itself a symlink: followed when it stays inside the calibration
//! directory, reported as a fixture problem when it resolves outside.

use super::*;

/// A patch fixture with the `finds-defect` rubric of `review-loop`, as `patch_fixtures` writes it.
fn patch_fixture(patch_file: &str) -> Value {
    let mut body = fixture("review-loop", "finds-defect", 1, "Fixed the bound.");
    body["patch_file"] = json!(patch_file);
    body
}

#[test]
fn a_fixture_file_linked_outside_the_calibration_directory_is_refused() {
    let env = Env::new();
    if crate::core::fs::skip_without_symlinks(
        env.temp.path(),
        "a_fixture_file_linked_outside_the_calibration_directory_is_refused",
    ) {
        return;
    }
    let outside = env.temp.path().join("outside.json");
    fs::write(
        &outside,
        fixture("review-loop", "finds-defect", 1, "Vague.").to_string(),
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside, env.fixtures.join("x.json")).unwrap();

    let error = plan_error(&env, &standard_evals());

    assert!(
        error.contains("  - x.json: the fixture file resolves outside the calibration directory"),
        "{error}"
    );
    assert!(
        !env.calibration.exists(),
        "a plan with problems writes nothing"
    );
}

#[test]
fn a_fixture_file_linked_inside_the_calibration_directory_is_accepted() {
    let env = Env::new();
    if crate::core::fs::skip_without_symlinks(
        env.temp.path(),
        "a_fixture_file_linked_inside_the_calibration_directory_is_accepted",
    ) {
        return;
    }
    // A subdirectory, so the target is not itself picked up as a fixture.
    fs::create_dir_all(env.fixtures.join("real")).unwrap();
    fs::write(
        env.fixtures.join("real/target.json"),
        fixture("review-loop", "finds-defect", 1, "Vague.").to_string(),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        env.fixtures.join("real/target.json"),
        env.fixtures.join("linked.json"),
    )
    .unwrap();

    let plan = env.plan(&standard_evals());

    assert_eq!(plan.fixtures.len(), 1);
    assert_eq!(planned(&plan, "linked").fixture_id, "linked");
}

#[test]
fn an_outside_fixture_link_is_reported_with_the_other_problems() {
    let env = Env::new();
    if crate::core::fs::skip_without_symlinks(
        env.temp.path(),
        "an_outside_fixture_link_is_reported_with_the_other_problems",
    ) {
        return;
    }
    let outside = env.temp.path().join("outside.json");
    fs::write(
        &outside,
        fixture("review-loop", "finds-defect", 1, "Vague.").to_string(),
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside, env.fixtures.join("x.json")).unwrap();
    env.write("b-patch", patch_fixture("../x.patch"));

    let error = plan_error(&env, &standard_evals());

    assert!(
        error.contains("2 calibration fixture problem(s)"),
        "{error}"
    );
    for line in [
        "  - x.json: the fixture file resolves outside the calibration directory",
        "  - b-patch.json: patch_file '../x.patch' must be a relative path inside the calibration directory (no leading / and no .. components)",
    ] {
        assert!(error.contains(line), "missing {line:?} in:\n{error}");
    }
    assert!(
        !env.calibration.exists(),
        "a plan with problems writes nothing"
    );
}
