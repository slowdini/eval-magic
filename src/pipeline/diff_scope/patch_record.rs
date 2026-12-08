//! A diff record built from a supplied patch instead of measured with git.
//!
//! A calibration fixture can carry the diff an agent would have produced. The judge then reads
//! the same `diff-scope.json` and `diff.patch` a real run writes, so the record is read out of
//! the patch text alone: nothing here runs git, and the patch is never applied to anything.

use super::{
    ChangeStatus, ChangedFile, DiffKind, DiffRecord, DiffScopeMetrics, DiffScopeRecord,
    PATCH_BYTE_LIMIT, PATCH_FILE, PatchRecord, count_hunks, truncate_patch,
};

/// The record of the environment diff `patch` describes, and the bytes to write as `diff.patch`.
///
/// The bytes are the patch capped as a real run's is; the record's counters and file list come
/// from the whole of `patch`, so a patch that is cut is still counted in full. An empty patch is
/// the record of a run that changed nothing. `hunks` is the number of `@@` headers the patch
/// holds, which at three lines of context can be fewer than the zero-context count a real run
/// reports. The base, head and tree are forty zeros, the shape the schema wants of a commit id.
pub fn diff_scope_from_patch(patch: &str) -> (DiffScopeRecord, Vec<u8>) {
    let files = patch_files(patch);
    let metrics = DiffScopeMetrics {
        files_touched: files.len() as u64,
        lines_added: files.iter().map(|file| file.lines_added).sum(),
        lines_removed: files.iter().map(|file| file.lines_removed).sum(),
        hunks: count_hunks(patch.as_bytes()),
    };
    let (captured, truncated) = truncate_patch(patch.as_bytes(), PATCH_BYTE_LIMIT);
    let zeros = "0".repeat(40);
    let record = DiffScopeRecord::from_diffs(vec![DiffRecord {
        kind: DiffKind::Environment,
        name: ".".to_string(),
        branch: None,
        base: zeros.clone(),
        head: zeros.clone(),
        tree: zeros,
        metrics,
        files,
        patch: PatchRecord {
            path: PATCH_FILE.to_string(),
            bytes: captured.len() as u64,
            truncated,
        },
    }]);
    (record, captured)
}

/// One file's lines as they are read, before its path and status are settled.
#[derive(Default)]
struct FileBuilder {
    /// The `b/` side of its `diff --git` line, for a file that never gets `---` and `+++` lines.
    fallback_path: Option<String>,
    old_path: Option<String>,
    new_path: Option<String>,
    old_is_dev_null: bool,
    new_is_dev_null: bool,
    saw_new_header: bool,
    new_file_mode: bool,
    deleted_file_mode: bool,
    lines_added: u64,
    lines_removed: u64,
}

impl FileBuilder {
    fn finish(self) -> Option<ChangedFile> {
        let path = self.new_path.or(self.old_path).or(self.fallback_path)?;
        let status = if self.new_file_mode || self.old_is_dev_null {
            ChangeStatus::Added
        } else if self.deleted_file_mode || self.new_is_dev_null {
            ChangeStatus::Deleted
        } else {
            ChangeStatus::Modified
        };
        Some(ChangedFile {
            path,
            status,
            lines_added: self.lines_added,
            lines_removed: self.lines_removed,
            final_content: None,
        })
    }
}

/// Lines still owed to the hunk being read, from its `@@` header.
#[derive(Default)]
struct HunkBody {
    old_left: u64,
    new_left: u64,
}

impl HunkBody {
    fn is_open(&self) -> bool {
        self.old_left > 0 || self.new_left > 0
    }

    fn close(&mut self) {
        *self = Self::default();
    }
}

