//! The diff record read from a supplied patch.

use super::*;
use crate::validation::{SchemaName, validate_against_schema};

const ADDED_FILE: &str = "\
diff --git a/new.txt b/new.txt
new file mode 100644
index 0000000..e69de29
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+one
+two
";

const TWO_HUNKS: &str = "\
diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,3 +1,4 @@
 keep
-old
+new
+extra
 keep
@@ -10,2 +11,1 @@
 keep
-gone
";

fn environment(record: &DiffScopeRecord) -> &DiffRecord {
    assert_eq!(record.diffs.len(), 1);
    &record.diffs[0]
}

fn changed(path: &str, status: ChangeStatus, added: u64, removed: u64) -> ChangedFile {
    ChangedFile {
        path: path.to_string(),
        status,
        lines_added: added,
        lines_removed: removed,
        final_content: None,
    }
}

fn metrics(files: u64, added: u64, removed: u64, hunks: u64) -> DiffScopeMetrics {
    DiffScopeMetrics {
        files_touched: files,
        lines_added: added,
        lines_removed: removed,
        hunks,
    }
}

#[test]
fn patch_fixture_counts_an_added_file() {
    let (record, bytes) = diff_scope_from_patch(ADDED_FILE);

    let diff = environment(&record);
    assert_eq!(diff.files, [changed("new.txt", ChangeStatus::Added, 2, 0)]);
    assert_eq!(diff.metrics, metrics(1, 2, 0, 1));
    assert_eq!(record.metrics, metrics(1, 2, 0, 1));
    assert_eq!(bytes, ADDED_FILE.as_bytes());
    assert_eq!(
        diff.patch,
        PatchRecord {
            path: "diff.patch".to_string(),
            bytes: ADDED_FILE.len() as u64,
            truncated: false,
        }
    );
}

#[test]
fn patch_fixture_counts_a_modified_file_with_two_hunks() {
    let (record, _) = diff_scope_from_patch(TWO_HUNKS);

    let diff = environment(&record);
    assert_eq!(
        diff.files,
        [changed("src/a.rs", ChangeStatus::Modified, 2, 2)]
    );
    assert_eq!(diff.metrics, metrics(1, 2, 2, 2));
}

#[test]
fn patch_fixture_reads_a_deleted_file_path_from_the_old_side() {
    let patch = "\
diff --git a/old.txt b/old.txt
deleted file mode 100644
index e69de29..0000000
--- a/old.txt
+++ /dev/null
@@ -1,2 +0,0 @@
-a
-b
";

    let (record, _) = diff_scope_from_patch(patch);

    let diff = environment(&record);
    assert_eq!(
        diff.files,
        [changed("old.txt", ChangeStatus::Deleted, 0, 2)]
    );
    assert_eq!(diff.metrics, metrics(1, 0, 2, 1));
}

#[test]
fn patch_fixture_keeps_several_files_in_patch_order() {
    let patch = format!("{TWO_HUNKS}{ADDED_FILE}");

    let (record, _) = diff_scope_from_patch(&patch);

    let diff = environment(&record);
    let paths: Vec<&str> = diff.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, ["src/a.rs", "new.txt"]);
    assert_eq!(diff.metrics, metrics(2, 4, 2, 3));
}

#[test]
fn a_removed_line_that_looks_like_a_header_is_content() {
    // The removed line is "-- x" and the added line is "++ y": inside a hunk, the characters
    // `---` and `+++` are a prefix and the content after it, never a file header.
    let patch = "\
diff --git a/f.txt b/f.txt
--- a/f.txt
+++ b/f.txt
@@ -1,2 +1,2 @@
--- x
+++ y
 keep
";

    let (record, _) = diff_scope_from_patch(patch);

    let diff = environment(&record);
    assert_eq!(diff.files, [changed("f.txt", ChangeStatus::Modified, 1, 1)]);
    assert_eq!(diff.metrics, metrics(1, 1, 1, 1));
}

#[test]
fn a_no_newline_marker_is_not_a_content_line() {
    let patch = "\
--- a/f.txt
+++ b/f.txt
@@ -1 +1 @@
-old
\\ No newline at end of file
+new
\\ No newline at end of file
";

    let (record, _) = diff_scope_from_patch(patch);

    assert_eq!(
        environment(&record).files,
        [changed("f.txt", ChangeStatus::Modified, 1, 1)]
    );
}

