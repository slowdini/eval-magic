use std::fs;

use crate::core::CoverageGapReason;

use super::read_positioned_jsonl;

#[test]
fn positioned_input_keeps_both_sides_of_bad_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("events.jsonl");
    fs::write(
        &path,
        b"{\"kind\":\"first\"}\n\n   \r\n{\"torn\":\"\xc3\n42\ninvalid\n{\"kind\":\"late\"}",
    )
    .unwrap();
    let input = read_positioned_jsonl(&path);
    assert_eq!(
        input
            .records
            .iter()
            .map(|record| record.line)
            .collect::<Vec<_>>(),
        [1, 7]
    );
    assert_eq!(input.records[0].object["kind"], "first");
    assert_eq!(input.records[1].object["kind"], "late");
    assert_eq!(input.gap.unwrap().reason, CoverageGapReason::Malformed);
    assert_eq!(input.gap.unwrap().line, Some(4));
    assert_eq!(input.next_line, Some(8));
}
