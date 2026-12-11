//! Detect staged sibling skills whose Markdown links point into the skill under test.
//!
//! A sibling's relative link into the subject resolves to a live file only while
//! the subject sits at its source path. Under staging the subject lives in a
//! slug directory (or is absent from the control arm), so the link either gives
//! the control arm a path to the subject's content or dangles. The scan is
//! read-only: it never rewrites a link and never changes what is staged.

use std::fs;
use std::path::{Component, Path, PathBuf};

/// Scan each `(name, dir)` sibling's `*.md` files for relative links that resolve
/// inside `subject_dir`, returning one warning per (file, target). Links in
/// fenced code blocks, URLs, anchors and absolute paths are ignored. The target
/// need not exist; `..` is resolved lexically against the linking file's directory.
pub fn sibling_links_into_subject(
    subject_dir: &Path,
    siblings: &[(String, PathBuf)],
) -> Vec<String> {
    let subject = normalize(subject_dir);
    let mut warnings = Vec::new();
    for (name, dir) in siblings {
        let mut files = Vec::new();
        collect_markdown(dir, &mut files);
        files.sort();
        for file in files {
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            let file_dir = file.parent().unwrap_or(dir);
            let mut seen: Vec<String> = Vec::new();
            for target in link_targets(&text) {
                let Some(path) = path_part(&target) else {
                    continue;
                };
                if !normalize(&file_dir.join(path)).starts_with(&subject) || seen.contains(&target)
                {
                    continue;
                }
                let rel = file.strip_prefix(dir).unwrap_or(&file);
                warnings.push(format!(
                    "sibling skill '{name}' links into the skill under test: {} -> {target}. \
                     The control arm can follow the link, or it dangles when the skill is not staged.",
                    rel.display()
                ));
                seen.push(target);
            }
        }
    }
    warnings
}

fn collect_markdown(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_markdown(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "md") {
            out.push(path);
        }
    }
}

/// Every inline `[text](target)` and reference-style `[ref]: target` link target
/// outside fenced code blocks, as written.
fn link_targets(text: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut fence: Option<char> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let marker = ['`', '~']
            .into_iter()
            .find(|c| trimmed.starts_with(&c.to_string().repeat(3)));
        match (fence, marker) {
            (None, Some(c)) => {
                fence = Some(c);
                continue;
            }
            (Some(open), Some(c)) if open == c => {
                fence = None;
                continue;
            }
            (Some(_), _) => continue,
            _ => {}
        }
        if let Some(rest) = trimmed.strip_prefix('[')
            && let Some((_, after)) = rest.split_once("]:")
            && let Some(target) = destination(after.trim_start())
        {
            targets.push(target);
        }
        let mut rest = line;
        while let Some(i) = rest.find("](") {
            rest = &rest[i + 2..];
            if let Some(target) = destination(rest.trim_start()) {
                targets.push(target);
            }
        }
    }
    targets
}

/// The link destination at the start of `s`: `<...>`-wrapped or up to the first
/// whitespace or `)`.
fn destination(s: &str) -> Option<String> {
    let target = match s.strip_prefix('<') {
        Some(inner) => inner.split('>').next()?,
        None => s.split(|c: char| c.is_whitespace() || c == ')').next()?,
    };
    (!target.is_empty()).then(|| target.to_string())
}

/// The path of a relative-file link target, or `None` for anchors, URLs
/// (`scheme:`) and absolute paths. Drops any `#fragment` and `?query`.
fn path_part(target: &str) -> Option<&str> {
    let path = target.split(['#', '?']).next().unwrap_or("");
    if path.is_empty() || path.starts_with('/') {
        return None;
    }
    let scheme_len = path
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
        .unwrap_or(path.len());
    let is_scheme =
        path[scheme_len..].starts_with(':') && path.starts_with(|c: char| c.is_ascii_alphabetic());
    (!is_scheme).then_some(path)
}

/// Resolve `.` and `..` without touching the filesystem.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lay out `skills/subject` and `skills/helper` with the given helper files;
    /// return the warnings for helper.
    fn scan(files: &[(&str, &str)]) -> Vec<String> {
        let tmp = tempfile::TempDir::new().unwrap();
        let skills = tmp.path().join("skills");
        fs::create_dir_all(skills.join("subject")).unwrap();
        for (rel, body) in files {
            let path = skills.join("helper").join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        sibling_links_into_subject(
            &skills.join("subject"),
            &[("helper".to_string(), skills.join("helper"))],
        )
    }

    const TAIL: &str =
        "The control arm can follow the link, or it dangles when the skill is not staged.";

    #[test]
    fn inline_link_into_subject_is_reported_with_the_documented_wording() {
        let got = scan(&[("SKILL.md", "See [x](../subject/references/a.md).\n")]);
        assert_eq!(
            got,
            [format!(
                "sibling skill 'helper' links into the skill under test: SKILL.md -> \
                 ../subject/references/a.md. {TAIL}"
            )]
        );
    }

    #[test]
    fn reference_style_link_into_subject_is_reported() {
        let got = scan(&[("SKILL.md", "[a]: ../subject/a.md \"Title\"\n")]);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].contains("SKILL.md -> ../subject/a.md."), "{got:?}");
    }

    #[test]
    fn dotdot_is_resolved_against_the_linking_files_directory() {
        let got = scan(&[
            ("references/deep.md", "[x](../../subject/a.md)\n"),
            (
                "references/local.md",
                "[x](../other.md) [y](../../subject/../helper/z.md)\n",
            ),
        ]);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].contains("references/deep.md -> ../../subject/a.md"));
    }

    #[test]
    fn fragment_and_query_are_stripped_before_resolving() {
        let got = scan(&[(
            "SKILL.md",
            "[x](../subject/a.md#sec) [y](../subject/b.md?v=1)\n",
        )]);
        assert_eq!(got.len(), 2, "{got:?}");
    }

    #[test]
    fn urls_anchors_absolute_paths_and_other_links_are_ignored() {
        let got = scan(&[(
            "SKILL.md",
            "[a](https://example.com/subject) [b](mailto:x@y.z) [c](#sec) \
             [d](/subject/a.md) [e](other.md) [f](../elsewhere/a.md)\n",
        )]);
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn links_inside_fenced_code_blocks_are_ignored() {
        let got = scan(&[(
            "SKILL.md",
            "```md\n[x](../subject/a.md)\n```\n~~~\n[y](../subject/b.md)\n~~~\n[z](../subject/c.md)\n",
        )]);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].contains("../subject/c.md"));
    }

    #[test]
    fn repeated_target_in_one_file_warns_once_and_non_markdown_is_skipped() {
        let got = scan(&[
            ("SKILL.md", "[a](../subject/a.md) [b](../subject/a.md)\n"),
            ("notes.txt", "[a](../subject/a.md)\n"),
        ]);
        assert_eq!(got.len(), 1, "{got:?}");
    }
}
