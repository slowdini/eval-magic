//! Offline subject launch expectations and evidence available from the resolved reader.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

pub use crate::core::SwitchControl as SubjectSwitch;
use crate::core::{ObservationKind, SessionMode};

use super::capabilities::InteractionHost;
use super::descriptor::layers::Layer;
use super::descriptor::{
    EMBEDDED_DESCRIPTORS, HarnessDescriptor, InitialSubjectStdin, TranscriptSection,
    finalize_descriptor, parse_descriptor_value,
};
use super::registry::HarnessInfo;

// Keep the 2.1.346 comparison limited to the documented launch, including its
// setting sources. A transport-only override says nothing about tool exposure.
const CLAUDE_PROTOCOL_TEMPLATE: &str = r#"cd <eval-root> && exec claude -p --setting-sources project,local --input-format stream-json --output-format stream-json --verbose \
  --permission-prompt-tool stdio --disallowed-tools ExitPlanMode AskUserQuestion SendToProject SendToProjectContext{mode_args}{model_arg} \
  > <outputs_dir>/claude-events.jsonl \
  2> <outputs_dir>/claude-stderr.log"#;
const CLAUDE_PROTOCOL_EXCLUSIONS: &[&str] = &[
    "ExitPlanMode",
    "AskUserQuestion",
    "SendToProject",
    "SendToProjectContext",
];

/// Tools Claude Code offers only when something can answer their requests. `EnterPlanMode` is the
/// third.
const CLAUDE_HOST_TOOLS: &[&str] = &["AskUserQuestion", "ExitPlanMode"];

/// The source of what only the permission host knows: what was decided, and by whom.
const INTERACTION_LOG: &str = "interaction log";

