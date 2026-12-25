//! Assemble optional native observations beside existing conversation evidence.

use super::denial_actions::{attributed_denials, linked_refusals};
use super::project_effects::{self, EffectContext};

use std::collections::BTreeSet;
use std::{fs, path::Path};

use crate::adapters::capabilities::TranscriptParser;
use crate::adapters::claude_code::permission_host::{InteractionLog, LOGGED_KINDS};
use crate::adapters::observations::{
    ObservationGap, ObservationSupport, RoundLaunchFacts, RoundObservations, read_positioned_jsonl,
};
use crate::adapters::registry::{descriptor_digest, descriptor_value_for};
use crate::adapters::{HarnessAdapter, PermissionDenial};
use crate::core::fs::fnv1a_hex;
use crate::core::{
    ConversationEvent, CoverageGapReason, Harness, ObservationActor, ObservationEvent,
    ObservationKind, ObservationOrder, ObservationOutcome, ObservationReaderInfo, ObservationRound,
    ObservationScope, ObservationSource, Observations, PlanRecord, PlanSignal, SessionMode,
    SignalCoverage, SignalCoverageStatus, TurnOrigin,
};
use crate::pipeline::permission_denials::CapturedDenial;

pub(super) fn reader_info(iteration_dir: &Path, harness: Harness) -> Option<ObservationReaderInfo> {
    let transcript = &descriptor_value_for(harness)["transcript"];
    let events_filename = transcript["events_filename"].as_str()?;
    let prepared_digest = fs::read(iteration_dir.join("conditions.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|record| {
            record["harness_descriptor_digest"]
                .as_str()
                .map(str::to_owned)
        });
    Some(ObservationReaderInfo {
        harness: harness.name().to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        effective_digest: descriptor_digest(harness),
        events_filename: events_filename.to_owned(),
        primary: transcript["parser"]
            .as_str()
            .unwrap_or("extract")
            .to_owned(),
        prepared_digest,
        mapping_digest: transcript.get("extract").map(|mapping| {
            fnv1a_hex(&serde_json::to_vec(mapping).expect("a descriptor value serializes"))
        }),
        observation_reader: transcript["observation_reader"].as_str().map(str::to_owned),
    })
}

#[derive(Default)]
pub(super) struct ObservationCapture {
    pub(super) events: Vec<ObservationEvent>,
    pub(super) rounds: Vec<ObservationRound>,
    pub(super) final_message_round: Option<u32>,
    pub(super) launch_facts: Vec<(u32, RoundLaunchFacts)>,
    pub(super) denials: Vec<CapturedDenial>,
}

impl ObservationCapture {
    pub(super) fn with_reader(self, reader: ObservationReaderInfo) -> Observations {
        Observations {
            reader,
            events: self.events,
            rounds: self.rounds,
            attempt_id: None,
            final_message_round: self.final_message_round,
        }
    }
}

pub(super) struct ObservedRound {
    round: u32,
    support: ObservationSupport,
    stream_gap: Option<ObservationGap>,
    native: RoundObservations,
    denials: Vec<CapturedDenial>,
}

impl ObservedRound {
    pub(super) fn missing(
        adapter: &dyn HarnessAdapter,
        round: u32,
        reason: CoverageGapReason,
        effects: &EffectContext<'_>,
    ) -> Self {
        let support = adapter
            .observation_support()
            .with_project_actions(effects.roles);
        Self {
            round,
            support,
            stream_gap: Some(ObservationGap {
                reason,
                line: None,
                block: None,
            }),
            native: RoundObservations::default(),
            denials: Vec::new(),
        }
    }

    pub(super) fn matches_capture(&self, expected: Option<&str>) -> bool {
        self.native
            .capture_identity
            .as_ref()
            .is_none_or(|(attempt, round)| {
                *round == self.round && expected.is_none_or(|id| id == attempt)
            })
    }

    pub(super) fn matches_session(&self, expected: &str) -> bool {
        self.native
            .session_ids
            .iter()
            .map(String::as_str)
            .chain(
                self.native
                    .events
                    .iter()
                    .filter_map(|item| item.event.session_id.as_deref()),
            )
            .all(|session| session == expected)
    }

