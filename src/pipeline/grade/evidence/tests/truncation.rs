//! Keeping a bundle inside its byte budget.

use super::*;

#[test]
fn oversized_bundle_is_bounded_marked_utf8_safe_and_keeps_each_sections_tail() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "large", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();

    let patch = format!(
        "PATCH-BEGIN\n```diff\n{}PATCH-END\n",
        "+changed éééé\n".repeat(10_000)
    );
    fs::write(run_dir.join("diff.patch"), &patch).unwrap();
    let files = (0..600)
        .map(|index| {
            file_json(
                &format!("src/very-long-component-{index:04}/implementation.rs"),
                "modified",
                10,
                2,
            )
        })
        .collect::<Vec<_>>();
    fs::write(
        run_dir.join("diff-scope.json"),
        serde_json::to_string(&diff_scope_json(vec![diff_json(
            "environment",
            ".",
            None,
            files,
            600,
            "diff.patch",
            patch.len(),
        )]))
        .unwrap(),
    )
    .unwrap();

    let mut record = realistic_record();
    record.prompt = format!(
        "PROMPT-BEGIN\n```text\n{}PROMPT-END",
        "prompt é\n".repeat(4_000)
    );
    record.final_message = format!("FINAL-BEGIN\n{}FINAL-END", "final é\n".repeat(4_000));
    record.conversation.as_mut().unwrap().events = vec![
        ConversationEvent::UserMessage {
            ordinal: 0,
            round: 1,
            text: format!(
                "CONVERSATION-BEGIN\n{}CONVERSATION-END",
                "conversation é\n".repeat(4_000)
            ),
            origin: None,
            mode: None,
        },
        ConversationEvent::AssistantMessage {
            ordinal: 1,
            round: 1,
            text: "done".to_string(),
        },
    ];
    record.tool_invocations = vec![ToolInvocation {
        name: "HugeTool".to_string(),
        args: Some(json!({
            "text": format!("ARGS-BEGIN {} ARGS-END", "args-é ".repeat(2_000))
        })),
        ordinal: 0,
        result: Some(json!(format!(
            "RESULT-BEGIN {} RESULT-END",
            "result-é ".repeat(2_000)
        ))),
    }];

    let run_record_path = run_dir.join("run.json");
    let bundle = build_evidence_bundle(
        &record,
        &run_record_path,
        &run_dir.join("outputs"),
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap();

    assert!(bundle.content.len() <= EVIDENCE_BUNDLE_BYTE_LIMIT);
    assert_eq!(bundle.reference.bytes, bundle.content.len());
    assert!(bundle.reference.fields_truncated);
    assert!(bundle.reference.bundle_cap_reached);
    assert!(
        bundle
            .content
            .contains(&format!("- Evidence bytes: {}", bundle.content.len()))
    );
    assert!(bundle.content.contains("- Fields truncated: true"));
    assert!(bundle.content.contains("- Bundle cap reached: true"));
    assert!(!bundle.content.contains("Evidence truncated"));
    assert!(bundle.content.matches("[eval-magic]").count() >= 6);
    assert!(bundle.content.contains("omitted"));
    for retained in [
        "PROMPT-BEGIN",
        "PROMPT-END",
        "FINAL-BEGIN",
        "FINAL-END",
        "PATCH-BEGIN",
        "PATCH-END",
        "CONVERSATION-BEGIN",
        "CONVERSATION-END",
        "ARGS-BEGIN",
        "ARGS-END",
        "RESULT-BEGIN",
        "RESULT-END",
        "src/very-long-component-0000/implementation.rs",
        "src/very-long-component-0599/implementation.rs",
    ] {
        assert!(
            bundle.content.contains(retained),
            "missing tail-safe {retained}"
        );
    }
    assert!(
        bundle.content.contains("````text"),
        "an embedded triple fence cannot close the generated prompt fence"
    );
    assert!(
        !bundle.content.contains('\u{fffd}'),
        "UTF-8 truncation never inserts replacement characters"
    );
}

/// A long tool argument stays whole while the bundle has room, and neither
/// flag reports it.
#[test]
fn a_long_tool_argument_stays_whole_when_the_bundle_has_room() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    let command = "x".repeat(2_000);
    let mut record = realistic_record();
    record.tool_invocations = vec![ToolInvocation {
        name: "Bash".to_string(),
        args: Some(json!({"command": command})),
        ordinal: 0,
        result: Some(json!("ok")),
    }];

    let bundle = build_evidence_bundle(
        &record,
        &run_dir.join("run.json"),
        &run_dir.join("outputs"),
        &run_dir.join("judge-evidence.md"),
    )
    .unwrap();

    assert!(bundle.content.contains(&command));
    assert!(!bundle.content.contains("Shortened to fit"));
    assert!(bundle.content.contains("- Fields truncated: false"));
    assert!(bundle.content.contains("- Bundle cap reached: false"));
    assert!(!bundle.reference.fields_truncated);
    assert!(!bundle.reference.bundle_cap_reached);
}