static BUILT_INS: LazyLock<BTreeMap<String, HarnessDescriptor>> = LazyLock::new(|| {
    EMBEDDED_DESCRIPTORS
        .iter()
        .map(|(path, toml)| {
            let value = parse_descriptor_value(toml, path).expect("bundled harness TOML parses");
            let descriptor = finalize_descriptor(&value, path).expect("bundled harness validates");
            (descriptor.label.clone(), descriptor)
        })
        .collect()
});

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureCapabilities {
    initial: LaunchCapabilities,
    resume: LaunchCapabilities,
    /// The launches of an eval with an `interaction` setting. Absent when the harness cannot run
    /// one, and from an iteration that has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    interactive: Option<Box<CaptureCapabilities>>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchCapabilities {
    pub runner_modes: Vec<SessionMode>,
    pub delivery: PromptDelivery,
    pub subject_switch: SubjectSwitch,
    pub profile: LaunchProfile,
    pub claude_roster: Option<ClaudeRosterExpectation>,
    pub signals: BTreeMap<ObservationKind, SignalCapability>,
    pub plan_artifact: SignalCapability,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PromptDelivery {
    File,
    Text,
    ClaudeStreamJson,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LaunchProfile {
    BuiltIn,
    ClaudeStdioPermission,
    ClaudePermissionHost,
    CodexAppServer,
    UnverifiedOverride,
    Custom,
    Unavailable,
}

/// Version-scoped expectations for one Claude launch. Compare only with
/// inventory local to the inspected launch and round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeRosterExpectation {
    pub observed_version: String,
    pub enter_plan_mode_offered: bool,
    /// The other tools that only this launch offers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offered_tools: Vec<String>,
    pub excluded_tools: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CaptureSupport {
    Direct,
    TextOnly,
    Unavailable,
    Unknown,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalCapability {
    pub support: CaptureSupport,
    pub source: String,
    pub conditions: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub transcript: bool,
}

impl SignalCapability {
    fn new(support: CaptureSupport, source: impl Into<String>, conditions: &'static str) -> Self {
        Self {
            support,
            source: source.into(),
            conditions: conditions.into(),
            transcript: false,
        }
    }
}

#[derive(Clone, Copy)]
enum SubjectLaunch {
    Ordinary,
    Interactive,
    PrivateCodex,
}

impl CaptureCapabilities {
    pub fn resolve(info: &HarnessInfo) -> Self {
        Self::resolve_effective(info, info.descriptor)
    }

    pub(crate) fn resolve_effective(info: &HarnessInfo, descriptor: &HarnessDescriptor) -> Self {
        let baseline = info
            .sources
            .iter()
            .any(|(layer, _)| *layer == Layer::Embedded)
            .then(|| BUILT_INS.get(info.label))
            .flatten();
        let phases = |launch| Self {
            initial: LaunchCapabilities::resolve(descriptor, baseline, false, launch),
            resume: LaunchCapabilities::resolve(descriptor, baseline, true, launch),
            interactive: None,
        };
        Self {
            interactive: descriptor
                .interaction_support()
                .is_ok()
                .then(|| Box::new(phases(SubjectLaunch::Interactive))),
            ..phases(SubjectLaunch::Ordinary)
        }
    }

    /// Private Git uses the app-server capture in Act mode only.
    pub(crate) fn private_codex(descriptor: &HarnessDescriptor) -> Self {
        let phase = |resumed| {
            LaunchCapabilities::resolve(descriptor, None, resumed, SubjectLaunch::PrivateCodex)
        };
        Self {
            initial: phase(false),
            resume: phase(true),
            interactive: None,
        }
    }

    /// Leave out the interactive launches, for an iteration that has none.
    pub(crate) fn without_interactive(self) -> Self {
        Self {
            interactive: None,
            ..self
        }
    }

    /// The launches of a task, by whether its eval is interactive.
    pub fn for_task(&self, interactive: bool) -> Option<&Self> {
        if interactive {
            self.interactive.as_deref()
        } else {
            Some(self)
        }
    }

    pub fn for_phase(&self, resumed: bool) -> &LaunchCapabilities {
        if resumed { &self.resume } else { &self.initial }
    }
}

impl LaunchCapabilities {
    fn resolve(
        descriptor: &HarnessDescriptor,
        baseline: Option<&HarnessDescriptor>,
        resumed: bool,
        launch: SubjectLaunch,
    ) -> Self {
        let interactive = matches!(launch, SubjectLaunch::Interactive);
        let (template, delivery) = if descriptor.transcript.is_some() {
            phase_template(descriptor, resumed)
        } else {
            (None, PromptDelivery::Unknown)
        };
        let codex = matches!(launch, SubjectLaunch::PrivateCodex)
            || (interactive && descriptor.codex_interactive());
        let profile = match (template, baseline) {
            _ if codex => LaunchProfile::CodexAppServer,
            (None, _) => LaunchProfile::Unavailable,
            (Some(_), None) => LaunchProfile::Custom,
            (Some(template_text), Some(base))
                if matching_launch_arguments(descriptor, base, template_text)
                    && (!interactive || descriptor.interaction == base.interaction)
                    && (template, delivery) == phase_template(base, resumed) =>
            {
                match descriptor.interaction.as_ref().filter(|_| interactive) {
                    Some(interaction) => match interaction.host {
                        InteractionHost::CodexAppServer => LaunchProfile::CodexAppServer,
                        InteractionHost::ClaudePermissionTool => {
                            LaunchProfile::ClaudePermissionHost
                        }
                    },
                    None => LaunchProfile::BuiltIn,
                }
            }
            (Some(CLAUDE_PROTOCOL_TEMPLATE), Some(base))
                if !resumed
                    && !interactive
                    && base.label == "claude-code"
                    && delivery == PromptDelivery::ClaudeStreamJson
                    && matching_launch_arguments(descriptor, base, CLAUDE_PROTOCOL_TEMPLATE) =>
            {
                LaunchProfile::ClaudeStdioPermission
            }
            (Some(_), Some(_)) => LaunchProfile::UnverifiedOverride,
        };
        let names = |tools: &[&str]| tools.iter().map(|&name| name.to_owned()).collect();
        let claude_roster = if descriptor.label != "claude-code" {
            None
        } else {
            match profile {
                LaunchProfile::BuiltIn if !resumed => Some(ClaudeRosterExpectation {
                    observed_version: "2.1.346".into(),
                    enter_plan_mode_offered: false,
                    offered_tools: Vec::new(),
                    excluded_tools: Vec::new(),
                }),
                LaunchProfile::ClaudeStdioPermission => Some(ClaudeRosterExpectation {
                    observed_version: "2.1.346".into(),
                    enter_plan_mode_offered: true,
                    offered_tools: Vec::new(),
                    excluded_tools: names(CLAUDE_PROTOCOL_EXCLUSIONS),
                }),
                LaunchProfile::ClaudePermissionHost => Some(ClaudeRosterExpectation {
                    observed_version: "2.1.354".into(),
                    enter_plan_mode_offered: true,
                    offered_tools: names(CLAUDE_HOST_TOOLS),
                    excluded_tools: Vec::new(),
                }),
                _ => None,
            }
        };
        let available = template.is_some();
        let plan_mode = available && ((codex && interactive) || descriptor.plan_mode.is_some());
        let runner_modes = if plan_mode {
            vec![SessionMode::Act, SessionMode::Plan]
        } else if available {
            vec![SessionMode::Act]
        } else {
            Vec::new()
        };
        let subject_switch = if codex {
            SubjectSwitch::UserOnly
        } else if claude_roster
            .as_ref()
            .is_some_and(|roster| roster.enter_plan_mode_offered)
        {
            SubjectSwitch::Agent
        } else {
            SubjectSwitch::Unknown
        };
        let projected = codex.then(|| descriptor.app_reader());
        let descriptor = projected.as_ref().unwrap_or(descriptor);
        let reader = descriptor.transcript.as_ref();
        let support = descriptor.observation_support();
        let claude_drafts = support.kinds.contains(&ObservationKind::PlanDraft)
            && support
                .owners
                .get(&ObservationKind::PlanDraft)
                .is_some_and(|owner| owner == "claude-stream-json");
        let summary = SummaryEvidence::resolve(reader);
        let effect_reader = support.project_action_reader(&descriptor.tools.vocabulary());
        let signals = ObservationKind::ALL
            .iter()
            .map(|&kind| {
                let row = if !available {
                    SignalCapability::new(
                        CaptureSupport::Unavailable,
                        "descriptor",
                        "no launch for this phase",
                    )
                } else if matches!(
                    kind,
                    ObservationKind::PlanDraft | ObservationKind::PlanRevision
                ) && !support.kinds.contains(&kind)
                    && support
                        .owners
                        .get(&kind)
                        .is_some_and(|owner| owner == "claude-stream-json")
                {
                    SignalCapability::new(
                        CaptureSupport::Unavailable,
                        "claude-stream-json",
                        "requires a declared plan-file root",
                    )
                } else if support.kinds.contains(&kind) {
                    let source = support
                        .owners
                        .get(&kind)
                        .map(String::as_str)
                        .or_else(|| {
                            effect_reader
                                .filter(|_| kind == ObservationKind::ProjectChange)
                                .map(|reader| {
                                    match support
                                        .owners
                                        .get(&ObservationKind::ToolCall)
                                        .map(String::as_str)
                                    {
                                        Some("codex-app-server") => "codex-app-server",
                                        _ => reader.name(),
                                    }
                                })
                        })
                        .unwrap_or_else(|| summary.source(kind).unwrap_or("transcript"));
                    SignalCapability {
                        transcript: true,
                        ..SignalCapability::new(
                            CaptureSupport::Direct,
                            source,
                            if kind == ObservationKind::InitialMode
                                && reader.is_some_and(TranscriptSection::reports_switch_control)
                            {
                                "switch control depends on the explicit per-round launch report"
                            } else {
                                native_conditions(kind, source, summary.flat_tools)
                            },
                        )
                    }
                } else {
                    fallback_signal(kind, &summary, plan_mode, resumed, interactive && !codex)
                };
                (kind, row)
            })
            .collect();
        let plan_artifact = if available && claude_drafts {
            SignalCapability::new(
                CaptureSupport::Direct,
                "runner plan record",
                "outputs/plan.md for an accepted plan or an attributable verified draft",
            )
        } else if plan_mode {
            SignalCapability::new(
                CaptureSupport::Direct,
                "runner plan record",
                "outputs/plan.md after the runner accepts a presented plan",
            )
        } else {
            SignalCapability::new(
                CaptureSupport::Unavailable,
                "runner plan record",
                "requires a runner-started plan phase",
            )
        };
        Self {
            runner_modes,
            delivery,
            subject_switch,
            profile,
            claude_roster,
            signals,
            plan_artifact,
        }
    }
}

pub(crate) fn codex_interaction_support(descriptor: &HarnessDescriptor) -> Result<bool, String> {
    super::codex::profile::check(descriptor, &BUILT_INS["codex"])
}

/// A frozen stock Codex launch sets the native patch tool's working directory.
pub(crate) fn codex_patch_uses_task_root(descriptor: &HarnessDescriptor, resumed: bool) -> bool {
    let baseline = &BUILT_INS["codex"];
    let phase = phase_template(descriptor, resumed);
    descriptor.label == baseline.label
        && phase.0.is_some()
        && phase == phase_template(baseline, resumed)
        && descriptor.dispatch.env == baseline.dispatch.env
}

fn phase_template(descriptor: &HarnessDescriptor, resumed: bool) -> (Option<&str>, PromptDelivery) {
    if resumed {
        return match &descriptor.conversation {
            Some(conversation) => (
                Some(&conversation.resume_exec_template),
                PromptDelivery::Text,
            ),
            None => (None, PromptDelivery::Unknown),
        };
    }
    if let Some(initial) = &descriptor.dispatch.initial_subject {
        let delivery = match initial.stdin {
            InitialSubjectStdin::Text => PromptDelivery::Text,
            InitialSubjectStdin::ClaudeStreamJson => PromptDelivery::ClaudeStreamJson,
        };
        return (Some(&initial.exec_template), delivery);
    }
    let template = descriptor.dispatch.exec_template.as_deref();
    let delivery = if template.is_some_and(|template| template.contains("<dispatch_prompt_path>")) {
        PromptDelivery::File
    } else {
        PromptDelivery::Unknown
    };
    (template, delivery)
}

fn matching_launch_arguments(
    descriptor: &HarnessDescriptor,
    baseline: &HarnessDescriptor,
    template: &str,
) -> bool {
    fn mode_args(d: &HarnessDescriptor) -> Option<(&str, &str)> {
        d.plan_mode
            .as_ref()
            .map(|plan| (plan.act_args.as_str(), plan.plan_args.as_str()))
    }
    fn model_flag(d: &HarnessDescriptor) -> Option<&str> {
        d.model.as_ref().map(|model| model.flag.as_str())
    }
    (!template.contains("{mode_args}") || mode_args(descriptor) == mode_args(baseline))
        && (!template.contains("{model_arg}") || model_flag(descriptor) == model_flag(baseline))
        && (!template.contains("{guard_args}")
            || descriptor.dispatch.guard_args == baseline.dispatch.guard_args)
        && descriptor.dispatch.env == baseline.dispatch.env
}

struct SummaryEvidence {
    message_source: Option<String>,
    tool_source: Option<String>,
    flat_tools: bool,
    tool_results: bool,
}

impl SummaryEvidence {
    fn resolve(transcript: Option<&TranscriptSection>) -> Self {
        let parser = transcript.and_then(|transcript| transcript.parser);
        let extract = transcript.and_then(|transcript| transcript.extract.as_ref());
        let tools = extract.and_then(|extract| extract.tools.as_ref());
        let named = parser.map(serialized_name);
        let message_source = named.clone().or_else(|| {
            let extract = extract?;
            if extract.assistant_messages.is_some() {
                Some("transcript.extract.assistant_messages".into())
            } else {
                extract
                    .final_text
                    .as_ref()
                    .map(|_| "transcript.extract.final_text".into())
            }
        });
        Self {
            message_source,
            tool_source: named.or_else(|| tools.map(|_| "transcript.extract.tools".into())),
            flat_tools: tools.is_some(),
            tool_results: parser.is_some()
                || tools.is_some_and(|tools| !tools.result_coalesce.is_empty()),
        }
    }

    fn source(&self, kind: ObservationKind) -> Option<&str> {
        use ObservationKind::*;
        match kind {
            AssistantMessage | Question | TransitionAttempt => self.message_source.as_deref(),
            ToolCall => self.tool_source.as_deref(),
            ToolResult if self.tool_results => self.tool_source.as_deref(),
            _ => None,
        }
    }
}

pub(crate) fn serialized_name(value: impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(name)) => name,
        _ => unreachable!("capability labels serialize as strings"),
    }
}

fn native_conditions(kind: ObservationKind, source: &str, flat_tools: bool) -> &'static str {
    use ObservationKind::*;
    match kind {
        ToolCall | ToolResult if matches!(source, "codex-items" | "codex-app-server") => {
            "requires a matched native item start and completion for a known interval"
        }
        ToolCall if flat_tools => {
            "locates the combined tool item where call start order is unknown"
        }
        ToolResult if flat_tools => {
            "locates the selected result in the tool item with success unverified"
        }
        TransitionAttempt => "requires a structured attempt record",
        TransitionOutcome => "requires an explicit outcome linked to the attempt",
        ModeChange => "requires an observed mode change and correlation to attribute it",
        Question => "requires a structured question record",
        Reply if source == "codex-app-server" => {
            "requires a decision and either a successful steer with a matching echo or a blocking answer with a matching resolution"
        }
        PlanPresented if source == "codex-app-server" => {
            "requires a completed native plan item in a Plan turn"
        }
        PlanApproved if source == "codex-app-server" => {
            "requires policy approval of a specific native proposal in a Plan turn"
        }
        PlanDraft | PlanRevision if source == "claude-stream-json" => {
            "requires a verified write or revision under the declared plan-file root"
        }
        ProjectChange
            if matches!(
                source,
                "codex-items" | "codex-app-server" | "claude-stream-json"
            ) =>
        {
            "requires attributable actions, resolved targets and verified outcomes"
        }
        ProjectChange => "requires a matching edit record with outcome and source position",
        TurnEnd => "requires a recognized terminal record",
        _ => "requires matching structured records",
    }
}

