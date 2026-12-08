//! UTF-8-safe, explicitly marked excerpts for untrusted Markdown evidence.

pub(super) struct Rendered {
    pub(super) content: String,
    pub(super) truncated: bool,
}

pub(super) fn bounded_fenced(
    language: &str,
    content: &str,
    limit: usize,
    source: &str,
) -> Rendered {
    let Some(fence) = safe_fence(content, limit.saturating_sub(language.len() + 3)) else {
        let marker = format!(
            "[eval-magic] content omitted because no collision-safe Markdown fence fits; full source: {source}"
        );
        return Rendered {
            content: clipped_prefix(&marker, limit),
            truncated: true,
        };
    };
    let overhead = fence.len() * 2 + language.len() + 3;
    let excerpt = bounded_excerpt(content, limit.saturating_sub(overhead), source);
    Rendered {
        content: format!("{fence}{language}\n{}\n{fence}", excerpt.content),
        truncated: excerpt.truncated,
    }
}

fn safe_fence(content: &str, fence_budget: usize) -> Option<String> {
    let backticks = longest_run(content, '`').saturating_add(1).max(3);
    if backticks.saturating_mul(2) <= fence_budget {
        return Some("`".repeat(backticks));
    }
    let tildes = longest_run(content, '~').saturating_add(1).max(3);
    (tildes.saturating_mul(2) <= fence_budget).then(|| "~".repeat(tildes))
}

fn longest_run(content: &str, target: char) -> usize {
    let mut longest = 0;
    let mut current = 0;
    for character in content.chars() {
        if character == target {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    longest
}

pub(super) fn bounded_excerpt(content: &str, limit: usize, source: &str) -> Rendered {
    if content.len() <= limit {
        return Rendered {
            content: content.to_string(),
            truncated: false,
        };
    }
    let detailed_marker = format!(
        "\n[eval-magic] content truncated from {} bytes; middle omitted; full source: {source}\n",
        content.len()
    );
    let marker = if detailed_marker.len() <= limit {
        detailed_marker
    } else {
        clipped_prefix(
            "\n[eval-magic] content truncated; full source is listed in the artifact manifest\n",
            limit,
        )
    };
    let available = limit.saturating_sub(marker.len());
    let (head, tail) = middle_parts(content, available);
    Rendered {
        content: format!("{head}{marker}{tail}"),
        truncated: true,
    }
}

fn clipped_prefix(content: &str, limit: usize) -> String {
    let mut end = limit.min(content.len());
    while end > 0 && !content.is_char_boundary(end) {
        end -= 1;
    }
    content[..end].to_string()
}

/// `content` shortened to at most `keep` bytes of its own text, head and tail, with `marker(omitted)`
/// between them. `omitted` is the number of bytes dropped; the marker is not counted in `keep`.
/// Returns `content` unchanged when it fits. Splits on UTF-8 boundaries and prefers line
/// boundaries, as `bounded_excerpt` does, so the kept text can be shorter than `keep`.
pub(super) fn excerpt_keeping(
    content: &str,
    keep: usize,
    marker: impl FnOnce(usize) -> String,
) -> String {
    if content.len() <= keep {
        return content.to_string();
    }
    let (head, tail) = middle_parts(content, keep);
    let omitted = content.len() - head.len() - tail.len();
    format!("{head}{}{tail}", marker(omitted))
}

fn middle_parts(content: &str, available: usize) -> (&str, &str) {
    let head_target = available / 2;
    let tail_target = available - head_target;
    let mut head_end = head_target.min(content.len());
    while head_end > 0 && !content.is_char_boundary(head_end) {
        head_end -= 1;
    }
    if let Some(newline) = content[..head_end].rfind('\n')
        && newline + 1 >= head_end / 2
    {
        head_end = newline + 1;
    }

    let mut tail_start = content.len().saturating_sub(tail_target);
    while tail_start < content.len() && !content.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if let Some(newline) = content[tail_start..].find('\n') {
        let after = tail_start + newline + 1;
        if content.len().saturating_sub(after) >= tail_target / 2 {
            tail_start = after;
        }
    }
    if tail_start < head_end {
        tail_start = head_end;
    }
    (&content[..head_end], &content[tail_start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_keeping_returns_short_content_unchanged() {
        let kept = excerpt_keeping("short text", 256, |_| unreachable!("nothing is omitted"));
        assert_eq!(kept, "short text");
        let exactly = "y".repeat(256);
        assert_eq!(excerpt_keeping(&exactly, 256, |_| String::new()), exactly);
    }

    #[test]
    fn excerpt_keeping_keeps_head_and_tail_and_reports_the_omitted_bytes() {
        let content = "x".repeat(5_000);
        let mut reported = None;
        let kept = excerpt_keeping(&content, 256, |omitted| {
            reported = Some(omitted);
            "|m|".to_string()
        });

        assert_eq!(reported, Some(5_000 - 256));
        assert_eq!(kept.len(), 256 + "|m|".len());
        assert!(kept.starts_with('x') && kept.ends_with('x'));
        assert_eq!(kept.matches('x').count(), 256);
        assert!(kept.contains("|m|"));
    }

    #[test]
    fn excerpt_keeping_never_splits_a_multibyte_character() {
        let content = "é".repeat(3_000);
        for keep in [255, 256, 257, 1_001] {
            let kept = excerpt_keeping(&content, keep, |_| "|m|".to_string());
            assert!(!kept.contains('\u{fffd}'), "keep {keep}");
            let without_marker = kept.replace("|m|", "");
            assert!(without_marker.len() <= keep, "keep {keep}");
            assert!(without_marker.chars().all(|character| character == 'é'));
        }
    }
}