fn bash_invocations(count: u32, result_bytes: usize) -> Vec<ToolInvocation> {
    (0..count)
        .map(|ordinal| ToolInvocation {
            name: "Bash".to_string(),
            args: Some(json!({"command": format!("echo {ordinal}")})),
            ordinal,
            result: Some(json!("x".repeat(result_bytes))),
        })
        .collect()
}

/// A tool log shortened to fit is the bundle running out of space, not a
/// field exceeding its own limit.
#[test]
fn a_tool_cut_reports_the_bundle_cap_but_not_fields_truncated() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    let mut record = realistic_record();
    record.tool_invocations = bash_invocations(120, 6_000);

    let bundle = bundle_with(&record, &run_dir);

    assert!(bundle.reference.bundle_cap_reached);
    assert!(!bundle.reference.fields_truncated);
    assert!(bundle.content.contains("- Bundle cap reached: true"));
    assert!(bundle.content.contains("- Fields truncated: false"));
    assert!(
        bundle
            .content
            .contains("Shortened to fit the bundle: results over ")
    );
    assert!(bundle.content.contains("echo 0"));
    assert!(bundle.content.contains("echo 119"));
    assert!(bundle.content.len() <= EVIDENCE_BUNDLE_BYTE_LIMIT);
}

/// The patches and the tool log share the space left, so a huge patch is cut
/// to its fair share while a log under its own fair share keeps everything.
#[test]
fn a_huge_patch_does_not_flatten_a_tool_log_that_fits_its_share() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    let huge: String = (0..30_000)
        .map(|n| format!("+huge patch line {n:06}\n"))
        .collect();
    assert!(huge.len() >= 600_000);
    fs::write(run_dir.join("diff.patch"), &huge).unwrap();
    write_diff_scope(
        &run_dir,
        &diff_scope_json(vec![diff_json(
            "environment",
            ".",
            None,
            vec![file_json("huge.txt", "added", 30_000, 0)],
            1,
            "diff.patch",
            huge.len(),
        )]),
    );
    let mut record = realistic_record();
    record.tool_invocations = bash_invocations(40, 900);

    let bundle = bundle_with(&record, &run_dir);

    let tools_at = bundle.content.find("## Tool invocation summary").unwrap();
    let tools = &bundle.content[tools_at..];
    assert!(!tools.contains("Shortened to fit"), "{tools}");
    assert!(!tools.contains("[eval-magic]"));
    assert!(tools.contains(&"x".repeat(900)));
    assert!(tools.contains("echo 39"));
    let patch_at = bundle.content.find("### Patch").unwrap();
    assert!(bundle.content[patch_at..tools_at].contains("[eval-magic]"));
    assert!(bundle.reference.bundle_cap_reached);
    assert!(!bundle.reference.fields_truncated);
    assert!(bundle.content.len() <= EVIDENCE_BUNDLE_BYTE_LIMIT);
}

/// A patch under its fair share stays whole however large the log is; the
/// log is what gives way.
#[test]
fn a_huge_log_does_not_hide_the_patch() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    let patch = format!("PATCH-BEGIN\n{}PATCH-END\n", "+patch line\n".repeat(2_000));
    fs::write(run_dir.join("diff.patch"), &patch).unwrap();
    write_diff_scope(
        &run_dir,
        &diff_scope_json(vec![diff_json(
            "environment",
            ".",
            None,
            vec![file_json("patch.txt", "added", 2_000, 0)],
            1,
            "diff.patch",
            patch.len(),
        )]),
    );
    let mut record = realistic_record();
    record.tool_invocations = bash_invocations(400, 6_000);

    let bundle = bundle_with(&record, &run_dir);

    assert!(bundle.content.contains("PATCH-BEGIN"));
    assert!(bundle.content.contains("PATCH-END"));
    assert!(
        bundle
            .content
            .contains("Shortened to fit the bundle: results over ")
    );
    assert!(bundle.content.len() <= EVIDENCE_BUNDLE_BYTE_LIMIT);
}