    /// Read the attributable stream independently of whether its primary summary is usable.
    pub(super) fn read(
        adapter: &dyn HarnessAdapter,
        path: &Path,
        round: u32,
        bounded: bool,
        effects: &EffectContext<'_>,
        plan_round: Option<&crate::core::capture_attempt::PlanRound>,
        denials: Vec<PermissionDenial>,
    ) -> Self {
        let support = adapter
            .observation_support()
            .with_project_actions(effects.roles);
        let mut read = Self {
            round,
            support,
            stream_gap: None,
            native: RoundObservations::default(),
            denials: Vec::new(),
        };
        if read.support.kinds.is_empty() {
            read.denials = denials
                .into_iter()
                .map(|denial| CapturedDenial {
                    denial,
                    round: Some(round),
                    planning_write: false,
                    turned_down_by_policy: false,
                })
                .collect();
            return read;
        }
        let input = read_positioned_jsonl(path);
        read.native = adapter.read_observations(&input, round);
        read.stream_gap = input.gap;
        if !bounded || (read.support.requires_terminal && !read.native.terminal_seen) {
            let interruption = ObservationGap {
                reason: CoverageGapReason::Interrupted,
                line: input.next_line,
                block: None,
            };
            read.stream_gap = Some(
                read.stream_gap
                    .map_or(interruption, |gap| gap.earliest(interruption)),
            );
        }
        let refused =
            if adapter.permission_denials_parser() == Some(TranscriptParser::ClaudeStreamJson) {
                linked_refusals(&denials, &read.native, input.gap)
            } else {
                BTreeSet::new()
            };
        read.denials = attributed_denials(
            round,
            denials,
            &refused,
            &read.native,
            &adapter.tool_vocabulary(),
            |kind| read.coverage(kind),
        );
        if let Some(reader) = read.support.project_action_reader(effects.roles) {
            let actions = read.native.action_input.take();
            project_effects::append(
                &mut read.native,
                actions.as_ref().unwrap_or(&input),
                reader,
                effects,
                plan_round,
                &refused,
            );
        }
        read
    }

    pub(super) fn inspect_stderr(&mut self, bytes: &[u8]) {
        let facts = &mut self.native.launch_facts;
        if facts.host_permission_abort.is_none() {
            facts.host_permission_abort = self
                .support
                .host_abort_stderr
                .and_then(|source| source.find_in(bytes));
        }
    }

    pub(super) fn attach_draft(
        &mut self,
        capture: Option<(
            &crate::core::capture_attempt::PlanRound,
            Option<(usize, &str)>,
        )>,
    ) {
        use ObservationKind::{PlanDraft, PlanRevision, ToolCall, ToolResult};
        let kinds = [PlanDraft, PlanRevision];
        if !kinds.iter().all(|kind| {
            self.support
                .owners
                .get(kind)
                .is_some_and(|owner| owner == "claude-stream-json")
        }) {
            return;
        }
        let Some((capture, artifact)) = capture else {
            for kind in kinds {
                self.support.kinds.remove(&kind);
            }
            return;
        };
        if let Some(index) = capture.gap {
            let call = self
                .native
                .events
                .iter()
                .find(|item| item.event.kind == ToolCall && item.summary_index == Some(index));
            let gap = ObservationGap {
                reason: CoverageGapReason::Uncorrelated,
                line: call.and_then(|item| item.event.line),
                block: call.and_then(|item| item.event.block),
            };
            for kind in kinds {
                self.native.add_gap(kind, gap);
            }
        }
        let mut effects = Vec::new();
        for (index, fact) in capture.effects.iter().enumerate() {
            let mut matches = self.native.events.iter().filter(|item| {
                item.event.kind == ToolResult
                    && item.summary_index == Some(fact.summary_index)
                    && item.event.outcome == Some(ObservationOutcome::Succeeded)
            });
            let Some(anchor) = matches.next().filter(|_| matches.next().is_none()) else {
                self.native.add_gap(
                    fact.kind,
                    ObservationGap {
                        reason: CoverageGapReason::Uncorrelated,
                        line: None,
                        block: None,
                    },
                );
                continue;
            };
            let mut event = anchor.event.clone();
            event.kind = fact.kind;
            event.initiator = Some(ObservationActor::Agent);
            event.scope = Some(ObservationScope::Plan);
            event.plan_id = Some(format!("plan-{}", fact.plan_id));
            event.artifact_path = artifact
                .filter(|(selected, _)| *selected == index)
                .map(|(_, path)| path.to_owned());
            effects.push(crate::adapters::observations::LocatedObservation {
                event,
                summary_index: anchor.summary_index,
            });
        }
        self.native.events.extend(effects);
        self.native
            .events
            .sort_by_key(|item| (item.event.line, item.event.block));
    }