#[test]
fn a_blank_context_line_inside_a_hunk_is_context() {
    // An editor strips the single space of an empty context line.
    let patch = "\
--- a/f.txt
+++ b/f.txt
@@ -1,3 +1,3 @@
 a

-b
+c
";

    let (record, _) = diff_scope_from_patch(patch);

    assert_eq!(
        environment(&record).files,
        [changed("f.txt", ChangeStatus::Modified, 1, 1)]
    );
}

#[test]
fn patch_fixture_reads_plain_unified_diff_output() {
    let patch = "\
--- a.txt\t2020-01-01 10:00:00.000000000 +0000
+++ b.txt\t2020-01-02 10:00:00.000000000 +0000
@@ -1 +1 @@
-x
+y
--- c.txt\t2020-01-01 10:00:00.000000000 +0000
+++ d.txt\t2020-01-02 10:00:00.000000000 +0000
@@ -1,2 +1,2 @@
 same
-p
+q
";

    let (record, _) = diff_scope_from_patch(patch);

    let diff = environment(&record);
    assert_eq!(
        diff.files,
        [
            changed("b.txt", ChangeStatus::Modified, 1, 1),
            changed("d.txt", ChangeStatus::Modified, 1, 1),
        ]
    );
    assert_eq!(diff.metrics, metrics(2, 2, 2, 2));
}

#[test]
fn a_file_without_header_lines_is_named_by_its_diff_line() {
    let patch = "\
diff --git a/old-name.txt b/new-name.txt
similarity index 100%
rename from old-name.txt
rename to new-name.txt
diff --git a/logo.png b/logo.png
index 1111111..2222222 100644
Binary files a/logo.png and b/logo.png differ
";

    let (record, _) = diff_scope_from_patch(patch);

    assert_eq!(
        environment(&record).files,
        [
            changed("new-name.txt", ChangeStatus::Modified, 0, 0),
            changed("logo.png", ChangeStatus::Modified, 0, 0),
        ]
    );
}

#[test]
fn an_empty_patch_has_no_files_and_zero_bytes() {
    let (record, bytes) = diff_scope_from_patch("");

    let zeros = "0".repeat(40);
    let expected = DiffScopeRecord::from_diffs(vec![DiffRecord {
        kind: DiffKind::Environment,
        name: ".".to_string(),
        branch: None,
        base: zeros.clone(),
        head: zeros.clone(),
        tree: zeros,
        metrics: metrics(0, 0, 0, 0),
        files: Vec::new(),
        patch: PatchRecord {
            path: "diff.patch".to_string(),
            bytes: 0,
            truncated: false,
        },
    }]);
    assert_eq!(record, expected);
    assert_eq!(record.metrics, metrics(0, 0, 0, 0));
    assert!(bytes.is_empty());
}

#[test]
fn an_oversized_patch_is_truncated_but_counted_in_full() {
    let line = format!("+{}\n", "x".repeat(63));
    let count = PATCH_BYTE_LIMIT / line.len() + 1000;
    let mut patch = format!("--- /dev/null\n+++ b/big.txt\n@@ -0,0 +1,{count} @@\n");
    patch.push_str(&line.repeat(count));
    assert!(patch.len() > PATCH_BYTE_LIMIT);

    let (record, bytes) = diff_scope_from_patch(&patch);

    let diff = environment(&record);
    assert!(diff.patch.truncated);
    assert_eq!(diff.patch.bytes, bytes.len() as u64);
    assert!(bytes.len() < patch.len());
    assert!(
        String::from_utf8_lossy(&bytes).ends_with("the remainder is not captured\n"),
        "the cut is marked"
    );
    assert_eq!(diff.metrics, metrics(1, count as u64, 0, 1));
    assert_eq!(
        diff.files,
        [changed("big.txt", ChangeStatus::Added, count as u64, 0)]
    );
}

#[test]
fn patch_fixture_record_validates_against_the_diff_scope_schema() {
    for patch in ["", ADDED_FILE, TWO_HUNKS] {
        let (record, _) = diff_scope_from_patch(patch);
        let value = serde_json::to_value(&record).unwrap();

        let validated: Result<serde_json::Value, _> =
            validate_against_schema(SchemaName::DiffScope, &value, "diff-scope.json");

        assert!(validated.is_ok(), "{patch:?}: {validated:?}");
    }
}
