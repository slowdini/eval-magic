use crate::adapters::HarnessAdapter;
use crate::adapters::observations::{
    LocatedObservation, ObservationSupport, PositionedInput, RoundObservations,
};
use crate::core::{CoverageGapReason, ObservationEvent, ObservationKind, SignalCoverageStatus};

use super::*;

struct FixtureReader;

impl HarnessAdapter for FixtureReader {
    fn label(&self) -> String {
        "test-reader".into()
    }

    fn skills_dir(&self, _: &Path) -> Option<PathBuf> {
        None
    }

    fn cli_events_filename(&self) -> Option<String> {
        Some("reader.jsonl".into())
    }

    fn parse_cli_events_full(&self, path: &Path) -> std::io::Result<TranscriptSummary> {
        if !path.ends_with("turn-1/reader.jsonl") {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        Ok(serde_json::from_value(json!({
            "tool_invocations": [],
            "events": [{"type": "tool_invocation", "ordinal": 92, "name": "Read", "result": "ok"}],
            "final_text": "Earlier answer."
        }))
        .unwrap())
    }

    fn observation_support(&self) -> ObservationSupport {
        use ObservationKind::*;
        ObservationSupport {
            kinds: [ToolCall, ToolResult, Question, Wait, TurnEnd].into(),
            requires_terminal: true,
            ..ObservationSupport::default()
        }
    }

    fn read_observations(&self, input: &PositionedInput, round: u32) -> RoundObservations {
        let events: Vec<_> = input
            .records
            .iter()
            .map(|record| {
                let kind = record.object["kind"].clone();
                let event: ObservationEvent = serde_json::from_value(json!({
                    "round": round, "line": record.line, "source": "transcript",
                    "order": "known", "kind": kind, "actor": "harness"
                }))
                .unwrap();
                LocatedObservation {
                    event,
                    summary_index: record
                        .object
                        .get("index")
                        .and_then(Value::as_u64)
                        .map(|index| index as usize),
                }
            })
            .collect();
        RoundObservations {
            terminal_seen: events
                .iter()
                .any(|item| item.event.kind == ObservationKind::TurnEnd),
            events,
            ..RoundObservations::default()
        }
    }
}

#[test]
fn missing_and_timed_out_rounds_keep_evidence() {
    use ObservationKind::*;
    use SignalCoverageStatus::*;

    let root = TempDir::new().unwrap();
    let iter = dirs(&root);
    let paths = write_iteration(
        &iter,
        &[FixtureTask {
            eval_id: "gap",
            condition: "with_skill",
        }],
    );
    let dispatch: DispatchFile =
        serde_json::from_slice(&fs::read(iter.join("dispatch.json")).unwrap()).unwrap();
    let task = &dispatch.tasks.unwrap()[0];
    let completion: ConversationRecord = serde_json::from_value(json!({
        "status": "timed_out", "delivered_followups": 2, "timed_out_in_round": 3,
        "events": [
            {"type": "user_message", "ordinal": 0, "round": 1, "text": "First"},
            {"type": "user_message", "ordinal": 1, "round": 2, "text": "Second"},
            {"type": "user_message", "ordinal": 2, "round": 3, "text": "Third"}
        ]
    }))
    .unwrap();
    write_transcript_file(&paths[0].outputs_dir, "reader.jsonl",
        b"\n{\"kind\":\"tool_call\",\"index\":0}\n{\"kind\":\"question\",\"index\":97}\nnot JSON\n{\"kind\":\"tool_result\",\"index\":0}\n{\"kind\":\"turn_end\"}\n");
    write_transcript_file(
        &paths[0].outputs_dir.join("turn-3"),
        "reader.jsonl",
        b"{\"kind\":\"question\"}\n",
    );

    let evidence = super::super::conversation::evidence_for_task(
        &FixtureReader,
        task,
        &completion,
        None,
        None,
    );
    assert!(!evidence.transcripts_complete);
    assert_eq!(
        evidence.summary.unwrap().final_text.as_deref(),
        Some("Earlier answer.")
    );
    let observed = evidence.observations;
    assert_eq!(observed.final_message_round, Some(1));
    let calls: Vec<_> = observed
        .events
        .iter()
        .filter(|event| matches!(event.kind, ToolCall | ToolResult))
        .map(|event| (event.kind, event.line, event.conversation_ordinal))
        .collect();
    assert_eq!(
        calls,
        [(ToolCall, Some(2), Some(1)), (ToolResult, Some(5), Some(1))]
    );
    assert!(
        observed
            .events
            .iter()
            .any(|event| event.kind == Question && event.round == 3 && event.line == Some(1))
    );
    let first = &observed.rounds[0].coverage;
    assert_eq!(
        first[&Question].status,
        Gap {
            reason: CoverageGapReason::Uncorrelated
        }
    );
    assert_eq!(first[&Question].from_line, Some(3));
    assert_eq!(
        first[&ToolResult].status,
        Gap {
            reason: CoverageGapReason::Malformed
        }
    );
    assert_eq!(first[&ToolResult].from_line, Some(4));
    assert_eq!(first[&InitialMode].status, Unsupported);
    let second = &observed.rounds[1].coverage;
    assert_eq!(
        second[&Question].status,
        Gap {
            reason: CoverageGapReason::Missing
        }
    );
    assert_eq!(second[&InitialMode].status, Unsupported);
    let third = &observed.rounds[2].coverage;
    assert_eq!(
        third[&Question].status,
        Gap {
            reason: CoverageGapReason::Interrupted
        }
    );
    assert_eq!(third[&Question].from_line, Some(2));

    let mut bounded = completion;
    bounded.status = crate::core::ConversationStatus::Completed;
    bounded.timed_out_in_round = None;
    let evidence =
        super::super::conversation::evidence_for_task(&FixtureReader, task, &bounded, None, None);
    assert_eq!(
        evidence.observations.rounds[2].coverage[&Question].status,
        Gap {
            reason: CoverageGapReason::Interrupted
        }
    );
    write_transcript_file(
        &paths[0].outputs_dir.join("turn-3"),
        "reader.jsonl",
        b"{\"kind\":\"turn_end\"}\n",
    );
    let evidence =
        super::super::conversation::evidence_for_task(&FixtureReader, task, &bounded, None, None);
    assert_eq!(
        evidence.observations.rounds[2].coverage[&Question].status,
        Complete
    );
}
