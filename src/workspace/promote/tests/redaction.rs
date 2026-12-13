use super::*;

const NOTE: &str = "Local paths in these files are written with placeholders";

/// Promotion rewrites the local paths and the user name in every file it writes, and leaves the
/// iteration's own files — the ones judges read — as they were.
#[test]
fn promoted_files_carry_no_local_paths() {
    let f = fixture(2);
    let home = f.workspace_root.parent().unwrap().join("home").join("alex");
    let workspace = f.workspace_root.display().to_string();
    let home_text = home.display().to_string();
    let ls = "-rw-r--r--  1 alex  staff  120 Dec 12 10:01 notes.txt";
    let body = format!(
        "{workspace}/mr-review/iteration-2/e1/k1/run.json\n{home_text}/.config/tool\n{ls}\n"
    );
    write(&f.iteration_dir.join("conditions.json"), CONDITIONS);
    let benchmark = serde_json::json!({
        "run": format!("{workspace}/mr-review/iteration-2"),
        "home": home_text,
    });
    write(
        &f.iteration_dir.join("benchmark.json"),
        &benchmark.to_string(),
    );
    let cell = layout::cell_dir(&f.iteration_dir, "e1", "with_skill");
    let grading = serde_json::json!({ "rationale": body });
    write(&cell.join("grading.json"), &grading.to_string());
    write(&cell.join("judge-evidence.md"), &body);

    let mut options = opts(&f, 2);
    options.home = Some(&home);
    let result = promote_baseline(&options).unwrap();
    let baseline = &result.baseline_dir;

    let promoted: Vec<(&str, String)> = [
        "benchmark.json",
        "grading/e1__with_skill.json",
        "evidence/e1__with_skill.md",
    ]
    .iter()
    .map(|name| (*name, fs::read_to_string(baseline.join(name)).unwrap()))
    .collect();
    for (name, text) in &promoted {
        assert!(!text.contains(&workspace), "{name} kept the workspace path");
        assert!(!text.contains(&home_text), "{name} kept the home path");
        assert!(!text.contains("alex"), "{name} kept the user name");
    }
    assert!(promoted[0].1.contains("<workspace>/mr-review/iteration-2"));
    assert!(promoted[0].1.contains("<home>"));
    for (name, text) in &promoted[1..] {
        assert!(
            text.contains("<workspace>/mr-review/iteration-2/e1/k1/run.json"),
            "{name}"
        );
        assert!(text.contains("<home>/.config/tool"), "{name}");
        assert!(text.contains("1 <user>  staff  120"), "{name}");
    }

    let provenance = fs::read_to_string(baseline.join("BASELINE.md")).unwrap();
    assert!(provenance.contains(NOTE));
    assert!(!provenance.contains(&workspace));
    let notes = fs::read_to_string(baseline.join("NOTES.md")).unwrap();
    assert!(notes.starts_with("# Notes"));

    let kept = fs::read_to_string(f.iteration_dir.join("benchmark.json")).unwrap();
    assert!(kept.contains(&workspace));
    assert!(
        fs::read_to_string(cell.join("judge-evidence.md"))
            .unwrap()
            .contains(&home_text)
    );
}

/// The recorded suite, skill and codebase directories are roots too.
#[test]
fn recorded_sources_are_replaced_in_the_provenance_table() {
    let f = fixture(1);
    let skill = f.skill_subdir.display().to_string();
    let codebase = f.skill_subdir.parent().unwrap().join("repo");
    fs::create_dir_all(&codebase).unwrap();
    let codebase_text = codebase.display().to_string();
    let mut conditions: Value = serde_json::from_str(CONDITIONS).unwrap();
    conditions["skill_source"] = serde_json::json!({
        "kind": "path", "source": skill, "resolved_path": skill, "branch": "main"
    });
    conditions["codebases"] = serde_json::json!([{
        "kind": "path", "source": codebase_text, "resolved_path": codebase_text,
        "branch": "main", "host_local": true, "evals": ["e1"]
    }]);
    write(
        &f.iteration_dir.join("conditions.json"),
        &conditions.to_string(),
    );
    write(&f.iteration_dir.join("benchmark.json"), "{}");

    let result = promote_baseline(&opts(&f, 1)).unwrap();

    let provenance = fs::read_to_string(result.baseline_dir.join("BASELINE.md")).unwrap();
    assert!(
        provenance.contains("| Skill source | <skill> |"),
        "{provenance}"
    );
    assert!(
        provenance.contains("| Codebase | <codebase> "),
        "{provenance}"
    );
    assert!(!provenance.contains(&skill));
}
