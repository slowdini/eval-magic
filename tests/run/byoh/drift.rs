use super::*;

/// A `claude-code` overlay that retunes dispatch onto the missing binary `binary`, so nothing
/// real is ever spawned. Overlays with different binaries resolve to different digests.
fn write_overlay(root: &Path, file: &str, binary: &str) -> PathBuf {
    let path = root.join(file);
    fs::write(
        &path,
        format!(
            "label = \"claude-code\"\n\n[dispatch]\nexec_template = \"{binary}{{mode_args}} <dispatch_prompt_path>\"\n"
        ),
    )
    .unwrap();
    path
}

/// Prepare an iteration with an overlay descriptor; returns `(skill_dir, cwd, overlay)`. A
/// follow-up that does not re-emit `--harness-file` resolves the un-overlaid built-in, which is
/// the drift.
fn prepare(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let (skill_dir, cwd) = setup(root, DEFAULT_EVALS);
    let overlay = write_overlay(root, "iso.toml", "definitely-missing-cli");
    skill_eval()
        .current_dir(&cwd)
        .args(["run", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--mode", "new-skill"])
        .arg("--harness-file")
        .arg(&overlay)
        .assert()
        .success();
    (skill_dir, cwd, overlay)
}

fn conditions_path(cwd: &Path) -> PathBuf {
    iteration_dir(cwd).join("conditions.json")
}

/// `ingest --accept-harness-drift` from the flag-less (drifted) invocation.
fn accept_drift_on_ingest(skill_dir: &Path, cwd: &Path) -> assert_cmd::assert::Assert {
    skill_eval()
        .current_dir(cwd)
        .args(["ingest", "--skill-dir"])
        .arg(skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--accept-harness-drift",
        ])
        .assert()
}

/// The digests `conditions.json` lists as acknowledged (empty when the key is absent).
fn acknowledged(cwd: &Path) -> Vec<String> {
    read_json(&conditions_path(cwd))["harness_descriptor_acknowledged"]
        .as_array()
        .map(|digests| {
            digests
                .iter()
                .map(|digest| digest.as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn accept_harness_drift_on_ingest_records_the_digest_and_silences_later_warnings() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, _overlay) = prepare(tmp.path());

    accept_drift_on_ingest(&skill_dir, &cwd).stderr(
        contains("Acknowledged harness descriptor drift for iteration-1")
            .and(contains("harness descriptor drift:").not()),
    );

    let record = read_json(&conditions_path(&cwd));
    let listed = acknowledged(&cwd);
    assert_eq!(listed.len(), 1, "{record}");
    assert!(!listed[0].is_empty());
    assert_ne!(
        Some(listed[0].as_str()),
        record["harness_descriptor_digest"].as_str(),
        "the recorded digest is the drifted one, not the prepared one"
    );

    skill_eval()
        .current_dir(&cwd)
        .args(["ingest", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1"])
        .assert()
        .stderr(contains("harness descriptor drift:").not());
    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1"])
        .assert()
        .stderr(contains("harness descriptor drift:").not());
}

#[test]
fn an_acknowledgement_covers_only_the_digest_it_recorded() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, _overlay) = prepare(tmp.path());
    accept_drift_on_ingest(&skill_dir, &cwd);
    let other = write_overlay(tmp.path(), "other.toml", "another-missing-cli");

    skill_eval()
        .current_dir(&cwd)
        .arg("--harness-file")
        .arg(&other)
        .args(["dispatch", "--skill-dir"])
        .arg(&skill_dir)
        .args(["--skill", "mr-review", "--iteration", "1"])
        .assert()
        .stderr(contains("harness descriptor drift:").and(contains("pass --accept-harness-drift")));

    assert_eq!(acknowledged(&cwd).len(), 1);
}

#[test]
fn accept_harness_drift_is_a_no_op_without_drift() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, overlay) = prepare(tmp.path());
    let before = fs::read(conditions_path(&cwd)).unwrap();

    skill_eval()
        .current_dir(&cwd)
        .arg("--harness-file")
        .arg(&overlay)
        .args(["ingest", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--accept-harness-drift",
        ])
        .assert()
        .stderr(
            contains("Acknowledged")
                .not()
                .and(contains("unexpected argument").not()),
        );

    assert_eq!(fs::read(conditions_path(&cwd)).unwrap(), before);
    assert!(
        read_json(&conditions_path(&cwd))
            .get("harness_descriptor_acknowledged")
            .is_none()
    );
}

#[test]
fn accept_harness_drift_on_dispatch_records_the_digest() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, _overlay) = prepare(tmp.path());

    // The frozen overlay names a missing binary, so dispatch itself fails; only the
    // acknowledgement is under test.
    skill_eval()
        .current_dir(&cwd)
        .args(["dispatch", "--skill-dir"])
        .arg(&skill_dir)
        .args([
            "--skill",
            "mr-review",
            "--iteration",
            "1",
            "--accept-harness-drift",
        ])
        .assert()
        .stderr(contains(
            "Acknowledged harness descriptor drift for iteration-1",
        ));

    assert_eq!(acknowledged(&cwd).len(), 1);
}

#[test]
fn accept_harness_drift_fails_when_conditions_json_is_unreadable() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (skill_dir, cwd, _overlay) = prepare(tmp.path());
    fs::remove_file(conditions_path(&cwd)).unwrap();

    accept_drift_on_ingest(&skill_dir, &cwd)
        .failure()
        .stderr(contains("--accept-harness-drift: cannot read"));
}
