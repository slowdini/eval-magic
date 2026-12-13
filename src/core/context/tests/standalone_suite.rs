//! `--evals-dir`: a suite that lives in no skill's own `evals/`.

use super::*;

/// `<root>/<rel>/evals.json`, returning the suite directory.
fn make_suite(root: &Path, rel: &str) -> PathBuf {
    let dir = root.join(rel);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("evals.json"), "{}").unwrap();
    dir
}

fn suite_input(skill_dir: &Path, evals_dir: &Path) -> DetectInput {
    DetectInput {
        skill_dir: Some(skill_dir.to_string_lossy().into_owned()),
        evals_dir: Some(evals_dir.to_string_lossy().into_owned()),
        ..Default::default()
    }
}

#[test]
fn an_evals_dir_names_a_suite_that_owns_the_workspace_namespace() {
    let tmp = TempDir::new().unwrap();
    let skill_dir = make_skill_dir(tmp.path(), &["alpha", "beta"]);
    let suite = make_suite(tmp.path(), "evals/plugin");

    let ctx = detect_run_context(suite_input(&skill_dir, &suite)).unwrap();

    let suite = crate::core::fs::real_path(&suite).unwrap();
    assert_eq!(ctx.evals_dir, suite);
    assert_eq!(ctx.suite_name.as_deref(), Some("plugin"));
    assert_eq!(ctx.suite_label(), "plugin");
    // The namespace names the suite, never one of its skills.
    let digest = ctx
        .skill_name
        .strip_prefix("plugin-")
        .expect("the namespace starts with the suite's name");
    assert_eq!(digest.len(), 8);
    assert!(digest.chars().all(|c| c.is_ascii_hexdigit()));
    // No skill is singled out: every skill is a candidate sibling, and the roster
    // comes from the suite's own `skill_name`.
    assert_eq!(ctx.sibling_skill_names, ["alpha", "beta"]);
    assert!(ctx.stage_siblings);
    assert_eq!(ctx.skill_subdir, ctx.skill_dir);
}

#[test]
fn two_suites_with_one_name_get_separate_namespaces() {
    let tmp = TempDir::new().unwrap();
    let skill_dir = make_skill_dir(tmp.path(), &["alpha"]);
    let first = make_suite(tmp.path(), "a/plugin");
    let second = make_suite(tmp.path(), "b/plugin");

    let first = detect_run_context(suite_input(&skill_dir, &first)).unwrap();
    let second = detect_run_context(suite_input(&skill_dir, &second)).unwrap();

    assert_ne!(first.skill_name, second.skill_name);
    assert_eq!(first.suite_name, second.suite_name);
}

#[test]
fn a_skills_own_evals_dir_is_the_suite_without_the_flag() {
    let tmp = TempDir::new().unwrap();
    let skill_dir = make_skill_dir(tmp.path(), &["alpha"]);

    let ctx = detect_run_context(input(&skill_dir, "alpha")).unwrap();

    assert_eq!(ctx.evals_dir, ctx.skill_subdir.join("evals"));
    assert_eq!(ctx.suite_name, None);
    assert_eq!(ctx.suite_label(), "alpha");
}

#[test]
fn an_evals_dir_that_is_not_a_directory_errors() {
    let tmp = TempDir::new().unwrap();
    let skill_dir = make_skill_dir(tmp.path(), &["alpha"]);

    let err = detect_run_context(suite_input(&skill_dir, &tmp.path().join("missing"))).unwrap_err();

    assert!(matches!(err, ContextError::EvalsDirNotDirectory(_)));
    assert!(err.to_string().contains("--evals-dir"), "{err}");
}

#[test]
fn an_evals_dir_needs_a_skill_dir_and_no_skill() {
    let tmp = TempDir::new().unwrap();
    let skill_dir = make_skill_dir(tmp.path(), &["alpha"]);
    let suite = make_suite(tmp.path(), "evals/plugin");

    let without_skills = detect_run_context(DetectInput {
        evals_dir: Some(suite.to_string_lossy().into_owned()),
        cwd: Some(skill_dir.join("alpha")),
        ..Default::default()
    })
    .unwrap_err();
    assert!(matches!(
        without_skills,
        ContextError::EvalsDirNeedsSkillDir
    ));
    assert!(without_skills.to_string().contains("--skill-dir"));

    let with_owner = detect_run_context(DetectInput {
        skill: Some("alpha".into()),
        ..suite_input(&skill_dir, &suite)
    })
    .unwrap_err();
    assert!(matches!(with_owner, ContextError::EvalsDirWithSkill));
    assert!(with_owner.to_string().contains("--skill"));
}
