//! Dividing the bundle's remaining bytes among the parts that share them: the patches, the final
//! contents of modified files, and the tool invocation summary.

use std::collections::BTreeMap;

use crate::core::ToolInvocation;

use super::JUDGE_RUN_RECORD_FILE;
use super::bounds::{Rendered, bounded_excerpt, bounded_fenced, excerpt_keeping};

/// The lowest ceiling, in bytes of a result's own text, that a tool result is shortened to.
const RESULT_FLOOR: usize = 256;
/// The lowest ceiling, in bytes of an argument's own text, that a tool argument is shortened to.
const ARGUMENT_FLOOR: usize = 1_024;
/// A ceiling no field reaches.
const NOT_CUT: usize = usize::MAX;
/// Names the judge-facing run record in a marker. A full path would count against the floors.
const RUN_RECORD: &str = JUDGE_RUN_RECORD_FILE;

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

/// How much of a tool log is shortened. `NOT_CUT` leaves a field alone.
#[derive(Clone, Copy)]
struct Cut {
    /// Results longer than this keep that much of their own text.
    result: usize,
    /// Arguments longer than this keep that much of their own text.
    argument: usize,
    /// `Some(k)` keeps the first `k` and the last `k` invocations and drops the rest.
    keep_ends: Option<usize>,
}

impl Cut {
    const WHOLE: Cut = Cut {
        result: NOT_CUT,
        argument: NOT_CUT,
        keep_ends: None,
    };
}

/// The tool invocations of one run, ready to be rendered in whatever space the bundle has left.
///
/// Each argument and result is compacted once. A render borrows those strings: the search for the
/// largest cut that fits renders the section many times.
pub(super) struct ToolLog<'a> {
    invocations: &'a [ToolInvocation],
    arguments: Vec<Option<String>>,
    results: Vec<Option<String>>,
    counts_line: String,
    longest_argument: usize,
    longest_result: usize,
}

impl<'a> ToolLog<'a> {
    pub(super) fn new(invocations: &'a [ToolInvocation]) -> Self {
        let compact =
            |pick: fn(&ToolInvocation) -> Option<&serde_json::Value>| -> Vec<Option<String>> {
                invocations
                    .iter()
                    .map(|invocation| pick(invocation).map(compact_json))
                    .collect()
            };
        let arguments = compact(|invocation| invocation.args.as_ref());
        let results = compact(|invocation| invocation.result.as_ref());
        let longest = |fields: &[Option<String>]| {
            fields
                .iter()
                .flatten()
                .map(String::len)
                .max()
                .unwrap_or_default()
        };

        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for invocation in invocations {
            *counts.entry(&invocation.name).or_default() += 1;
        }
        let counts = counts
            .iter()
            .map(|(name, count)| format!("{name}: {count}"))
            .collect::<Vec<_>>()
            .join(", ");
        let counts_line = format!(
            "{} invocation(s); by name: {}",
            invocations.len(),
            if counts.is_empty() { "(none)" } else { &counts }
        );

        Self {
            invocations,
            longest_argument: longest(&arguments),
            longest_result: longest(&results),
            arguments,
            results,
            counts_line,
        }
    }

    /// The size of the whole section with nothing shortened.
    pub(super) fn full_len(&self) -> usize {
        self.section(Cut::WHOLE).len()
    }

