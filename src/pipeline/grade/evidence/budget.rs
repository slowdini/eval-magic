//! Dividing one byte budget among the patches of a bundle.

use super::bounds::{Rendered, bounded_fenced};

/// Max-min fair division: every consumer gets `min(demand, equal share of what is left)`,
/// smallest demands first. The sum never exceeds `available`; one consumer cannot starve another.
pub(super) fn max_min_shares(available: usize, demands: &[usize]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..demands.len()).collect();
    order.sort_by_key(|&index| demands[index]);
    let mut shares = vec![0; demands.len()];
    let mut remaining = available;
    let mut left = demands.len();
    for index in order {
        // `left` counts this consumer, so it is never zero here.
        let share = demands[index].min(remaining / left);
        shares[index] = share;
        remaining -= share;
        left -= 1;
    }
    shares
}

/// The smallest `limit` for which `bounded_fenced(language, content, limit, _)` returns `content`
/// whole: the rendered length plus one, because `bounded_fenced` reserves one byte more than it
/// prints.
pub(super) fn fenced_demand(language: &str, content: &str) -> usize {
    bounded_fenced(language, content, usize::MAX, "")
        .content
        .len()
        + 1
}

/// One patch to place in the bundle.
pub(super) struct PatchInput {
    /// Sub-heading text above this patch; `None` when the bundle holds one diff.
    pub(super) heading: Option<String>,
    pub(super) text: String,
    /// Where the complete patch is; named in a truncation marker.
    pub(super) source: String,
}

/// The patches as one block, fitted into `available` bytes.
pub(super) fn render_patches(inputs: &[PatchInput], available: usize) -> Rendered {
    let headings: Vec<String> = inputs
        .iter()
        .map(|input| {
            input
                .heading
                .as_ref()
                .map(|heading| format!("#### {heading}\n"))
                .unwrap_or_default()
        })
        .collect();
    // What the headings and the blank lines between blocks cost is spent before
    // the patches divide the rest.
    let framing =
        headings.iter().map(String::len).sum::<usize>() + 2 * inputs.len().saturating_sub(1);
    let demands: Vec<usize> = inputs
        .iter()
        .map(|input| fenced_demand("diff", &input.text))
        .collect();
    let shares = max_min_shares(available.saturating_sub(framing), &demands);

    let mut truncated = false;
    let blocks: Vec<String> = inputs
        .iter()
        .zip(&headings)
        .zip(shares)
        .map(|((input, heading), share)| {
            let patch = bounded_fenced("diff", &input.text, share, &input.source);
            truncated |= patch.truncated;
            format!("{heading}{}", patch.content)
        })
        .collect();
    Rendered {
        content: blocks.join("\n\n"),
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_min_shares_gives_everyone_their_demand_when_it_all_fits() {
        assert_eq!(max_min_shares(100, &[10, 20, 30]), vec![10, 20, 30]);
    }

    #[test]
    fn max_min_shares_lets_a_small_consumer_keep_everything_and_splits_the_rest_evenly() {
        assert_eq!(max_min_shares(100, &[10, 500, 500]), vec![10, 45, 45]);
    }

    #[test]
    fn max_min_shares_never_exceeds_available_and_handles_no_consumers() {
        let shares = max_min_shares(7, &[100, 100, 100]);
        assert_eq!(shares.iter().sum::<usize>(), 7, "{shares:?}");
        assert!(max_min_shares(50, &[]).is_empty());
        assert_eq!(max_min_shares(0, &[5]), vec![0]);
    }

    #[test]
    fn fenced_demand_is_the_smallest_limit_that_keeps_the_text_whole() {
        for text in ["a\nb", "before\n```\ninner\n```\nafter"] {
            let whole = bounded_fenced("diff", text, usize::MAX, "");
            let demand = fenced_demand("diff", text);

            let at_demand = bounded_fenced("diff", text, demand, "");
            assert!(!at_demand.truncated, "{text:?}");
            assert_eq!(at_demand.content, whole.content);

            let below = bounded_fenced("diff", text, demand - 1, "");
            assert!(below.truncated, "{text:?} one byte under the demand");
        }
    }

    #[test]
    fn a_single_patch_renders_exactly_as_bounded_fenced() {
        let text: String = (0..250).map(|n| format!("+line number {n:06}\n")).collect();
        assert_eq!(text.len(), 5_000);
        let source = "/run/diff.patch";
        for available in [1_000, 100_000] {
            let input = PatchInput {
                heading: None,
                text: text.clone(),
                source: source.to_string(),
            };
            let rendered = render_patches(&[input], available);
            let expected = bounded_fenced("diff", &text, available, source);
            assert_eq!(rendered.content, expected.content, "available {available}");
            assert_eq!(rendered.truncated, expected.truncated);
        }
    }

    #[test]
    fn patches_share_the_space_fairly_and_the_small_one_stays_whole() {
        let small: String = (0..25).map(|n| format!("+small line {n:03}\n")).collect();
        let large: String = (0..3_000)
            .map(|n| format!("+large line {n:05}\n"))
            .collect();
        assert_eq!(small.len(), 400);
        assert_eq!(large.len(), 54_000);
        let inputs = [
            PatchInput {
                heading: Some("First".to_string()),
                text: small.clone(),
                source: "/run/diff.patch".to_string(),
            },
            PatchInput {
                heading: Some("Second".to_string()),
                text: large,
                source: "/run/diff.second.patch".to_string(),
            },
        ];

        let rendered = render_patches(&inputs, 10_000);

        assert!(
            rendered.content.len() <= 10_000,
            "{}",
            rendered.content.len()
        );
        assert!(rendered.content.starts_with("#### First\n"));
        assert!(rendered.content.contains(&small));
        assert!(rendered.content.contains("\n\n#### Second\n"));
        assert!(rendered.truncated);
    }
}