/// The changed files of `patch`, in the order the patch lists them.
///
/// Line oriented and aware of hunks. A line inside a hunk body is content whatever it looks like:
/// a removed line `-- x` is written `--- x`, and an added line `++ y` is written `+++ y`, so a
/// scan for file headers alone would start a new file in the middle of a hunk. The `@@` counts
/// say how many body lines are left, and only a line outside a body is read as a header.
fn patch_files(patch: &str) -> Vec<ChangedFile> {
    let mut lines: Vec<&str> = patch.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }

    let mut files = Vec::new();
    let mut current: Option<FileBuilder> = None;
    let mut hunk = HunkBody::default();
    for raw in lines {
        // A patch of a CRLF file keeps the carriage return on every line.
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if hunk.is_open() {
            if let Some(file) = current.as_mut() {
                if line.starts_with('+') {
                    file.lines_added += 1;
                    hunk.new_left = hunk.new_left.saturating_sub(1);
                    continue;
                }
                if line.starts_with('-') {
                    file.lines_removed += 1;
                    hunk.old_left = hunk.old_left.saturating_sub(1);
                    continue;
                }
            }
            if line.is_empty() || line.starts_with(' ') {
                hunk.old_left = hunk.old_left.saturating_sub(1);
                hunk.new_left = hunk.new_left.saturating_sub(1);
                continue;
            }
            if line.starts_with('\\') {
                continue;
            }
            // Not a body line: the hunk was shorter than its header said.
            hunk.close();
        }

        if let Some(rest) = line.strip_prefix("diff --git ") {
            files.extend(current.take().and_then(FileBuilder::finish));
            current = Some(FileBuilder {
                fallback_path: rest.split_once(" b/").map(|(_, new)| new.to_string()),
                ..FileBuilder::default()
            });
        } else if line.starts_with("new file mode") {
            if let Some(file) = current.as_mut() {
                file.new_file_mode = true;
            }
        } else if line.starts_with("deleted file mode") {
            if let Some(file) = current.as_mut() {
                file.deleted_file_mode = true;
            }
        } else if let Some(raw_path) = line.strip_prefix("--- ") {
            // Without `diff --git` lines (plain `diff -u`), each `---` starts a file; with them,
            // it belongs to the file the last such line opened.
            if current.as_ref().is_none_or(|file| file.saw_new_header) {
                files.extend(current.take().and_then(FileBuilder::finish));
                current = Some(FileBuilder::default());
            }
            if let Some(file) = current.as_mut() {
                file.old_path = clean_path(raw_path, "a/");
                file.old_is_dev_null = is_dev_null(raw_path);
            }
        } else if let Some(raw_path) = line.strip_prefix("+++ ") {
            let file = current.get_or_insert_with(FileBuilder::default);
            file.new_path = clean_path(raw_path, "b/");
            file.new_is_dev_null = is_dev_null(raw_path);
            file.saw_new_header = true;
        } else if line.starts_with("@@")
            && let Some((old_left, new_left)) = parse_hunk_counts(line)
        {
            hunk = HunkBody { old_left, new_left };
        }
    }
    files.extend(current.and_then(FileBuilder::finish));
    files
}

/// The file name in a `---` or `+++` line, without the timestamp `diff -u` appends after a tab,
/// and without the one-letter directory `git diff` prefixes (`strip`). `/dev/null` names no file.
fn clean_path(raw: &str, strip: &str) -> Option<String> {
    let name = raw.split('\t').next().unwrap_or(raw).trim_end();
    if name == "/dev/null" || name.is_empty() {
        return None;
    }
    Some(name.strip_prefix(strip).unwrap_or(name).to_string())
}

fn is_dev_null(raw: &str) -> bool {
    raw.split('\t').next().unwrap_or(raw).trim_end() == "/dev/null"
}

/// The line counts of `@@ -a[,b] +c[,d] @@`: `(b, d)`, each 1 when the range has no length.
/// `None` for a header that does not parse, which has no body.
fn parse_hunk_counts(header: &str) -> Option<(u64, u64)> {
    let ranges = header.strip_prefix("@@ -")?;
    let (old, rest) = ranges.split_once(" +")?;
    let new = rest.split(' ').next()?;
    Some((range_length(old)?, range_length(new)?))
}

fn range_length(range: &str) -> Option<u64> {
    match range.split_once(',') {
        Some((start, length)) => {
            start.parse::<u64>().ok()?;
            length.parse().ok()
        }
        None => {
            range.parse::<u64>().ok()?;
            Some(1)
        }
    }
}