    /// The `## Tool invocation summary` section in at most `available` bytes.
    ///
    /// A log that fits is rendered whole. Otherwise it is shortened in this order, each step used
    /// only when the one before it did not fit, and each time as little as the space requires:
    ///
    /// 1. Results longer than a common ceiling, down to `RESULT_FLOOR`.
    /// 2. With results at that floor, arguments longer than a common ceiling, down to
    ///    `ARGUMENT_FLOOR`.
    /// 3. With both at their floors, the invocations in the middle; the same number of leading and
    ///    trailing invocations stay.
    ///
    /// A floor counts the field's own text, not the marker a cut field carries.
    pub(super) fn render_within(&self, available: usize) -> Rendered {
        let whole = self.section(Cut::WHOLE);
        if whole.len() <= available {
            return Rendered {
                content: whole,
                truncated: false,
            };
        }
        drop(whole);
        let fits = |cut: Cut| self.section(cut).len() <= available;
        let shortened = |cut: Cut| Rendered {
            content: self.section(cut),
            truncated: true,
        };

        let results_at_floor = Cut {
            result: RESULT_FLOOR,
            ..Cut::WHOLE
        };
        if fits(results_at_floor) {
            let result = largest_fitting(RESULT_FLOOR, self.longest_result, |result| {
                fits(Cut {
                    result,
                    ..Cut::WHOLE
                })
            });
            return shortened(Cut {
                result,
                ..Cut::WHOLE
            });
        }

        let arguments_at_floor = Cut {
            argument: ARGUMENT_FLOOR,
            ..results_at_floor
        };
        if fits(arguments_at_floor) {
            let argument = largest_fitting(ARGUMENT_FLOOR, self.longest_argument, |argument| {
                fits(Cut {
                    argument,
                    ..results_at_floor
                })
            });
            return shortened(Cut {
                argument,
                ..results_at_floor
            });
        }

        let keeping = |keep: usize| Cut {
            keep_ends: Some(keep),
            ..arguments_at_floor
        };
        let most = self.invocations.len().saturating_sub(1) / 2;
        if fits(keeping(most)) {
            return shortened(keeping(most));
        }
        if fits(keeping(0)) {
            return shortened(keeping(largest_fitting(0, most, |keep| {
                fits(keeping(keep))
            })));
        }
        // Not even the counts line and the omission notice fit.
        Rendered {
            content: bounded_excerpt(&self.section(keeping(0)), available, RUN_RECORD).content,
            truncated: true,
        }
    }

    /// The section for one cut. A cut section says so on the line after the counts.
    fn section(&self, cut: Cut) -> String {
        let total = self.invocations.len();
        let (leading, trailing_from) = match cut.keep_ends {
            Some(keep) if keep.saturating_mul(2) < total => (keep, total - keep),
            _ => (total, total),
        };
        // The first and last ordinal of the invocations dropped from the middle.
        let omitted = (leading < trailing_from).then(|| {
            (
                self.invocations[leading].ordinal,
                self.invocations[trailing_from - 1].ordinal,
            )
        });
        let longer_than = |fields: &[Option<String>], ceiling: usize| {
            (0..leading).chain(trailing_from..total).any(|index| {
                fields[index]
                    .as_ref()
                    .is_some_and(|text| text.len() > ceiling)
            })
        };

        let mut shortened = Vec::new();
        if longer_than(&self.results, cut.result) {
            shortened.push(format!("results over {} bytes", cut.result));
        }
        if longer_than(&self.arguments, cut.argument) {
            shortened.push(format!("arguments over {} bytes", cut.argument));
        }
        if let Some((first, last)) = omitted {
            shortened.push(format!("invocations {first}-{last} omitted"));
        }

        let mut body = self.counts_line.clone();
        if !shortened.is_empty() {
            body.push_str(&format!(
                "\nShortened to fit the bundle: {}.",
                shortened.join("; ")
            ));
        }
        body.push('\n');
        for index in 0..leading {
            self.push_invocation(&mut body, index, cut);
        }
        if let Some((first, last)) = omitted {
            body.push_str(&format!(
                "\n[eval-magic] invocations {first}-{last} omitted ({} of {total}); full text: {RUN_RECORD}, tool_invocations",
                trailing_from - leading
            ));
        }
        for index in trailing_from..total {
            self.push_invocation(&mut body, index, cut);
        }

        let fenced = bounded_fenced("text", &body, usize::MAX, "");
        format!("## Tool invocation summary\n\n{}", fenced.content)
    }

    fn push_invocation(&self, body: &mut String, index: usize, cut: Cut) {
        let invocation = &self.invocations[index];
        body.push_str(&format!("\n{}. {}", invocation.ordinal, invocation.name));
        if let Some(text) = &self.arguments[index] {
            body.push_str("\n  args: ");
            push_field(body, text, cut.argument, invocation.ordinal, "args");
        }
        if let Some(text) = &self.results[index] {
            body.push_str("\n  result: ");
            push_field(body, text, cut.result, invocation.ordinal, "result");
        }
    }
}

/// Appends `text`, shortened to `ceiling` bytes of its own text when it is longer. A shortened field
/// carries a marker that names where the whole text is.
fn push_field(body: &mut String, text: &str, ceiling: usize, ordinal: u32, field: &str) {
    if text.len() <= ceiling {
        body.push_str(text);
        return;
    }
    body.push_str(&excerpt_keeping(text, ceiling, |omitted| {
        format!(
            "\n[eval-magic] {omitted} bytes omitted from the middle; full text: {RUN_RECORD}, tool_invocations ordinal {ordinal}, {field}\n"
        )
    }));
}

