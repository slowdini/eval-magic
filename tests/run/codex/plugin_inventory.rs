use crate::helpers::*;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const EMPTY: &str = r#"{"installed":[]}"#;
const COLLISION: &str = r#"{"installed":[{"name":"review","marketplaceName":"fixture",
    "version":"1","installed":true,"enabled":true}]}"#;
const INCOMPLETE: &str = "⚠ Codex plugin shadow preflight incomplete: ";

fn two_evals(root: &Path, project: Option<&Path>) -> (PathBuf, PathBuf) {
    let mut evals = json!({ "skill_name": "mr-review", "evals": [
        { "id": "e1", "prompt": "p1", "expected_output": "o", "files": ["a.txt"] },
        { "id": "e2", "prompt": "p2", "expected_output": "o", "files": ["b.txt"] }
    ] });
    if let Some(project) = project {
        evals["evals"][1]["codebase"] = json!({ "path": project });
    }
    let (skill_dir, cwd) = setup(root, &evals.to_string());
    for filename in ["a.txt", "b.txt"] {
        fs::write(skill_dir.join("mr-review/evals").join(filename), filename).unwrap();
    }
    (skill_dir, cwd)
}

fn write_skill(path: &Path) {
    fs::create_dir_all(path).unwrap();
    fs::write(
        path.join("SKILL.md"),
        "---\nname: mr-review\ndescription: live collision\n---\n",
    )
    .unwrap();
}

fn stub(root: &Path, args: &[&str]) {
    let path = root.join("bin/codex");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut script = format!("#!/bin/sh\nexec {}", fixture(&[]));
    for arg in args {
        script.push_str(&format!(" '{}'", arg.replace('\'', "'\\''")));
    }
    script.push('\n');
    fs::write(&path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn prepare(root: &Path, skill_dir: &Path, cwd: &Path, args: &[&str]) -> String {
    let mut path = vec![root.join("bin"), harness_standins().to_path_buf()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let mut cmd = skill_eval();
    let output = cmd
        .timeout(Duration::from_secs(25))
        .current_dir(cwd)
        .env("HOME", root.join("home"))
        .env("CODEX_HOME", root.join("codex-home"))
        .env("CLINE_DIR", root.join("cline-home"))
        .env("PATH", std::env::join_paths(path).unwrap())
        .args(["run", "--skill-dir"])
        .arg(skill_dir)
        .args(["--skill", "mr-review", "--no-guard"])
        .args(args)
        .assert()
        .success();
    String::from_utf8(output.get_output().stderr.clone()).unwrap()
}

fn report(cwd: &Path) -> Value {
    read_json(&iteration_dir(cwd).join("plugin-shadow.json"))
}

fn assert_once(started: &Path) {
    let log = fs::read_to_string(started).unwrap_or_default();
    assert_eq!(log.lines().count(), 1, "expected one Codex lookup: {log:?}");
}

#[test]
fn codex_inventory_records_each_outcome_once() {
    for (status, stdout, exit, reason) in [
        (
            "invalid-json",
            "private malformed output",
            "0",
            Some("returned invalid inventory JSON"),
        ),
        (
            "unsuccessful-exit",
            EMPTY,
            "37",
            Some("exited unsuccessfully"),
        ),
        ("complete", EMPTY, "0", None),
        ("complete", COLLISION, "0", None),
        ("timed-out", EMPTY, "0", Some("timed out after 5 seconds")),
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path();
        let (skill_dir, cwd) = two_evals(root, None);
        let started = root.join("started");
        let finished = root.join("finished");
        fs::write(cwd.join("operator-only"), "").unwrap();
        if stdout == COLLISION {
            write_skill(&root.join("codex-home/plugins/cache/fixture/review/1/skills/live"));
        }
        let mut args = vec![
            "--text",
            stdout,
            "--exit",
            exit,
            "--stderr",
            "private stderr",
            "--require-file",
            "operator-only",
        ];
        args.extend(["--append-started", started.to_str().unwrap()]);
        if status == "timed-out" {
            args.extend(["--sleep-ms", "8000", "--write", finished.to_str().unwrap()]);
        }
        stub(root, &args);

        let start = Instant::now();
        let stderr = prepare(root, &skill_dir, &cwd, &["--harness", "codex"]);
        assert_once(&started);
        assert_eq!(
            stderr.matches(INCOMPLETE).count(),
            usize::from(reason.is_some()),
            "{stderr}"
        );
        if let Some(reason) = reason {
            assert!(stderr.contains(&format!(
                "{INCOMPLETE}codex plugin list --json {reason}. Plugin isolation is unverified. See eval-magic docs isolation."
            )), "{stderr}");
        }
        assert!(!stderr.contains("private malformed output"), "{stderr}");
        assert!(!stderr.contains("private stderr"), "{stderr}");

        let dispatch = read_json(&iteration_dir(&cwd).join("dispatch.json"));
        assert_eq!(dispatch["tasks"].as_array().unwrap().len(), 4);
        let report = report(&cwd);
        assert_eq!(report["schema_version"], 3);
        assert_eq!(report["config_dir"], wire_path(&root.join("codex-home")));
        assert_eq!(report["codex_plugin_inventory"], status);
        let serialized = report.to_string();
        assert!(!serialized.contains("private malformed output"));
        assert!(!serialized.contains("private stderr"));
        assert_eq!(
            report["findings"].as_array().unwrap().len(),
            usize::from(stdout == COLLISION)
        );
        if stdout == COLLISION {
            let finding = &report["findings"][0];
            assert_eq!(finding["skill_name"], "mr-review");
            let live = finding["sources"]
                .as_array()
                .unwrap()
                .iter()
                .find(|source| source["kind"] == "plugin")
                .unwrap();
            assert_eq!(live["appearances"].as_array().unwrap().len(), 4);
        } else {
            assert!(!stderr.contains("Skill-shadow preflight"), "{stderr}");
        }
        if status == "timed-out" {
            std::thread::sleep(Duration::from_secs(4));
            assert!(start.elapsed() >= Duration::from_secs(8));
            assert!(
                !finished.exists(),
                "the timed-out child reached its post-sleep write"
            );
        }
    }
}

#[test]
fn incomplete_inventory_preserves_per_project_findings() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();
    let project = root.join("overridden");
    write_skill(&project.join(".agents/skills/live"));
    let (skill_dir, cwd) = two_evals(root, Some(&project));
    let started = root.join("started");
    stub(
        root,
        &[
            "--append-started",
            started.to_str().unwrap(),
            "--exit",
            "37",
        ],
    );

    let stderr = prepare(root, &skill_dir, &cwd, &["--harness", "codex"]);
    let report = report(&cwd);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["class"], "codebase-sourced");
    let live: Vec<_> = findings[0]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|source| source["origin"] == "live")
        .collect();
    assert_eq!(live.len(), 2);
    let appearances: Vec<_> = live
        .iter()
        .flat_map(|source| {
            let cells = source["appearances"].as_array().unwrap();
            assert_eq!(cells.len(), 1, "{source}");
            cells
        })
        .collect();
    assert_eq!(appearances.len(), 2, "{appearances:?}");
    for condition in ["with_skill", "without_skill"] {
        assert!(
            appearances.iter().any(|appearance| {
                appearance["group"] == "g2"
                    && appearance["condition"] == condition
                    && appearance["eval_ids"] == json!(["e2"])
            }),
            "{appearances:?}"
        );
    }
    assert_eq!(report["codex_plugin_inventory"], "unsuccessful-exit");
    assert_eq!(stderr.matches(INCOMPLETE).count(), 1);
    assert_once(&started);
}

