//! The final contents of modified files in the evidence bundle.

use std::fs;

use serde_json::{Value, json};

use crate::core::layout;

use super::tests::{
    bundle_with, diff_json, diff_scope_json, file_json, realistic_record, write_diff_scope,
};
use super::*;

const SECTION: &str = "### Final contents of modified files";

/// A modified file whose diff record carries `content` as its final content.
fn modified(path: &str, content: Value) -> Value {
    let mut file = file_json(path, "modified", 1, 1);
    file["final_content"] = content;
    file
}

fn text_of(text: &str) -> Value {
    json!({"bytes": text.len(), "text": text})
}

/// A bundle whose environment diff lists `files` and whose patch is `patch`.
fn bundle_for_files(files: Vec<Value>, patch: &str, record: &RunRecord) -> EvidenceBundle {
    let diff = diff_json(
        "environment",
        ".",
        None,
        files,
        1,
        "diff.patch",
        patch.len(),
    );
    bundle_for_diffs(vec![diff], patch, record)
}

fn bundle_for_diffs(diffs: Vec<Value>, patch: &str, record: &RunRecord) -> EvidenceBundle {
    let temp = tempfile::TempDir::new().unwrap();
    let run_dir = layout::cell_dir(temp.path(), "add-cache", "with_skill");
    fs::create_dir_all(run_dir.join("outputs")).unwrap();
    fs::write(run_dir.join("diff.patch"), patch).unwrap();
    write_diff_scope(&run_dir, &diff_scope_json(diffs));
    bundle_with(record, &run_dir)
}

/// The two flags a bundle with one modified file carrying `content` reports.
fn flags_for(content: Value) -> (bool, bool) {
    let files = vec![modified("src/a.rs", content)];
    let bundle = bundle_for_files(files, "+x\n", &realistic_record());
    (
        bundle.reference.fields_truncated,
        bundle.reference.bundle_cap_reached,
    )
}

#[test]
fn bundle_shows_the_final_contents_of_modified_files() {
    let files = vec![
        modified("src/cache.rs", text_of("pub struct Cache;\n")),
        file_json("tests/cache.rs", "added", 5, 0),
    ];

    let bundle = bundle_for_files(files, "+patch\n", &realistic_record());

    let at = |needle: &str| {
        bundle
            .content
            .find(needle)
            .unwrap_or_else(|| panic!("{needle}"))
    };
    assert!(at("### Patch") < at(SECTION));
    assert!(at(SECTION) < at("## Conversation transcript"));
    assert!(at("#### src/cache.rs") > at(SECTION));
    assert!(bundle.content.contains("pub struct Cache;"));
    assert!(!bundle.content.contains("#### tests/cache.rs"));
}

#[test]
fn final_contents_of_another_diff_name_their_source() {
    let environment = diff_json("environment", ".", None, vec![], 0, "diff.patch", 0);
    let worktree = diff_json(
        "worktree",
        ".claude/worktrees/x",
        None,
        vec![modified("a.rs", text_of("fn a() {}\n"))],
        1,
        "diff.worktree-x.patch",
        0,
    );

    let bundle = bundle_for_diffs(vec![environment, worktree], "", &realistic_record());

    assert!(
        bundle
            .content
            .contains("#### a.rs (worktree .claude/worktrees/x)\n```text\nfn a() {}\n"),
        "{}",
        bundle.content
    );
}

#[test]
fn no_modified_text_file_means_no_final_contents_section() {
    let not_text = json!({"bytes": 3, "omitted": "not_text"});
    let without = vec![file_json("src/a.rs", "modified", 1, 1)];
    let record = realistic_record();

    let left_out = bundle_for_files(vec![modified("src/a.rs", not_text)], "+x\n", &record);
    let bare = bundle_for_files(without, "+x\n", &record);

    assert!(!left_out.content.contains("### Final contents"));
    // The paths differ per call, but the bundle has no extra bytes.
    assert_eq!(left_out.content.len(), bare.content.len());
}

#[test]
fn a_file_left_out_for_space_reports_the_bundle_cap() {
    let patch = "+patch line\n".repeat(50_000);
    let files = (0..8)
        .map(|n| modified(&format!("src/f{n}.rs"), text_of(&"x".repeat(15_000))))
        .collect();

    let bundle = bundle_for_files(files, &patch, &realistic_record());

    assert!(bundle.content.contains("omitted for bundle space"));
    assert!(bundle.reference.bundle_cap_reached);
    assert!(!bundle.reference.fields_truncated);
    assert!(bundle.content.len() <= EVIDENCE_BUNDLE_BYTE_LIMIT);
}

#[test]
fn a_capture_time_cap_sets_fields_truncated_but_not_the_bundle_cap() {
    for omitted in ["too_large", "run_cap"] {
        assert_eq!(
            flags_for(json!({"bytes": 20_000, "omitted": omitted})),
            (true, false),
            "{omitted}"
        );
    }
}

#[test]
fn not_text_omissions_do_not_set_fields_truncated() {
    assert_eq!(
        flags_for(json!({"bytes": 3, "omitted": "not_text"})),
        (false, false)
    );
}