/// The largest `value` in `floor..ceiling` for which `fits` holds, found by bisection. The caller
/// has established that `floor` fits and `ceiling` does not. Sizes are not exactly monotonic (a
/// cut can change the fence or the digits of a count), so this finds a value that fits and whose
/// successor does not.
fn largest_fitting(floor: usize, ceiling: usize, fits: impl Fn(usize) -> bool) -> usize {
    let (mut fitting, mut over) = (floor, ceiling.max(floor + 1));
    while over - fitting > 1 {
        let middle = fitting + (over - fitting) / 2;
        if fits(middle) {
            fitting = middle;
        } else {
            over = middle;
        }
    }
    fitting
}

/// Compact text for a tool argument or result: a string as it is, anything else as JSON.
pub(super) fn compact_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        _ => serde_json::to_string(value).unwrap_or_else(|_| "<unavailable>".to_string()),
    }
}

/// The final text of one modified file, as the diff record captured it.
pub(super) struct FinalFile {
    /// What names the file: its path, and the diff's source when it is not the environment's.
    pub(super) heading: String,
    /// The file's size, listed when the file is left out.
    pub(super) bytes: u64,
    pub(super) text: String,
}

/// The section for the files marked in `kept`; the others are listed with their size.
fn final_files_section(files: &[FinalFile], kept: &[bool]) -> String {
    let mut parts = vec!["### Final contents of modified files".to_string()];
    let mut left_out = Vec::new();
    for (file, kept) in files.iter().zip(kept) {
        if *kept {
            let fenced = bounded_fenced("text", &file.text, usize::MAX, "");
            parts.push(format!("#### {}\n{}", file.heading, fenced.content));
        } else {
            left_out.push(format!(
                "- {} ({} bytes; omitted for bundle space)",
                file.heading, file.bytes
            ));
        }
    }
    if !left_out.is_empty() {
        parts.push(left_out.join("\n"));
    }
    parts.join("\n\n")
}

/// The size of the section with every file in it; 0 when there are no files.
pub(super) fn final_files_demand(files: &[FinalFile]) -> usize {
    if files.is_empty() {
        return 0;
    }
    final_files_section(files, &vec![true; files.len()]).len()
}

/// The section in at most `available` bytes, or `None` when there are no files. The largest
/// files are left out first (the later one when sizes tie) and listed at the end; `truncated` is
/// true when any was.
pub(super) fn render_final_files(files: &[FinalFile], available: usize) -> Option<Rendered> {
    if files.is_empty() {
        return None;
    }
    let mut kept = vec![true; files.len()];
    loop {
        let section = final_files_section(files, &kept);
        let truncated = kept.contains(&false);
        if section.len() <= available {
            return Some(Rendered {
                content: section,
                truncated,
            });
        }
        let largest = (0..files.len())
            .filter(|&index| kept[index])
            .max_by_key(|&index| (files[index].bytes, index));
        match largest {
            Some(index) => kept[index] = false,
            // Even the list of omissions does not fit.
            None => {
                return Some(Rendered {
                    content: bounded_excerpt(&section, available, "diff-scope.json").content,
                    truncated: true,
                });
            }
        }
    }
}

/// One patch to place in the bundle.
pub(super) struct PatchInput {
    /// Sub-heading text above this patch; `None` when the bundle holds one diff.
    pub(super) heading: Option<String>,
    pub(super) text: String,
    /// Where the complete patch is; named in a truncation marker.
    pub(super) source: String,
}

/// The sub-heading line above one patch; empty when the bundle holds one diff.
fn heading_line(input: &PatchInput) -> String {
    input
        .heading
        .as_ref()
        .map(|heading| format!("#### {heading}\n"))
        .unwrap_or_default()
}

/// What the headings and the blank lines between blocks cost. It is spent before the patches
/// divide the rest.
fn framing(inputs: &[PatchInput]) -> usize {
    inputs
        .iter()
        .map(|input| heading_line(input).len())
        .sum::<usize>()
        + 2 * inputs.len().saturating_sub(1)
}

/// The smallest space in which `render_patches` keeps every patch whole.
pub(super) fn patch_demand(inputs: &[PatchInput]) -> usize {
    framing(inputs)
        + inputs
            .iter()
            .map(|input| fenced_demand("diff", &input.text))
            .sum::<usize>()
}

