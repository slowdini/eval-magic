//! Replace the operator's local paths and user name in the files a promotion writes.
//!
//! A promoted baseline is meant to be committed, so the paths of the machine that produced it
//! (the eval home, the suite, skill and codebase directories, the home directory) and the user
//! name that appears in them are replaced with placeholders. Only the promoted copies are
//! rewritten; the iteration's own files keep the real paths the judges read.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use regex::{Captures, Regex};
use serde_json::{Map, Value};

use crate::core::{ConditionsRecord, SourceRecord};

const HOME_PLACEHOLDER: &str = "<home>";
const USER_PLACEHOLDER: &str = "<user>";

/// The pattern of one `ls -l` line up to the group column: optional indent, the file type and
/// nine permission characters (with an optional `@`, `+` or `.` marker), the link count, then the
/// owner and group fields.
const LS_LINE: &str = r"(?m)^([ \t]*[-dlcbpsD][rwxsStT-]{9}[@+.]?[ \t]+[0-9]+[ \t]+)([^ \t\r\n]+)([ \t]+)([^ \t\r\n]+)";

pub(super) struct Redactor {
    /// Path roots to replace, longest first, as `(root text, placeholder)`.
    roots: Vec<(String, &'static str)>,
    user: Option<String>,
    ls_line: Regex,
}

impl Redactor {
    /// `roots` pairs each recorded directory with its placeholder; `home` is the operator's home
    /// directory, which is a root of its own (`<home>`) and names the user to replace.
    ///
    /// Each root is used as recorded and, when it differs, in its canonical form. A root that is
    /// empty, `/`, or not absolute is ignored: it would rewrite unrelated text.
    pub(super) fn new(mut roots: Vec<(PathBuf, &'static str)>, home: Option<&Path>) -> Self {
        let user = home
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty());
        if let Some(home) = home {
            roots.push((home.to_path_buf(), HOME_PLACEHOLDER));
        }

        let mut seen = HashSet::new();
        let mut usable: Vec<(String, &'static str)> = Vec::new();
        for (root, placeholder) in roots {
            let canonical = fs::canonicalize(&root).ok();
            for form in std::iter::once(root).chain(canonical) {
                let Some(text) = usable_root(&form) else {
                    continue;
                };
                if seen.insert(text.clone()) {
                    usable.push((text, placeholder));
                }
            }
        }
        // Longest first, so a root nested in another takes the more specific placeholder. The
        // sort is stable: of two equal roots, the first one given wins.
        usable.sort_by_key(|(text, _)| std::cmp::Reverse(text.len()));

        Self {
            roots: usable,
            user,
            ls_line: Regex::new(LS_LINE).expect("the ls -l pattern is valid"),
        }
    }

    /// `text` with the roots and the user name replaced.
    pub(super) fn text(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (root, placeholder) in &self.roots {
            out = replace_whole_prefix(&out, root, placeholder);
        }
        if let Some(user) = &self.user {
            out = replace_path_segment(&out, user);
            out = self.replace_ls_owner(&out, user);
        }
        out
    }

    /// `value` with every string value and every object key redacted. Key order is kept.
    pub(super) fn json(&self, value: Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.text(&text)),
            Value::Array(items) => {
                Value::Array(items.into_iter().map(|item| self.json(item)).collect())
            }
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .map(|(key, item)| (self.text(&key), self.json(item)))
                    .collect::<Map<String, Value>>(),
            ),
            other => other,
        }
    }

    /// Replace the owner and group columns of each `ls -l` line when they equal the user name.
    fn replace_ls_owner(&self, text: &str, user: &str) -> String {
        self.ls_line
            .replace_all(text, |caps: &Captures| {
                let column = |field: &str| {
                    if field == user {
                        USER_PLACEHOLDER.to_string()
                    } else {
                        field.to_string()
                    }
                };
                format!(
                    "{}{}{}{}",
                    &caps[1],
                    column(&caps[2]),
                    &caps[3],
                    column(&caps[4])
                )
            })
            .into_owned()
    }
}

/// The local directories a promotion should keep out of its files, each with its placeholder: the
/// eval home, and the suite, skill and codebase directories the run recorded. A recorded source
/// that is not an absolute path (a remote URL) is not a root.
pub(super) fn recorded_roots(
    conditions: &ConditionsRecord,
    workspace_root: &Path,
) -> Vec<(PathBuf, &'static str)> {
    let mut roots = vec![(workspace_root.to_path_buf(), "<workspace>")];
    let local = |source: &SourceRecord| -> Vec<PathBuf> {
        [
            source.resolved_path.as_deref(),
            Some(source.source.as_str()),
        ]
        .into_iter()
        .flatten()
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .collect()
    };
    if let Some(skill) = &conditions.skill_source {
        if let Some(suite) = &skill.suite {
            roots.extend(
                local(&suite.source)
                    .into_iter()
                    .map(|path| (path, "<suite>")),
            );
        }
        roots.extend(
            local(&skill.source)
                .into_iter()
                .map(|path| (path, "<skill>")),
        );
        for entry in skill.skills.iter().flatten() {
            roots.extend(
                local(&entry.source)
                    .into_iter()
                    .map(|path| (path, "<skill>")),
            );
        }
    }
    for used in &conditions.codebases {
        roots.extend(
            local(&used.codebase.source)
                .into_iter()
                .map(|path| (path, "<codebase>")),
        );
    }
    roots
}

/// The root as text without a trailing separator, or `None` when it must not be used.
fn usable_root(path: &Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    let text = path.to_string_lossy();
    let trimmed = text.trim_end_matches('/');
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Whether `c` can continue a path segment.
fn continues_segment(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}

/// Whether a match of `len` bytes at `start` is a whole path prefix: not the tail of a longer
/// path, and not the head of a longer segment.
fn is_whole_prefix(text: &str, start: usize, len: usize) -> bool {
    let after = text[start + len..].chars().next();
    let before = text[..start].chars().next_back();
    after.is_none_or(|c| !continues_segment(c))
        && before.is_none_or(|c| !continues_segment(c) && c != '/')
}

/// Replace each occurrence of `root` that is a whole path prefix with `placeholder`.
fn replace_whole_prefix(text: &str, root: &str, placeholder: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (start, _) in text.match_indices(root) {
        if start < copied || !is_whole_prefix(text, start, root.len()) {
            continue;
        }
        out.push_str(&text[copied..start]);
        out.push_str(placeholder);
        copied = start + root.len();
    }
    out.push_str(&text[copied..]);
    out
}

/// Replace `/<user>` where it is a whole path segment with `/<user>` placeholder.
fn replace_path_segment(text: &str, user: &str) -> String {
    let segment = format!("/{user}");
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (start, _) in text.match_indices(&segment) {
        let end = start + segment.len();
        if start < copied || text[end..].chars().next().is_some_and(continues_segment) {
            continue;
        }
        out.push_str(&text[copied..=start]);
        out.push_str(USER_PLACEHOLDER);
        copied = end;
    }
    out.push_str(&text[copied..]);
    out
}
