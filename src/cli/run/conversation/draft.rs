//! Preserve transcript-reconstructed plan bytes independently of host-file ownership.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::adapters::descriptor_adapter::DescriptorAdapter;
use crate::adapters::observations::read_positioned_jsonl;
use crate::adapters::{HarnessAdapter, TranscriptSummary};
use crate::core::ObservationKind::{PlanDraft, PlanRevision};
use crate::core::capture_attempt::{
    CaptureAttempt, PlanArtifact, PlanCapture, PlanEffect, PlanRound,
};
use crate::core::fs::fnv1a_hex;

use super::plan_phase::replay;

pub(super) struct Drafts {
    pub(super) attempt_id: String,
    retain_artifact: bool,
    paths: BTreeMap<PathBuf, DraftPath>,
    rounds: Vec<PlanRound>,
    latest: Option<(PathBuf, u32, usize)>,
}

#[derive(Default)]
struct DraftPath {
    id: Option<u32>,
    text: Option<String>,
}

impl Drafts {
    pub(super) fn new(attempt_id: String, retain_artifact: bool) -> Self {
        Self {
            attempt_id,
            retain_artifact,
            paths: BTreeMap::new(),
            rounds: Vec::new(),
            latest: None,
        }
    }

    pub(super) fn record(
        &mut self,
        number: u32,
        digest: String,
        summary: &TranscriptSummary,
        root: &Path,
        eval_root: &Path,
        content_field: &str,
    ) {
        let indices: Vec<_> = summary
            .events
            .iter()
            .enumerate()
            .filter_map(|(i, event)| {
                matches!(
                    event,
                    crate::adapters::transcript::TranscriptEvent::ToolInvocation { .. }
                )
                .then_some(i)
            })
            .collect();
        let mut ordered = Vec::new();
        let mut gap = None;
        for (path, revision) in replay(summary, root, eval_root, content_field, |path| {
            self.paths.get(path)?.text.clone()
        }) {
            let current = self.paths.entry(path.clone()).or_default();
            current.text = revision.text.filter(|_| revision.plain_path);
            if let Some(index) = revision
                .gap
                .and_then(|ordinal| indices.get(ordinal as usize))
            {
                gap = Some(gap.map_or(*index, |prior: usize| prior.min(*index)));
            }
            ordered.extend(
                revision
                    .verified
                    .into_iter()
                    .filter_map(|ordinal| Some((*indices.get(ordinal as usize)?, path.clone()))),
            );
        }
        ordered.sort_by_key(|(index, _)| *index);
        let mut effects = Vec::new();
        let mut next_id = self.paths.values().filter(|path| path.id.is_some()).count() as u32 + 1;
        for (summary_index, path) in ordered {
            let current = self.paths.get_mut(&path).expect("a replay path has state");
            let (kind, plan_id) = match current.id {
                Some(id) => (PlanRevision, id),
                None => {
                    let id = next_id;
                    next_id += 1;
                    current.id = Some(id);
                    (PlanDraft, id)
                }
            };
            self.latest = Some((path, number, effects.len()));
            effects.push(PlanEffect {
                kind,
                summary_index,
                plan_id,
            });
        }
        self.rounds.push(PlanRound {
            round: number,
            transcript_digest: digest,
            effects,
            gap,
        });
    }

    pub(super) fn invalidate(&mut self) {
        for path in self.paths.values_mut() {
            path.text = None;
        }
    }

    pub(super) fn persist(
        self,
        attempt: &mut CaptureAttempt,
        root: &Path,
        outputs: &Path,
    ) -> std::io::Result<()> {
        if self.rounds.is_empty() {
            return Ok(());
        }
        let selected =
            self.latest
                .filter(|_| self.retain_artifact)
                .and_then(|(path, round, effect_index)| {
                    let text = self.paths.get(&path)?.text.clone()?;
                    Some(PlanArtifact {
                        round,
                        effect_index,
                        text,
                    })
                });
        let capture = PlanCapture {
            version: 1,
            attempt_id: self.attempt_id,
            rounds: self.rounds,
            selected,
        };
        attempt.save_draft(root, outputs, &capture)
    }
}

pub(super) struct ReadRound {
    pub number: u32,
    pub digest: String,
    pub summary: TranscriptSummary,
    pub attributable: bool,
    pub damaged: bool,
}

/// Parse only a receipted round. A torn tail can leave a usable prefix even
/// when the primary conversation could not complete.
pub(super) fn read_round(
    adapter: &DescriptorAdapter,
    attempt: &CaptureAttempt,
    eval_root: &Path,
    path: &Path,
    complete: bool,
) -> Option<ReadRound> {
    attempt.ensure_current().ok()?;
    let entry = attempt.rounds.last()?;
    let round = entry.number()?;
    let bytes = entry.attributable_bytes(eval_root, path, complete)?;
    let mut file = tempfile::NamedTempFile::new().ok()?;
    let mut damaged = false;
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        let blank = line.iter().all(u8::is_ascii_whitespace);
        if !blank
            && serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(line).is_err()
        {
            damaged = true;
            break;
        }
        file.write_all(line).ok()?;
    }
    let summary = adapter.parse_cli_events_full(file.path()).ok()?;
    let native = adapter.read_observations(&read_positioned_jsonl(file.path()), round);
    let attributable = native.session_ids.len() <= 1
        && entry.expected_session.as_deref().is_none_or(|expected| {
            summary.session_id.as_deref() == Some(expected)
                && native.session_ids.iter().all(|session| expected == session)
        });
    Some(ReadRound {
        number: round,
        digest: fnv1a_hex(&bytes),
        summary,
        attributable,
        damaged,
    })
}