fn fallback_signal(
    kind: ObservationKind,
    summary: &SummaryEvidence,
    plan_mode: bool,
    resumed: bool,
    interactive: bool,
) -> SignalCapability {
    use CaptureSupport::*;
    use ObservationKind::*;
    let row = SignalCapability::new;
    match kind {
        PlanPresented | PlanApproved | Reply if interactive => row(
            Direct,
            INTERACTION_LOG,
            "when the interaction policy reviews a question or plan inside the session",
        ),
        UserMessage => row(
            Direct,
            "runner conversation",
            "records the prompt supplied by the runner",
        ),
        PlanPresented if plan_mode => row(
            Direct,
            "runner plan record",
            "when the runner records a presentation in a plan phase",
        ),
        PlanApproved if plan_mode && resumed => row(
            Direct,
            "runner plan record",
            "when the runner delivers approval on the act resume",
        ),
        AssistantMessage | TransitionAttempt | Question
            if let Some(source) = summary.source(kind) =>
        {
            row(
                TextOnly,
                source,
                "supplies wording for requests written in messages",
            )
        }
        ToolCall | ToolResult if let Some(source) = summary.source(kind) => row(
            Unknown,
            source,
            "summary may include tool records with native positions and outcomes unverified",
        ),
        ProjectChange => row(
            Unavailable,
            "descriptor",
            "requires a structured edit outcome with source order",
        ),
        _ => row(
            Unavailable,
            "descriptor",
            "no configured source for this signal",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::descriptor::{
        HarnessDescriptor, finalize_descriptor, merge_descriptor_value, parse_descriptor_value,
    };
    use crate::adapters::registry::{HarnessInfo, harness_info};
    use crate::core::ObservationKind::{
        ModeChange, PlanApproved, PlanPresented, Question, Reply, TransitionAttempt, Wait,
    };

    const PROTOCOL_OVERLAY: &str = r#"label = "claude-code"

[dispatch.initial_subject]
stdin = "claude-stream-json"
exec_template = '''
cd <eval-root> && exec claude -p --setting-sources project,local --input-format stream-json --output-format stream-json --verbose \
  --permission-prompt-tool stdio --disallowed-tools ExitPlanMode AskUserQuestion SendToProject SendToProjectContext{mode_args}{model_arg} \
  > <outputs_dir>/claude-events.jsonl \
  2> <outputs_dir>/claude-stderr.log'''
"#;

    /// Under a permission host Claude offers three more tools, which it does not on the launch
    /// every other eval uses. Both phases start a host, so both expect them.
    #[test]
    fn a_launch_with_a_permission_host_has_its_own_profile() {
        let info = harness_info()
            .find(|info| info.label == "claude-code")
            .unwrap();
        let stock = CaptureCapabilities::resolve(&info);
        let interactive = stock.for_task(true).unwrap();
        for resumed in [false, true] {
            let launch = interactive.for_phase(resumed);
            assert_eq!(launch.profile, LaunchProfile::ClaudePermissionHost);
            assert_eq!(launch.subject_switch, SubjectSwitch::Agent);
            let roster = launch.claude_roster.as_ref().unwrap();
            assert!(roster.enter_plan_mode_offered);
            assert_eq!(roster.offered_tools, ["AskUserQuestion", "ExitPlanMode"]);
            assert!(roster.excluded_tools.is_empty());
            let one_shot = stock.for_task(false).unwrap().for_phase(resumed);
            for kind in [PlanPresented, PlanApproved, Reply] {
                assert_eq!(launch.signals[&kind].support, CaptureSupport::Direct);
                assert_eq!(launch.signals[&kind].source, "interaction log", "{kind:?}");
                assert_ne!(one_shot.signals[&kind].source, "interaction log");
            }
            assert_eq!(one_shot.profile, LaunchProfile::BuiltIn);
            assert_eq!(launch.signals[&Question], one_shot.signals[&Question]);
        }
    }

    /// The roster was observed with the shipped host flags. Other flags say nothing about it, and
    /// they do not touch the launches that leave them out.
    #[test]
    fn an_interaction_override_changes_only_the_interactive_launch() {
        let info = harness_info()
            .find(|info| info.label == "claude-code")
            .unwrap();
        let resolve = |descriptor| CaptureCapabilities::resolve_effective(&info, &descriptor);
        let mut changed = info.descriptor.clone();
        changed
            .interaction
            .as_mut()
            .unwrap()
            .launch_args
            .push_str(" --verbose");
        let changed = resolve(changed);
        let interactive = changed.for_task(true).unwrap().for_phase(false);
        assert_eq!(interactive.profile, LaunchProfile::UnverifiedOverride);
        assert!(interactive.claude_roster.is_none());
        assert_eq!(
            changed.for_phase(false),
            CaptureCapabilities::resolve(&info).for_phase(false)
        );

        let mut without_host = info.descriptor.clone();
        without_host.interaction = None;
        assert!(resolve(without_host).for_task(true).is_none());
    }

    #[test]
    fn capability_changes_are_phase_local() {
        let info = harness_info()
            .find(|info| info.label == "claude-code")
            .unwrap();
        let resolve = |descriptor: HarnessDescriptor| {
            let layered = HarnessInfo {
                descriptor: Box::leak(Box::new(descriptor)),
                ..info
            };
            CaptureCapabilities::resolve(&layered)
        };
        let stock = CaptureCapabilities::resolve(&info);
        let initial = stock.for_phase(false);
        let resume = stock.for_phase(true);
        assert_eq!(initial.subject_switch, SubjectSwitch::Unknown);
        assert!(
            !initial
                .claude_roster
                .as_ref()
                .unwrap()
                .enter_plan_mode_offered
        );
        assert!(resume.claude_roster.is_none());
        assert_eq!(
            initial.signals[&TransitionAttempt].support,
            CaptureSupport::Direct
        );
        assert_eq!(
            initial.signals[&TransitionAttempt].source,
            "claude-stream-json"
        );

        let mut unrelated = info.descriptor.clone();
        unrelated.dispatch.model_note = Some("Unrelated prose".into());
        unrelated.dispatch.responder_exec_template = unrelated.dispatch.exec_template.clone();
        assert_eq!(resolve(unrelated), stock);

        let mut merged = info.value.clone();
        let overlay = parse_descriptor_value(PROTOCOL_OVERLAY, "opt-in overlay").unwrap();
        merge_descriptor_value(&mut merged, overlay);
        let protocol = finalize_descriptor(&merged, "resolved opt-in overlay").unwrap();
        let verified = resolve(protocol.clone());
        let opted_in = verified.for_phase(false);
        assert_eq!(opted_in.delivery, PromptDelivery::ClaudeStreamJson);
        assert_eq!(opted_in.subject_switch, SubjectSwitch::Agent);
        let roster = opted_in.claude_roster.as_ref().unwrap();
        assert!(roster.enter_plan_mode_offered);
        assert_eq!(
            roster.excluded_tools,
            [
                "ExitPlanMode",
                "AskUserQuestion",
                "SendToProject",
                "SendToProjectContext"
            ],
        );
        assert_eq!(verified.for_phase(true), resume);

        let mut transport_only = protocol.clone();
        transport_only.dispatch.initial_subject.as_mut().unwrap().exec_template = r#"cd <eval-root> && exec claude -p --input-format stream-json --output-format stream-json --verbose{mode_args}{model_arg} > <outputs_dir>/claude-events.jsonl"#.into();
        let transport_only = resolve(transport_only);
        assert_eq!(
            transport_only.for_phase(false).profile,
            LaunchProfile::UnverifiedOverride
        );
        assert_eq!(
            transport_only.for_phase(false).subject_switch,
            SubjectSwitch::Unknown
        );
        assert!(transport_only.for_phase(false).claude_roster.is_none());
        assert_eq!(transport_only.for_phase(true), resume);
        assert_eq!(
            transport_only.for_phase(false).signals[&TransitionAttempt],
            initial.signals[&TransitionAttempt]
        );

        let mut custom_resume = protocol.clone();
        custom_resume
            .conversation
            .as_mut()
            .unwrap()
            .resume_exec_template
            .push_str(" # Changed launch");
        let custom_resume = resolve(custom_resume);
        assert_eq!(custom_resume.for_phase(false), opted_in);
        assert_eq!(
            custom_resume.for_phase(true).profile,
            LaunchProfile::UnverifiedOverride
        );

        let mut environment = protocol.clone();
        environment
            .dispatch
            .env
            .insert("CLAUDE_CONFIG_DIR".into(), "/another/config".into());
        let environment = resolve(environment);
        assert!([false, true].into_iter().all(|resumed| {
            environment.for_phase(resumed).profile == LaunchProfile::UnverifiedOverride
        }));

        let mut mode_args = protocol;
        mode_args.plan_mode.as_mut().unwrap().act_args = " --permission-mode default".into();
        assert_eq!(
            resolve(mode_args).for_phase(false).profile,
            LaunchProfile::UnverifiedOverride
        );

        let codex = harness_info().find(|info| info.label == "codex").unwrap();
        let codex = CaptureCapabilities::resolve(&codex);
        for resumed in [false, true] {
            let phase = codex.for_phase(resumed);
            assert_eq!(phase.subject_switch, SubjectSwitch::Unknown);
            assert_eq!(phase.signals[&Question].support, CaptureSupport::TextOnly);
            assert_eq!(
                phase.signals[&Question].source,
                "transcript.extract.assistant_messages"
            );
            assert_eq!(
                phase.signals[&ModeChange].support,
                CaptureSupport::Unavailable
            );
            assert_eq!(phase.signals[&Wait].support, CaptureSupport::Unavailable);
        }
    }
}
