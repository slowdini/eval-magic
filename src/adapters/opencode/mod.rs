//! OpenCode harness support.
//!
//! The declarative half of this harness lives in `harnesses/opencode.toml`
//! (including the stage-name rules, expressed as a regex + length cap); this
//! module tree keeps only the code-backed capabilities the descriptor
//! references: slug sanitization/truncation (the `opencode` slug capability),
//! `--format json` event-stream parsing ([`transcript`]), and live-skill
//! shadow detection ([`skill_shadow`]).

pub mod skill_shadow;
pub mod transcript;

/// Sanitize an arbitrary identifier so it is a valid OpenCode skill name.
fn sanitize_opencode_name(name: &str) -> String {
    let mut out = String::new();
    let mut prev_hyphen = false;
    for ch in name.to_ascii_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            prev_hyphen = false;
        } else if !prev_hyphen {
            out.push('-');
            prev_hyphen = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    while out.starts_with('-') {
        out.remove(0);
    }
    if out.is_empty() {
        out.push_str("skill");
    }
    out
}

/// Preserve the original identity when normalizing or shortening a skill.
/// The roster still checks uniqueness because a short digest can collide.
pub(crate) fn opencode_slug(prefix: &str, skill_name: &str) -> String {
    const LIMIT: usize = 64;
    let mut stem = sanitize_opencode_name(skill_name);
    if stem == skill_name && prefix.len() + stem.len() <= LIMIT {
        return format!("{prefix}{stem}");
    }
    let digest = crate::core::fs::fnv1a_hex(skill_name.as_bytes());
    let suffix = &digest[..8];
    stem.truncate(LIMIT.saturating_sub(prefix.len() + 1 + suffix.len()));
    format!("{prefix}{}-{suffix}", stem.trim_end_matches('-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opencode_slug_distinguishes_lossy_names_and_uses_the_full_budget() {
        let render = |name: &str| opencode_slug("local-", name);
        assert_eq!(render("widget-audit"), "local-widget-audit");
        assert_eq!(render("widget_audit"), "local-widget-audit-214f579f");
        let stem = "a".repeat(58);
        assert_eq!(render(&stem), format!("local-{stem}"));
        let one = render(&format!("{stem}x"));
        let two = render(&format!("{stem}y"));
        assert_ne!(one, two);
        assert_eq!(one.len(), 64);
        for slug in [
            one,
            two,
            render("!"),
            render(&format!("{}-a_b", "x".repeat(48))),
        ] {
            assert!(
                slug.len() <= 64 && !slug.contains("--") && !slug.ends_with('-'),
                "{slug}"
            );
        }
    }

    #[test]
    fn opencode_parse_cli_events_delegates_to_events_parser() {
        use serde_json::json;
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("opencode-events.jsonl");
        let line = json!({"type": "tool_use", "timestamp": 1_000, "sessionID": "ses_1", "part": {"id": "p1", "type": "tool", "tool": "bash", "state": {"status": "completed", "input": {"command": "bun test"}, "output": "ok", "title": "bash", "metadata": {}, "time": {"start": 900, "end": 1_000}}}});
        std::fs::write(&path, format!("{line}\n")).unwrap();

        let inv = crate::adapters::adapter_for(crate::core::Harness::resolve("opencode").unwrap())
            .parse_cli_events(&path)
            .unwrap();
        assert_eq!(inv.len(), 1);
        assert_eq!(inv[0].name, "bash");
        assert_eq!(
            inv[0].args,
            Some(json!({"command": "bun test"})),
            "args are the tool part's state.input"
        );
    }
}
