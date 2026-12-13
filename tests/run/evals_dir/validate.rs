//! `validate --evals-dir`: the suite's `evals.json`, and with `--skill-dir` its roster.

use super::*;

#[test]
fn validate_checks_a_suite_outside_every_skill() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "beta"]));

    skill_eval()
        .current_dir(&plugin.cwd)
        .args(["validate", "--evals-dir", "../evals/plugin"])
        .assert()
        .success()
        .stdout(contains("✓ plugin/evals.json"))
        .stdout(contains("Validated 1 evals.json file(s); 0 failed."));
    suite_command(&plugin, "validate", &[])
        .assert()
        .success()
        .stdout(contains("✓ plugin/evals.json"));
}

#[test]
fn validate_reports_a_roster_member_the_skills_directory_lacks() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "gamma"]));

    suite_command(&plugin, "validate", &[])
        .assert()
        .failure()
        .stderr(contains("plugin/evals.json"))
        .stderr(contains("gamma"))
        .stderr(contains("SKILL.md"));
}

#[test]
fn validate_reports_an_invalid_suite() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "beta"]));
    fs::write(plugin.suite.join("evals.json"), "{ not json").unwrap();

    skill_eval()
        .current_dir(&plugin.cwd)
        .args(["validate", "--evals-dir", "../evals/plugin"])
        .assert()
        .failure()
        .stderr(contains("plugin/evals.json: invalid JSON"));
}