/// The patches as one block, fitted into `available` bytes.
pub(super) fn render_patches(inputs: &[PatchInput], available: usize) -> Rendered {
    let headings: Vec<String> = inputs.iter().map(heading_line).collect();
    let demands: Vec<usize> = inputs
        .iter()
        .map(|input| fenced_demand("diff", &input.text))
        .collect();
    let shares = max_min_shares(available.saturating_sub(framing(inputs)), &demands);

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
    use serde_json::{Value, json};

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

    #[test]
    fn patch_demand_is_the_smallest_share_that_keeps_every_patch_whole() {
        let inputs = [
            PatchInput {
                heading: Some("First".to_string()),
                text: "+first line\n".repeat(40),
                source: "/run/diff.patch".to_string(),
            },
            PatchInput {
                heading: Some("Second".to_string()),
                text: "+second line\n".repeat(900),
                source: "/run/diff.second.patch".to_string(),
            },
        ];
        let demand = patch_demand(&inputs);

        assert!(!render_patches(&inputs, demand).truncated);
        assert!(render_patches(&inputs, demand - 1).truncated);
    }

    fn final_file(heading: &str, fill: char, bytes: usize) -> FinalFile {
        FinalFile {
            heading: heading.to_string(),
            bytes: bytes as u64,
            text: fill.to_string().repeat(bytes),
        }
    }

    fn sized_files() -> [FinalFile; 3] {
        [
            final_file("a.rs", 'a', 1_000),
            final_file("big.rs", 'b', 5_000),
            final_file("c.rs", 'c', 2_000),
        ]
    }

    #[test]
    fn final_files_demand_is_zero_without_files_and_none_is_rendered() {
        assert_eq!(final_files_demand(&[]), 0);
        assert!(render_final_files(&[], 1_000).is_none());
    }

    #[test]
    fn final_files_render_whole_when_they_fit() {
        let files = [final_file("a.rs", 'a', 10), final_file("b.rs", 'b', 20)];

        let rendered = render_final_files(&files, final_files_demand(&files)).unwrap();

        assert!(!rendered.truncated);
        assert_eq!(rendered.content.len(), final_files_demand(&files));
        let expected = format!(
            "### Final contents of modified files\n\n#### a.rs\n```text\n{}\n```\n\n#### b.rs\n```text\n{}\n```",
            "a".repeat(10),
            "b".repeat(20)
        );
        assert_eq!(rendered.content, expected);
    }

    #[test]
    fn the_largest_final_file_is_left_out_first_and_listed() {
        let files = sized_files();

        let rendered = render_final_files(&files, final_files_demand(&files) - 1).unwrap();

        assert!(rendered.truncated);
        assert!(!rendered.content.contains(&"b".repeat(100)));
        assert!(rendered.content.contains(&"a".repeat(1_000)));
        assert!(rendered.content.contains(&"c".repeat(2_000)));
        assert!(
            rendered
                .content
                .ends_with("- big.rs (5000 bytes; omitted for bundle space)")
        );
    }

    #[test]
    fn equal_sized_final_files_drop_the_later_one_first() {
        let files = [
            final_file("a.rs", 'a', 1_000),
            final_file("b.rs", 'b', 1_000),
        ];

        let rendered = render_final_files(&files, final_files_demand(&files) - 1).unwrap();

        assert!(rendered.content.contains(&"a".repeat(1_000)));
        assert!(!rendered.content.contains(&"b".repeat(100)));
        assert!(
            rendered
                .content
                .contains("- b.rs (1000 bytes; omitted for bundle space)")
        );
    }

    #[test]
    fn a_final_files_section_never_exceeds_available() {
        let files = sized_files();
        for available in [40, 200, 1_000] {
            let rendered = render_final_files(&files, available).unwrap();
            assert!(rendered.content.len() <= available, "available {available}");
            assert!(rendered.truncated);
        }
    }

    fn invocation(ordinal: u32, name: &str, args: Value, result: Value) -> ToolInvocation {
        ToolInvocation {
            name: name.to_string(),
            args: Some(args),
            ordinal,
            result: Some(result),
        }
    }

    /// The section with the results shortened to their floor and nothing else cut.
    fn size_at_the_result_floor(log: &ToolLog) -> usize {
        log.section(Cut {
            result: RESULT_FLOOR,
            argument: usize::MAX,
            keep_ends: None,
        })
        .len()
    }

    /// Three invocations whose arguments are 3,000 bytes each and whose results
    /// are 20,000, 6,000 and 300 bytes, each result bracketed by BEGIN and END
    /// words that appear nowhere else.
    fn big_and_small_results() -> Vec<ToolInvocation> {
        [(0, 20_000), (1, 6_000), (2, 300)]
            .into_iter()
            .map(|(ordinal, result_len)| {
                let filler = result_len - "RnBEGIN  RnEND".len();
                invocation(
                    ordinal,
                    "Bash",
                    json!({"command": format!("cmd{ordinal} {}", "a".repeat(2_990))}),
                    json!(format!(
                        "R{ordinal}BEGIN {} R{ordinal}END",
                        "r".repeat(filler)
                    )),
                )
            })
            .collect()
    }

    #[test]
    fn a_tool_log_that_fits_is_rendered_whole_with_no_header() {
        let command = "c".repeat(2_000);
        let result = "r".repeat(1_500);
        let invocations = [invocation(
            0,
            "Bash",
            json!({"command": command}),
            json!(result),
        )];
        let log = ToolLog::new(&invocations);

        let rendered = log.render_within(100_000);

        assert!(!rendered.truncated);
        assert!(rendered.content.contains(&command));
        assert!(rendered.content.contains(&result));
        assert!(!rendered.content.contains("Shortened to fit"));
        assert_eq!(log.full_len(), rendered.content.len());
    }

    #[test]
    fn a_whole_tool_log_keeps_the_lines_the_summary_always_had() {
        let invocations = [
            invocation(0, "Read", json!({"file_path": "a.rs"}), json!("ok")),
            invocation(1, "Bash", json!({"command": "ls"}), json!("done")),
        ];

        let rendered = ToolLog::new(&invocations).render_within(100_000);

        assert_eq!(
            rendered.content,
            "## Tool invocation summary\n\n```text\n2 invocation(s); by name: Bash: 1, Read: 1\n\n\
             0. Read\n  args: {\"file_path\":\"a.rs\"}\n  result: ok\n\
             1. Bash\n  args: {\"command\":\"ls\"}\n  result: done\n```"
        );
        let empty = ToolLog::new(&[]).render_within(100_000);
        assert!(empty.content.contains("0 invocation(s); by name: (none)"));
        assert!(!empty.truncated);
    }

    #[test]
    fn results_are_cut_first_and_the_largest_first_while_arguments_stay_whole() {
        let invocations = big_and_small_results();
        let log = ToolLog::new(&invocations);
        let available = (log.full_len() + size_at_the_result_floor(&log)) / 2;

        let rendered = log.render_within(available);

        assert!(rendered.truncated);
        assert!(
            rendered.content.len() <= available,
            "{}",
            rendered.content.len()
        );
        for invocation in &invocations {
            let args = compact_json(invocation.args.as_ref().unwrap());
            assert!(rendered.content.contains(&args), "an argument was cut");
        }
        assert!(rendered.content.contains(&"r".repeat(100)));
        let small = compact_json(invocations[2].result.as_ref().unwrap());
        assert!(
            rendered.content.contains(&small),
            "the 300-byte result stays whole"
        );
        assert!(rendered.content.contains(
            "bytes omitted from the middle; full text: judge-run.json, tool_invocations ordinal 0, result"
        ));
        assert!(rendered.content.contains("R0BEGIN") && rendered.content.contains("R0END"));
        assert!(rendered.content.contains("R1BEGIN") && rendered.content.contains("R1END"));
        assert!(
            rendered
                .content
                .contains("Shortened to fit the bundle: results over ")
        );
        assert!(!rendered.content.contains("arguments over "));
        assert!(!rendered.content.contains("omitted ("));
    }

    #[test]
    fn arguments_are_cut_only_after_results_reach_their_floor() {
        let invocations = big_and_small_results();
        let log = ToolLog::new(&invocations);
        let available = size_at_the_result_floor(&log) - 1_000;

        let rendered = log.render_within(available);

        assert!(rendered.truncated);
        assert!(
            rendered.content.len() <= available,
            "{}",
            rendered.content.len()
        );
        assert!(
            rendered
                .content
                .contains("results over 256 bytes; arguments over "),
            "{}",
            rendered.content
        );
        assert!(
            rendered
                .content
                .contains("tool_invocations ordinal 0, args")
        );
        assert!(rendered.content.contains("R0BEGIN") && rendered.content.contains("R0END"));
        assert!(!rendered.content.contains("omitted ("));
    }

    #[test]
    fn middle_invocations_are_dropped_last_keeping_head_and_tail() {
        let invocations: Vec<ToolInvocation> = (0..200)
            .map(|ordinal| {
                invocation(
                    ordinal,
                    "Bash",
                    json!({"command": format!("c{}", "a".repeat(398))}),
                    json!("r".repeat(400)),
                )
            })
            .collect();
        let log = ToolLog::new(&invocations);
        let available = 20_000;

        let rendered = log.render_within(available);

        assert!(rendered.truncated);
        assert!(
            rendered.content.len() <= available,
            "{}",
            rendered.content.len()
        );
        assert!(rendered.content.contains("\n0. Bash\n"));
        assert!(rendered.content.contains("\n199. Bash\n"));
        assert!(!rendered.content.contains("\n100. Bash\n"));
        assert!(rendered.content.contains("[eval-magic] invocations "));
        assert!(
            rendered
                .content
                .contains("of 200); full text: judge-run.json, tool_invocations")
        );
        let header = rendered
            .content
            .lines()
            .find(|line| line.starts_with("Shortened to fit the bundle: "))
            .expect("a cut section says so");
        assert!(
            header.contains("results over 256 bytes; invocations "),
            "{header}"
        );
        assert!(header.ends_with(" omitted."), "{header}");
        // Keeps an equal number at each end.
        let leading = (0..200)
            .take_while(|ordinal| rendered.content.contains(&format!("\n{ordinal}. Bash\n")))
            .count();
        let trailing = (0..200)
            .rev()
            .take_while(|ordinal| rendered.content.contains(&format!("\n{ordinal}. Bash\n")))
            .count();
        assert!(leading > 0);
        assert_eq!(leading, trailing);
    }

    #[test]
    fn cut_fields_stay_utf8_safe() {
        let invocations: Vec<ToolInvocation> = (0..10)
            .map(|ordinal| {
                invocation(
                    ordinal,
                    "Bash",
                    json!({"command": "é".repeat(2_500)}),
                    json!("é".repeat(5_000)),
                )
            })
            .collect();
        let log = ToolLog::new(&invocations);

        for available in [1_500, 3_000, 9_000, 20_000, 40_000] {
            let rendered = log.render_within(available);
            assert!(rendered.truncated, "available {available}");
            assert!(rendered.content.len() <= available, "available {available}");
            assert!(
                !rendered.content.contains('\u{fffd}'),
                "available {available}"
            );
        }
    }

    #[test]
    fn render_within_never_exceeds_available() {
        let invocations: Vec<ToolInvocation> = (0..60)
            .map(|ordinal| {
                invocation(
                    ordinal,
                    "Bash",
                    json!({"command": format!("run {ordinal} {}", "a".repeat(1_500))}),
                    json!("r".repeat(3_000)),
                )
            })
            .collect();
        let log = ToolLog::new(&invocations);

        for available in [200, 500, 1_000, 5_000, 20_000] {
            let rendered = log.render_within(available);
            assert!(
                rendered.content.len() <= available,
                "available {available} rendered {}",
                rendered.content.len()
            );
            assert!(rendered.truncated, "available {available}");
        }
    }

    #[test]
    fn the_ceiling_counts_content_not_the_marker() {
        let invocations = [invocation(0, "Bash", json!("a"), json!("q".repeat(5_000)))];
        let log = ToolLog::new(&invocations);

        let rendered = log.render_within(800);

        assert!(rendered.truncated);
        assert!(rendered.content.len() <= 800, "{}", rendered.content.len());
        let header = rendered
            .content
            .lines()
            .find(|line| line.starts_with("Shortened to fit the bundle: "))
            .expect("a cut section says so");
        let ceiling: usize = header
            .strip_prefix("Shortened to fit the bundle: results over ")
            .and_then(|rest| rest.strip_suffix(" bytes."))
            .and_then(|digits| digits.parse().ok())
            .unwrap_or_else(|| panic!("unexpected header {header:?}"));
        assert!(ceiling >= RESULT_FLOOR, "{ceiling}");
        assert_eq!(rendered.content.matches('q').count(), ceiling);
    }
}
