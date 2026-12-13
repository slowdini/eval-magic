//! What a bundle holds: task, diff, conversation, tools, timing and the outputs manifest.

use super::*;

#[test]
fn bundle_contains_task_diff_conversation_tools_and_provenance() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs/turn-1")).unwrap();
    let patch = "diff --git a/src/cache.rs b/src/cache.rs\n+pub struct Cache;\n";
    fs::write(run_dir.join("diff.patch"), patch).unwrap();
    fs::write(
        run_dir.join("diff-scope.json"),
        serde_json::to_string(&diff_scope_json(vec![diff_json(
            "environment",
            ".",
            None,
            vec![
                file_json("src/cache.rs", "modified", 12, 3),
                file_json("tests/cache.rs", "added", 5, 0),
            ],
            4,
            "diff.patch",
            patch.len(),
        )]))
        .unwrap(),
    )
    .unwrap();

    let run_record_path = run_dir.join("run.json");
    let outputs_dir = run_dir.join("outputs");
    let bundle_path = run_dir.join("judge-evidence.md");
    let bundle = build_evidence_bundle(
        &realistic_record(),
        &run_record_path,
        &outputs_dir,
        &bundle_path,
    )
    .unwrap();

    for expected in [
        "Fields truncated: false",
        "Bundle cap reached: false",
        "Eval: `add-cache`",
        "Status: `completed`",
        "https://example.test/service.git",
        "abc123def456",
        "## Diff evidence",
        "2 files, +17/-3 lines, 4 hunks",
        "src/cache.rs",
        "tests/cache.rs",
        "+pub struct Cache;",
        "## Conversation transcript",
        "round 1 user",
        "Should eviction be LRU?",
        "[tool 1: Read]",
        "## Tool invocation summary",
        "2 invocation(s)",
        "cargo test cache",
        "test result: ok",
    ] {
        assert!(bundle.content.contains(expected), "missing {expected:?}");
    }
}

/// The judge must not learn which arm produced the run, so the bundle never
/// states the condition or the resolved skill source. The bundle prints the
/// artifact paths it is given; the cell directory in them is named by the
/// condition's blind key, which
/// `judge_task_paths_and_prompt_name_the_blind_key_and_never_the_condition`
/// (`tests/cli/grade/blind_cell_paths.rs`) pins. This test pins only the
/// labelled lines.
#[test]
fn bundle_does_not_state_the_condition_or_the_skill_source() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs/turn-1")).unwrap();
    let bundle = build_evidence_bundle(
        &realistic_record(),
        &run_dir.join("run.json"),
        &run_dir.join("outputs"),
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap();

    for line in bundle.content.lines() {
        assert!(!line.contains("Condition:"), "condition leaked: {line:?}");
        assert!(
            !line.contains("Skill source"),
            "skill source leaked: {line:?}"
        );
    }
    assert!(
        !bundle.content.contains("skills/tdd"),
        "skill source path leaked: {}",
        bundle.content
    );
}

fn timing_line(content: &str) -> &str {
    content
        .lines()
        .find(|line| line.starts_with("- Timing:"))
        .expect("bundle has a timing line")
}

#[test]
fn timing_line_reports_the_values_in_timing_json() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    fs::write(
            run_dir.join("timing.json"),
            r#"{"total_tokens": 1234, "duration_ms": 56789, "token_source": "transcript", "duration_source": "runner"}"#,
        )
        .unwrap();

    let bundle = build_evidence_bundle(
        &realistic_record(),
        &run_dir.join("run.json"),
        &run_dir.join("outputs"),
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap();

    assert_eq!(
        timing_line(&bundle.content),
        "- Timing: 56789 ms; tokens: 1234"
    );
}

#[test]
fn timing_line_is_unavailable_only_when_timing_json_is_absent() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();

    let bundle = build_evidence_bundle(
        &realistic_record(),
        &run_dir.join("run.json"),
        &run_dir.join("outputs"),
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap();

    assert_eq!(
        timing_line(&bundle.content),
        "- Timing: unavailable ms; tokens: unavailable"
    );
}

#[test]
fn an_unparseable_timing_json_is_an_error_not_unavailable() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    fs::write(run_dir.join("timing.json"), "{not json").unwrap();

    let result = build_evidence_bundle(
        &realistic_record(),
        &run_dir.join("run.json"),
        &run_dir.join("outputs"),
        &run_dir.join("judge-evidence.md"),
    );

    assert!(result.is_err(), "a corrupt timing.json must surface");
}

fn outputs_entry(content: &str) -> Option<&str> {
    content
        .lines()
        .find(|line| line.starts_with("- Raw harness outputs:"))
}

