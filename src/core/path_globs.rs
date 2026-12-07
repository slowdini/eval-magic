//! Glob patterns over task-environment-relative paths.
//!
//! `diff_scope` path rules (`allowed_paths`, `forbidden_paths`) are authored as
//! glob lists. Validation and grading both compile them here, so a pattern that
//! passes `eval-magic validate` is one grading can compile, and both read a
//! pattern the same way.

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

/// Compile `patterns` into one matcher over `/`-separated paths relative to
/// the task environment root.
///
/// `*` and `?` stay within one path segment and `**` crosses segments
/// (`literal_separator`). The error names the first pattern that cannot be
/// used: an empty list, an empty pattern, an absolute pattern, a pattern with
/// a `..` segment, or one the glob syntax rejects.
pub fn compile_path_globs(patterns: &[String]) -> Result<GlobSet, String> {
    if patterns.is_empty() {
        return Err("the pattern list must not be empty".to_string());
    }
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        if pattern.is_empty() {
            return Err("a pattern must not be empty".to_string());
        }
        if pattern.starts_with('/') {
            return Err(format!(
                "pattern {pattern:?} is absolute; patterns are relative to the task environment root"
            ));
        }
        if pattern.split('/').any(|segment| segment == "..") {
            return Err(format!(
                "pattern {pattern:?} contains a '..' segment; patterns cannot leave the task environment"
            ));
        }
        let glob = GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .map_err(|error| format!("pattern {pattern:?} is not a valid glob: {error}"))?;
        builder.add(glob);
    }
    builder
        .build()
        .map_err(|error| format!("patterns could not be compiled: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(patterns: &[&str]) -> Result<GlobSet, String> {
        compile_path_globs(&patterns.iter().map(|p| p.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn star_stays_in_one_segment_and_double_star_crosses() {
        let set = compile(&["src/*.rs", "docs/**"]).unwrap();
        assert!(set.is_match("src/lib.rs"));
        assert!(!set.is_match("src/a/lib.rs"));
        assert!(set.is_match("docs/a/b/c.md"));
    }

    #[test]
    fn rejects_unusable_patterns() {
        for (patterns, needle) in [
            (vec![], "empty"),
            (vec![""], "empty"),
            (vec!["/etc/**"], "absolute"),
            (vec!["a/../b"], ".."),
            (vec!["src/[a"], "valid glob"),
        ] {
            let error = compile(&patterns).unwrap_err();
            assert!(error.contains(needle), "{patterns:?}: {error}");
        }
    }
}
