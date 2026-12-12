//! `calibrate` for a suite given by `--evals-dir`: fixtures live in the suite's own
//! `calibration/`, and the rubric comes from the suite's live `evals.json`.

use super::*;

/// A judge that answers `points: 2` for every task.
fn answering_stub() -> String {
    fixture(&[
        "--write",
        "<outputs_dir>.json",
        "--text",
        r#"{\"points\":2,\"evidence\":\"stub\",\"confidence\":0.9}"#,
    ])
}

/// Install `template` as the judge command of the iteration's frozen descriptor.
fn set_exec_template(iteration: &Path, template: &str) {
    let path = iteration.join("dispatch.json");
    let mut dispatch = read_json(&path);
    dispatch["harness_descriptor"]["dispatch"]["exec_template"] = json!(template);
    fs::write(&path, serde_json::to_string_pretty(&dispatch).unwrap()).unwrap();
}

#[test]
fn a_suite_calibrates_against_the_fixtures_in_its_own_directory() {
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin = plugin(tmp.path(), json!(["alpha", "beta"]));
    let mut config = read_json(&plugin.suite.join("evals.json"));
    config["evals"][0]["assertions"] = json!([{
        "id": "uses-plugin",
        "type": "rubric_judge",
        "question": "Does the answer use the plugin?",
        "levels": [
            { "points": 2, "criteria": "Uses it throughout." },
            { "points": 0, "criteria": "Ignores it." }
        ]
    }]);
    write_suite(&plugin.suite, &config);
    fs::remove_file(plugin.suite.join("calibration/held-out.json")).unwrap();
    fs::write(
        plugin.suite.join("calibration/uses-it.json"),
        json!({
            "eval": "e1",
            "assertion": "uses-plugin",
            "expected_points": 2,
            "final_message": "I used the plugin throughout."
        })
        .to_string(),
    )
    .unwrap();
    run_suite(&plugin, &["--harness", "codex"]);
    set_exec_template(&suite_iteration(&plugin.cwd), &answering_stub());

    suite_command(
        &plugin,
        "calibrate",
        &["--iteration", "1", "--harness", "codex"],
    )
    .assert()
    .success()
    .stdout(contains("(1 fixture(s), 1 rubric(s))"))
    .stdout(contains("Calibration: 1 of 1 fixture(s) matched"));

    let report = read_json(&suite_iteration(&plugin.cwd).join("calibration/calibration.json"));
    assert_eq!(report["summary"]["matched"], 1);
}