#[test]
fn manifest_names_the_outputs_directory_by_bare_name() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    let outputs_dir = run_dir.join("outputs");
    fs::create_dir_all(&outputs_dir).unwrap();

    let bundle = build_evidence_bundle(
        &realistic_record(),
        &run_dir.join("run.json"),
        &outputs_dir,
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap();

    assert_eq!(
        outputs_entry(&bundle.content),
        Some("- Raw harness outputs: outputs")
    );
}

#[test]
fn manifest_omits_the_outputs_entry_when_the_directory_is_missing() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(&run_dir).unwrap();

    let bundle = build_evidence_bundle(
        &realistic_record(),
        &run_dir.join("run.json"),
        &run_dir.join("outputs"),
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap();

    assert_eq!(outputs_entry(&bundle.content), None);
}

/// Every line of the manifest, in order, by bare file name: the bundle, the run record and the
/// outputs directory are deliberately passed at paths other than their usual ones, so a manifest
/// that printed them would differ. The patch lines come from `diff-scope.json`, one per captured
/// diff, the environment's unlabelled. The last bullet says where the named files are.
#[test]
fn the_manifest_lists_its_files_in_order_by_bare_name() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    let outputs_dir = run_dir.join("harness-outputs");
    fs::create_dir_all(&outputs_dir).unwrap();
    let env_patch = "diff --git a/NOTES.md b/NOTES.md\n+env-line\n";
    let worktree_patch = "diff --git a/src/cache.rs b/src/cache.rs\n+wt-line\n";
    fs::write(run_dir.join("diff.patch"), env_patch).unwrap();
    fs::write(
        run_dir.join("diff.worktree-add-cache.patch"),
        worktree_patch,
    )
    .unwrap();
    write_diff_scope(
        &run_dir,
        &diff_scope_json(vec![
            diff_json(
                "environment",
                ".",
                Some("main"),
                vec![file_json("NOTES.md", "modified", 1, 0)],
                1,
                "diff.patch",
                env_patch.len(),
            ),
            diff_json(
                "worktree",
                ".claude/worktrees/add-cache",
                Some("worktree-add-cache"),
                vec![file_json("src/cache.rs", "added", 1, 0)],
                1,
                "diff.worktree-add-cache.patch",
                worktree_patch.len(),
            ),
        ]),
    );
    let run_record_path = run_dir.join("run.json");
    let bundle_path = temp.path().join("bundles").join("judge-evidence.md");

    let bundle = build_evidence_bundle(
        &realistic_record(),
        &run_record_path,
        &outputs_dir,
        &bundle_path,
    )
    .unwrap();

    let after_heading = bundle
        .content
        .split_once("## Artifact manifest\n\n")
        .expect("bundle has an artifact manifest")
        .1;
    let manifest = after_heading
        .split_once("\n\n## ")
        .expect("a section follows the manifest")
        .0;
    let expected = [
        "- This bounded bundle: judge-evidence.md",
        "- Run record: judge-run.json",
        "- Diff metrics and file list: diff-scope.json",
        "- Complete captured patch: diff.patch",
        "- Complete captured patch, worktree .claude/worktrees/add-cache: diff.worktree-add-cache.patch",
        "- Raw harness outputs: outputs",
        "- The files above are in your working directory.",
    ]
    .join("\n");
    assert_eq!(manifest, expected);
}

/// A judge reads the manifest from its own working directory, so no line may name a location:
/// each entry is `- {label}: {name}` and the name is one path component.
#[test]
fn manifest_names_files_by_bare_name() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();

    let bundle = build_evidence_bundle(
        &realistic_record(),
        &run_dir.join("run.json"),
        &run_dir.join("outputs"),
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap();

    let manifest = bundle
        .content
        .split_once("## Artifact manifest\n\n")
        .expect("bundle has an artifact manifest")
        .1
        .split_once("\n\n## ")
        .expect("a section follows the manifest")
        .0;
    let (entries, last) = manifest
        .rsplit_once('\n')
        .expect("a manifest has several lines");
    assert_eq!(last, "- The files above are in your working directory.");
    for line in entries.lines() {
        let (label, name) = line
            .strip_prefix("- ")
            .and_then(|rest| rest.split_once(": "))
            .unwrap_or_else(|| panic!("not a `- label: name` line: {line:?}"));
        assert!(!label.is_empty());
        assert!(
            !name.contains('/') && !name.contains('\\'),
            "a manifest names a file, not a path: {line:?}"
        );
    }
    assert!(
        !bundle
            .content
            .contains(&temp.path().to_string_lossy().into_owned()),
        "the bundle names no directory of the cell"
    );
}