#[test]
fn fenced_sections_choose_a_non_colliding_fallback_fence() {
    let content = format!("{}\n~~~\ntail", "`".repeat(5_000));
    let rendered = bounded_fenced("text", &content, 8 * 1024, "/work/run.json");

    assert!(rendered.content.starts_with("~~~~text\n"));
    assert!(rendered.content.ends_with("\n~~~~"));
    assert!(rendered.content.contains("\n~~~\n"));
}

#[test]
fn excerpt_marker_never_exceeds_a_tiny_budget() {
    let rendered = bounded_excerpt(
        &"évidence ".repeat(100),
        32,
        &format!("/work/{}", "very-long-source/".repeat(100)),
    );

    assert!(rendered.truncated);
    assert!(rendered.content.len() <= 32);
    assert!(!rendered.content.contains('\u{fffd}'));
}

/// A judge reads a truncation marker from inside its own directory, so the marker names the file
/// there rather than the location the original lives at.
#[test]
fn truncation_markers_name_the_file_not_its_path() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    let mut record = realistic_record();
    record.prompt = format!("PROMPT-BEGIN\n{}PROMPT-END", "prompt line\n".repeat(2_000));
    record.final_message = format!("FINAL-BEGIN\n{}FINAL-END", "final line\n".repeat(2_000));
    record.conversation.as_mut().unwrap().events = vec![
        ConversationEvent::UserMessage {
            ordinal: 0,
            round: 1,
            text: "short".to_string(),
            origin: None,
            mode: None,
        },
        ConversationEvent::AssistantMessage {
            ordinal: 1,
            round: 1,
            text: format!("ASSISTANT-BEGIN\n{}", "assistant line\n".repeat(1_000)),
        },
    ];
    let long_path = "src/very-long-changed-file-name/".repeat(20);
    let files = (0..200)
        .map(|index| file_json(&format!("{long_path}file-{index:04}.rs"), "modified", 1, 1))
        .collect::<Vec<_>>();
    fs::write(run_dir.join("diff.patch"), "+a\n").unwrap();
    write_diff_scope(
        &run_dir,
        &diff_scope_json(vec![diff_json(
            "environment",
            ".",
            None,
            files,
            1,
            "diff.patch",
            4,
        )]),
    );

    let bundle = bundle_with(&record, &run_dir);

    assert!(bundle.reference.fields_truncated);
    let markers: Vec<&str> = bundle
        .content
        .lines()
        .filter(|line| line.contains("full source:") || line.contains("full text:"))
        .collect();
    assert!(
        markers.len() >= 4,
        "prompt, final message, conversation event and changed files are all marked: {markers:#?}"
    );
    for marker in &markers {
        assert!(
            marker.contains("full source: judge-run.json")
                || marker.contains("full source: diff-scope.json"),
            "a marker names its file: {marker:?}"
        );
    }
    assert!(
        !bundle.content.contains("/judge-run.json"),
        "no path leads to the run record"
    );
    assert!(
        !bundle.content.contains("/diff-scope.json"),
        "no path leads to the diff metrics"
    );
}

/// The captured patch is named by its own file name in the marker that cuts it, for the legacy
/// single patch and for each patch a diff-scope record names.
#[test]
fn a_patch_marker_names_the_patch_file_not_its_path() {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    let huge = |marker: &str| -> String {
        (0..30_000)
            .map(|n| format!("+{marker} patch line {n:06}\n"))
            .collect()
    };
    let env_patch = huge("env");
    let worktree_patch = huge("wt");
    fs::write(run_dir.join("diff.patch"), &env_patch).unwrap();
    fs::write(
        run_dir.join("diff.worktree-add-cache.patch"),
        &worktree_patch,
    )
    .unwrap();
    write_diff_scope(
        &run_dir,
        &diff_scope_json(vec![
            diff_json(
                "environment",
                ".",
                None,
                vec![file_json("env.txt", "added", 30_000, 0)],
                1,
                "diff.patch",
                env_patch.len(),
            ),
            diff_json(
                "worktree",
                ".claude/worktrees/add-cache",
                None,
                vec![file_json("wt.txt", "added", 30_000, 0)],
                1,
                "diff.worktree-add-cache.patch",
                worktree_patch.len(),
            ),
        ]),
    );

    let bundle = bundle_with(&realistic_record(), &run_dir);

    assert!(bundle.reference.bundle_cap_reached);
    assert!(
        bundle.content.contains("full source: diff.patch"),
        "the environment patch marker"
    );
    assert!(
        bundle
            .content
            .contains("full source: diff.worktree-add-cache.patch"),
        "the worktree patch marker"
    );
    assert!(!bundle.content.contains("/diff.patch"));
    assert!(!bundle.content.contains("/diff.worktree-add-cache.patch"));
}