    /// Add what an interactive eval's policy received and decided in this round.
    pub(super) fn attach_interaction(&mut self, log: &InteractionLog) {
        self.support.kinds.extend(LOGGED_KINDS);
        log.observe(self.round, &mut self.native);
        for captured in &mut self.denials {
            captured.turned_down_by_policy = log.turned_down(self.round, &captured.denial);
        }
    }

    /// Keep native event order. Summary fallbacks carry no physical position, and therefore
    /// cannot be inserted between native events based on apparent text or ordinal matches.
    pub(super) fn append(
        mut self,
        capture: &mut ObservationCapture,
        legacy_events: &[ConversationEvent],
        summary_events: &[ConversationEvent],
        plan: Option<&PlanRecord>,
    ) {
        capture.denials.append(&mut self.denials);
        // The native presentation and policy decision have their own source positions.
        // A subsequent runner instruction starts implementation without a second approval.
        let plan = plan.filter(|plan| {
            !matches!(
                plan.signal,
                PlanSignal::ExitPlanMode | PlanSignal::CodexPlan
            )
        });
        let mut approval_ordinal = None;
        for legacy in legacy_events {
            if let Some(opening) = opening_turn(legacy) {
                if opening.actor == ObservationActor::Runner {
                    approval_ordinal = opening.conversation_ordinal;
                }
                capture.events.push(opening);
            }
        }
        if let Some(plan) = plan
            && plan.approved_in_round == Some(self.round)
        {
            let mut approved = runner_plan_event(self.round, ObservationKind::PlanApproved);
            approved.conversation_ordinal = approval_ordinal;
            if approval_ordinal.is_some() {
                approved.order = ObservationOrder::Known;
            }
            approved.outcome = Some(ObservationOutcome::Approved);
            capture.events.push(approved);
        }

        let mut anchored: BTreeSet<_> = self
            .native
            .covered_result_indices
            .iter()
            .filter_map(|&index| {
                linked_ordinal(summary_events.get(index)?, ObservationKind::ToolResult)
            })
            .map(|ordinal| (ObservationKind::ToolResult, ordinal))
            .collect();
        for native in self.native.events.drain(..) {
            let mut event = native.event;
            event.round = self.round;
            event.conversation_ordinal = None;
            if let Some(index) = native.summary_index {
                event.conversation_ordinal = summary_events
                    .get(index)
                    .and_then(|summary| linked_ordinal(summary, event.kind));
                if let Some(ordinal) = event.conversation_ordinal {
                    anchored.insert((event.kind, ordinal));
                } else {
                    let gap = ObservationGap {
                        reason: CoverageGapReason::Uncorrelated,
                        line: event.line,
                        block: event.block,
                    };
                    self.native
                        .gaps
                        .entry(event.kind)
                        .and_modify(|prior| *prior = prior.earliest(gap))
                        .or_insert(gap);
                }
            }
            capture.events.push(event);
        }
        for legacy in legacy_events {
            append_fallbacks(legacy, &anchored, &mut capture.events);
        }
        if let Some(plan) = plan
            && plan.presented_in_round == self.round
        {
            let mut presented = runner_plan_event(self.round, ObservationKind::PlanPresented);
            let signal = match plan.signal {
                PlanSignal::PlanFile => "plan_file",
                PlanSignal::Responder => "responder",
                PlanSignal::FinalMessage => "final_message",
                PlanSignal::ExitPlanMode => "exit_plan_mode",
                PlanSignal::CodexPlan => "codex_plan",
            };
            presented.name = Some(signal.to_owned());
            capture.events.push(presented);
        }
        let facts = std::mem::take(&mut self.native.launch_facts);
        let reported_switch_control = facts.reported_switch_control;
        if facts.tool_inventory.is_some() || facts.host_permission_abort.is_some() {
            capture.launch_facts.push((self.round, facts));
        }
        capture.rounds.push(ObservationRound {
            round: self.round,
            coverage: ObservationKind::ALL
                .iter()
                .map(|&kind| (kind, self.coverage(kind)))
                .collect(),
            switch_control: reported_switch_control.map(|(control, line)| {
                let mode_gap = self
                    .native
                    .gaps
                    .get(&ObservationKind::InitialMode)
                    .copied()
                    .into_iter()
                    .chain(self.stream_gap)
                    .reduce(ObservationGap::earliest);
                if mode_gap.is_some_and(|gap| gap.line <= Some(line)) {
                    crate::core::SwitchControl::Unknown
                } else {
                    control
                }
            }),
            capability_differences: Vec::new(),
        });
    }