#[test]
fn rebuilding_an_iteration_replaces_codex_inventory_evidence() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();
    let (skill_dir, cwd) = setup(root, DEFAULT_EVALS);
    let live = root.join("home/.agents/skills/live");
    write_skill(&live);
    stub(root, &["--text", "not JSON"]);

    let stderr = prepare(root, &skill_dir, &cwd, &["--harness", "codex"]);
    let initial = report(&cwd);
    assert_eq!(initial["findings"][0]["skill_name"], "mr-review");

    fs::remove_dir_all(live).unwrap();
    let started = root.join("started");
    stub(
        root,
        &[
            "--append-started",
            started.to_str().unwrap(),
            "--text",
            EMPTY,
        ],
    );
    let rebuilt_stderr = prepare(
        root,
        &skill_dir,
        &cwd,
        &["--harness", "codex", "--iteration", "1"],
    );
    let rebuilt = report(&cwd);
    assert_eq!(rebuilt["findings"], json!([]), "{rebuilt}");
    assert_eq!(rebuilt["codex_plugin_inventory"], "complete");
    assert!(!rebuilt_stderr.contains(INCOMPLETE), "{rebuilt_stderr}");
    assert_once(&started);
    assert_eq!(initial["codex_plugin_inventory"], "invalid-json");
    assert_eq!(stderr.matches(INCOMPLETE).count(), 1);

    fs::create_dir_all(root.join("cline-home")).unwrap();
    let unrelated = iteration_dir(&cwd).with_file_name("iteration-2");
    fs::create_dir_all(&unrelated).unwrap();
    let sibling = unrelated.join("plugin-shadow.json");
    fs::write(&sibling, serde_json::to_vec(&initial).unwrap()).unwrap();
    prepare(
        root,
        &skill_dir,
        &cwd,
        &["--harness", "cline", "--iteration", "1"],
    );
    assert!(!iteration_dir(&cwd).join("plugin-shadow.json").exists());
    assert_eq!(read_json(&sibling), initial);
}
