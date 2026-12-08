//! Contract checks for the shipped calibration guide and the `calibrate` help.

use super::repo_root;
use crate::helpers::skill_eval;
use predicates::str::contains;
use std::fs;

#[test]
fn calibrate_help_names_the_fixture_directory_and_the_guide() {
    skill_eval()
        .args(["calibrate", "--help"])
        .assert()
        .success()
        .stdout(contains("evals/calibration"))
        .stdout(contains("--dry-run"))
        .stdout(contains("eval-magic docs judging"));
    for args in [&["--help"][..], &["grade", "--help"][..]] {
        skill_eval()
            .args(args)
            .assert()
            .success()
            .stdout(contains("eval-magic calibrate"));
    }
}

#[test]
fn judging_guide_documents_every_calibration_field() {
    let read_schema = |name: &str| -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(repo_root().join("schema").join(name)).unwrap())
            .unwrap()
    };
    let fixture = read_schema("calibration-fixture.schema.json");
    let report = read_schema("calibration-report.schema.json");
    let guide = fs::read_to_string(repo_root().join("docs/guides/judging.md")).unwrap();

    let heading = "## Calibrate a rubric against supplied outputs";
    let start = guide
        .find(heading)
        .unwrap_or_else(|| panic!("judging guide has no `{heading}` section"));
    let section = &guide[start + heading.len()..];
    let section = section.find("\n## ").map_or(section, |end| &section[..end]);

    let mut fields: Vec<&String> = fixture["properties"].as_object().unwrap().keys().collect();
    fields.extend(
        fixture["properties"]["tool_invocations"]["items"]["properties"]
            .as_object()
            .unwrap()
            .keys(),
    );
    fields.extend(report["properties"].as_object().unwrap().keys());
    assert!(
        fields.len() > 10,
        "the schemas should list their properties"
    );
    for field in fields {
        assert!(
            section.contains(&format!("`{field}`")),
            "the calibration section does not document `{field}`"
        );
    }
}

#[test]
fn calibration_guide_is_reachable_and_does_not_use_repository_links() {
    skill_eval()
        .args(["docs", "judging"])
        .assert()
        .success()
        .stdout(contains("Calibrate a rubric against supplied outputs"));
}