    fn coverage(&self, kind: ObservationKind) -> SignalCoverage {
        let supported = self.support.kinds.contains(&kind);
        let gap = match (self.stream_gap, self.native.gaps.get(&kind).copied()) {
            (Some(stream), Some(local)) => Some(stream.earliest(local)),
            (stream, local) => stream.or(local),
        };
        let mut coverage = SignalCoverage {
            status: SignalCoverageStatus::Unsupported,
            source: None,
            from_line: None,
            from_block: None,
        };
        if supported {
            coverage.source = Some(ObservationSource::Transcript);
            coverage.status = SignalCoverageStatus::Complete;
            if let Some(gap) = gap {
                coverage.status = SignalCoverageStatus::Gap { reason: gap.reason };
                coverage.from_line = gap.line;
                coverage.from_block = gap.block;
            }
        }
        coverage
    }
}

fn opening_turn(event: &ConversationEvent) -> Option<ObservationEvent> {
    let ConversationEvent::UserMessage {
        ordinal,
        round,
        text,
        origin,
        mode,
    } = event
    else {
        return None;
    };
    let actor = match origin {
        None => ObservationActor::User,
        Some(TurnOrigin::Responder { .. }) => ObservationActor::Responder,
        Some(TurnOrigin::Runner { .. }) => ObservationActor::Runner,
    };
    let mut opening = ObservationEvent::new(
        *round,
        ObservationSource::Runner,
        ObservationKind::UserMessage,
        actor,
    );
    opening.order = ObservationOrder::Known;
    opening.conversation_ordinal = Some(*ordinal);
    opening.text = Some(text.clone());
    opening.mode = mode.map(|mode| match mode {
        SessionMode::Plan => "plan".into(),
        SessionMode::Act => "act".into(),
    });
    Some(opening)
}

fn runner_plan_event(round: u32, kind: ObservationKind) -> ObservationEvent {
    let mut event = ObservationEvent::new(
        round,
        ObservationSource::Runner,
        kind,
        ObservationActor::Runner,
    );
    event.initiator = Some(ObservationActor::Runner);
    event.scope = Some(ObservationScope::Plan);
    event
}

fn linked_ordinal(event: &ConversationEvent, kind: ObservationKind) -> Option<u32> {
    use ObservationKind::*;
    match event {
        ConversationEvent::AssistantMessage { ordinal, .. }
            if !matches!(kind, ToolCall | ToolResult) =>
        {
            Some(*ordinal)
        }
        ConversationEvent::ToolInvocation { ordinal, .. } if kind != AssistantMessage => {
            Some(*ordinal)
        }
        _ => None,
    }
}

fn append_fallbacks(
    legacy: &ConversationEvent,
    anchored: &BTreeSet<(ObservationKind, u32)>,
    events: &mut Vec<ObservationEvent>,
) {
    use ObservationActor::{Agent, Harness};
    use ObservationKind::*;
    let mut push = |kind, actor, round, ordinal, name: Option<&String>, text: Option<&String>| {
        if !anchored.contains(&(kind, ordinal)) {
            let mut event =
                ObservationEvent::new(round, ObservationSource::Transcript, kind, actor);
            event.conversation_ordinal = Some(ordinal);
            event.name = name.cloned();
            event.text = text.cloned();
            events.push(event);
        }
    };
    match legacy {
        ConversationEvent::AssistantMessage {
            ordinal,
            round,
            text,
        } => {
            push(AssistantMessage, Agent, *round, *ordinal, None, Some(text));
        }
        ConversationEvent::ToolInvocation {
            ordinal,
            round,
            name,
            result,
            ..
        } => {
            push(ToolCall, Agent, *round, *ordinal, Some(name), None);
            if result.is_some() {
                push(ToolResult, Harness, *round, *ordinal, Some(name), None);
            }
        }
        ConversationEvent::UserMessage { .. } => {}
    }
}
