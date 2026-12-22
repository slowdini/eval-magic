//! What a bundle holds: task, diff, conversation, tools and the artifact manifest.

use super::*;

#[test]
fn bundle_contains_task_diff_conversation_tools_and_provenance() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(&run_dir).unwrap();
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

    let bundle = bundle_with(&realistic_record(), &run_dir);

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

/// Naming the condition or the skill source would tell the judge which arm produced the run.
#[test]
fn bundle_does_not_state_the_condition_or_the_skill_source() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(&run_dir).unwrap();
    let bundle = bundle_with(&realistic_record(), &run_dir);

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

/// A real run's duration and token count sit in `timing.json` beside its record. A calibration
/// fixture has neither, so a bundle that printed them would tell the two apart.
#[test]
fn the_bundle_has_no_timing_line_even_when_timing_json_exists() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(
            run_dir.join("timing.json"),
            r#"{"total_tokens": 1234, "duration_ms": 56789, "token_source": "transcript", "duration_source": "runner"}"#,
        )
        .unwrap();

    let bundle = bundle_with(&realistic_record(), &run_dir);

    assert!(!bundle.content.contains("Timing"), "{}", bundle.content);
    assert!(!bundle.content.contains("56789"), "{}", bundle.content);
}

#[test]
fn a_plan_without_an_artifact_path_keeps_only_the_plan_from_cell_outputs() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    let outputs_dir = run_dir.join("outputs");
    fs::create_dir_all(&outputs_dir).unwrap();
    let plan = "Evict the least recently used item first.";
    fs::write(outputs_dir.join("plan.md"), plan).unwrap();
    let record = record_with_plan(None);

    write_judge_plan(&record, &run_dir, None).unwrap();
    let bundle = bundle_with(&record, &run_dir);

    assert_eq!(fs::read_to_string(run_dir.join("plan.md")).unwrap(), plan);
    assert!(bundle.content.contains(plan));
    assert!(bundle.content.contains("- Complete plan: plan.md"));
    assert!(!bundle.content.contains("Raw harness outputs"));
}

/// The manifest names the bundle and run record by bare name even when their paths differ
/// from the names in the judge's directory. Each captured diff has a patch entry.
#[test]
fn the_manifest_lists_its_files_in_order_by_bare_name() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(&run_dir).unwrap();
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

    let bundle =
        build_evidence_bundle(&realistic_record(), &run_record_path, &bundle_path).unwrap();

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
    fs::create_dir_all(&run_dir).unwrap();

    let bundle = bundle_with(&realistic_record(), &run_dir);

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

#[test]
fn planning_evidence_is_bounded_and_blinded() {
    let dir = tempfile::tempdir().unwrap();
    let mut run = realistic_record();
    let historical = bundle_with(&run, dir.path());
    assert!(!historical.content.contains("## Planning observations"));
    let event = |kind, line| {
        json!({
            "kind":kind,"actor":"agent","round":1,"source":"transcript","line":line,"order":"known",
            "call_id":"private-call-id","session_id":"private-session-id","interaction_id":"private-link",
            "text":"private suite regex and arm marker"
        })
    };
    let mut draft = event("plan_revision", 3);
    draft["artifact_path"] = json!("/private/worktree/plan.md");
    draft["scope"] = json!("plan");
    draft["outcome"] = json!("succeeded");
    let mut events = vec![event("transition_attempt", 1), draft];
    events.extend((4..600).map(|line| event("reply", line)));
    run.observations = Some(serde_json::from_value(json!({
        "reader":{"harness":"claude-code","version":"fixture","effective_digest":"private-reader",
                  "events_filename":"private-events.jsonl","primary":"claude-stream-json"},
        "events":events,"rounds":[{"round":1,"switch_control":"user_only","coverage":{
            "plan_approved":{"status":"gap","reason":"interrupted","source":"transcript","from_line":600}
        }}]
    })).unwrap());
    let path = write_judge_run_record(&run, dir.path()).unwrap();
    let bundle = build_evidence_bundle(&run, &path, &dir.path().join("judge-evidence.md")).unwrap();
    let summary = bundle
        .content
        .split("## Planning observations")
        .nth(1)
        .unwrap();
    let judge: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let link = judge["observations"]["events"][0]["call_id"]
        .as_str()
        .unwrap();
    for fact in [
        "events[0]",
        "events[1]",
        "transition_attempt",
        "plan_revision",
        "interrupted",
        "line 600",
        "user_only",
        link,
    ] {
        assert!(summary.contains(fact), "missing {fact}");
    }
    for private in [
        "private-call-id",
        "private-session-id",
        "private-link",
        "private-reader",
        "/private/",
        "private suite regex",
        "with_skill",
        "passed",
    ] {
        assert!(!summary.contains(private), "leaked {private}");
    }
    assert!(bundle.reference.fields_truncated);
    assert!(bundle.content.len() <= EVIDENCE_BUNDLE_BYTE_LIMIT);
    assert_eq!(bundle.reference.bytes, bundle.content.len());
    run.observations = None;
    assert_eq!(bundle_with(&run, dir.path()).content, historical.content);
}
