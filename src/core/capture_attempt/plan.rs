//! Attempt receipts for transcript-reconstructed plans.

use std::io::Write;

use super::*;
use crate::core::ObservationKind;

const METADATA: &str = "plan-observations.json";
const ARTIFACT: &str = "plan.md";

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct DraftReceipt {
    root: PathBuf,
    outputs: PathBuf,
    metadata: Fingerprint,
    artifact: Option<Fingerprint>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanCapture {
    pub version: u32,
    pub attempt_id: String,
    pub rounds: Vec<PlanRound>,
    pub selected: Option<PlanArtifact>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanRound {
    pub round: u32,
    pub transcript_digest: String,
    pub effects: Vec<PlanEffect>,
    pub gap: Option<usize>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanEffect {
    pub kind: ObservationKind,
    pub summary_index: usize,
    pub plan_id: u32,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanArtifact {
    pub round: u32,
    pub effect_index: usize,
    pub text: String,
}

impl CaptureAttempt {
    pub(crate) fn save_draft(
        &mut self,
        root: &Path,
        outputs: &Path,
        capture: &PlanCapture,
    ) -> io::Result<()> {
        self.ensure_current()?;
        let metadata_path = outputs.join(METADATA);
        checked_path(root, &metadata_path, false)?;
        let artifact = if let Some(selected) = &capture.selected {
            let path = outputs.join(ARTIFACT);
            checked_path(root, &path, false)?;
            let mut file = tempfile::NamedTempFile::new_in(outputs)?;
            file.write_all(selected.text.as_bytes())?;
            file.persist_noclobber(&path)?;
            Some(
                read_file(root, &path)?
                    .ok_or_else(|| io::Error::other("draft disappeared"))?
                    .1,
            )
        } else {
            None
        };
        let bind = (|| {
            write_json_atomic(&metadata_path, capture)?;
            let (_, metadata) = read_file(root, &metadata_path)?.ok_or_else(|| {
                io::Error::other("plan observation metadata disappeared before receipt binding")
            })?;
            self.ensure_current()?;
            self.draft = Some(DraftReceipt {
                root: root.into(),
                outputs: outputs.into(),
                metadata,
                artifact: artifact.clone(),
            });
            self.save()
        })();
        if bind.is_err()
            && let Some(written) = artifact
        {
            let path = outputs.join(ARTIFACT);
            if matching_artifact(
                root,
                &path,
                &written,
                capture
                    .selected
                    .as_ref()
                    .map(|selected| selected.text.as_str())
                    .unwrap_or_default(),
            ) && self.ensure_current().is_ok()
            {
                let _ = fs::remove_file(path);
            }
        }
        bind
    }

    pub(crate) fn read_draft(&self, root: &Path, outputs: &Path) -> Option<PlanCapture> {
        let receipt = self.draft.as_ref()?;
        if root != receipt.root || outputs != receipt.outputs {
            return None;
        }
        let (bytes, fingerprint) =
            read_file(&receipt.root, &receipt.outputs.join(METADATA)).ok()??;
        if fingerprint != receipt.metadata {
            return None;
        }
        let mut capture: PlanCapture = serde_json::from_slice(&bytes).ok()?;
        if capture.version != 1
            || capture.attempt_id != self.attempt_id
            || capture
                .rounds
                .windows(2)
                .any(|pair| pair[0].round >= pair[1].round)
            || capture.rounds.iter().any(|round| {
                !self
                    .rounds
                    .iter()
                    .any(|entry| entry.number() == Some(round.round))
                    || round.effects.iter().any(|effect| {
                        !matches!(
                            effect.kind,
                            ObservationKind::PlanDraft | ObservationKind::PlanRevision
                        )
                    })
                    || round
                        .effects
                        .windows(2)
                        .any(|pair| pair[0].summary_index >= pair[1].summary_index)
            })
        {
            return None;
        }
        if capture.selected.as_ref().is_some_and(|selected| {
            !capture.rounds.iter().any(|round| {
                round.round == selected.round && round.effects.get(selected.effect_index).is_some()
            })
        }) {
            capture.selected = None;
        }
        Some(capture)
    }

    /// Return the run-owned artifact only after matching its bytes to the receipt's replay.
    pub(crate) fn verified_draft_path(&self, selected: &PlanArtifact) -> Option<PathBuf> {
        let receipt = self.draft.as_ref()?;
        let path = receipt.outputs.join(ARTIFACT);
        let prior = receipt.artifact.as_ref()?;
        matching_artifact(&receipt.root, &path, prior, &selected.text).then_some(path)
    }

    pub(crate) fn clear_previous_draft(&self, root: &Path, outputs: &Path) -> io::Result<()> {
        let Some(capture) = self.read_draft(root, outputs) else {
            return Ok(());
        };
        if let Some(path) = capture
            .selected
            .as_ref()
            .and_then(|draft| self.verified_draft_path(draft))
        {
            fs::remove_file(path)?;
        }
        fs::remove_file(outputs.join(METADATA))?;
        Ok(())
    }
}

fn matching_artifact(root: &Path, path: &Path, prior: &Fingerprint, text: &str) -> bool {
    read_file(root, path)
        .ok()
        .flatten()
        .is_some_and(|(bytes, current)| {
            (prior.device, prior.inode) == (current.device, current.inode)
                && bytes == text.as_bytes()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_a_previous_draft_preserves_an_identical_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut attempt = CaptureAttempt::start(
            root,
            CaptureTask::new("case", "condition", None),
            "prior".into(),
            "events.jsonl".into(),
        )
        .unwrap();
        let opening = ConversationEvent::UserMessage {
            ordinal: 0,
            round: 1,
            text: "Try again.".into(),
            origin: None,
            mode: None,
        };
        attempt.enter(root, root, &opening, None, None).unwrap();
        let capture = PlanCapture {
            version: 1,
            attempt_id: attempt.attempt_id.clone(),
            rounds: vec![PlanRound {
                round: 1,
                transcript_digest: "capture".into(),
                gap: None,
                effects: vec![PlanEffect {
                    kind: ObservationKind::PlanDraft,
                    summary_index: 0,
                    plan_id: 1,
                }],
            }],
            selected: Some(PlanArtifact {
                round: 1,
                effect_index: 0,
                text: "draft bytes".into(),
            }),
        };
        attempt.save_draft(root, root, &capture).unwrap();
        let path = root.join(ARTIFACT);
        let replacement = root.join("replacement");
        fs::write(&replacement, "draft bytes").unwrap();
        fs::rename(replacement, &path).unwrap();

        attempt.clear_previous_draft(root, root).unwrap();
        assert!(!root.join(METADATA).exists());
        assert_eq!(fs::read_to_string(&path).unwrap(), "draft bytes");
    }
}
