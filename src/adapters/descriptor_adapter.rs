//! The generic descriptor-backed [`HarnessAdapter`]: one implementation
//! serving every harness, reading declarative values from a validated
//! [`HarnessDescriptor`] and dispatching code-backed features through the
//! named capabilities in [`super::capabilities`].

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use regex::Regex;

use crate::core::{
    AvailableSkill, DispatchRole, HarnessRunCapabilities, SessionMode, ToolInvocation,
};
use crate::sandbox::GuardMarker;

use super::cli_command::{render_agent_dispatch_command, render_cli_model_arg};
use super::descriptor::{
    HarnessDescriptor, InitialSubjectStdin, PlanFileSection, TranscriptSection, render_staged_slug,
    stage_name_error, subst,
};
use super::harness::{
    CliDispatchContext, CliManifestContext, GuardNativeTools, HarnessAdapter, ToolVocabulary,
};
use super::observations::{ObservationSupport, PositionedInput, RoundObservations};
use super::skill_shadow::{PluginShadowReport, ShadowPreflightState, ShadowSource};
use super::skills_block::{DEFAULT_HEADER, DEFAULT_ITEM, render_skills_block};
use super::{PermissionDenial, SessionSurface, TranscriptSummary};

/// A [`HarnessAdapter`] backed by a validated [`HarnessDescriptor`].
#[derive(Debug)]
pub struct DescriptorAdapter {
    descriptor: HarnessDescriptor,
    /// Compiled `staging.stage_name_pattern`; validated to compile at load
    /// time, compiled once here.
    stage_name_regex: Option<Regex>,
}

impl DescriptorAdapter {
    /// Wrap a descriptor that already passed
    /// [`load_descriptor`](super::descriptor::load_descriptor) (which proves
    /// the stage-name pattern compiles).
    pub fn from_descriptor(descriptor: HarnessDescriptor) -> Self {
        let stage_name_regex = descriptor
            .staging
            .stage_name_pattern
            .as_deref()
            .map(|pattern| {
                Regex::new(pattern).expect("stage_name_pattern is validated at descriptor load")
            });
        DescriptorAdapter {
            descriptor,
            stage_name_regex,
        }
    }

    /// The resolved descriptor behind this adapter — the `harness show`/`list`
    /// data source.
    pub(crate) fn descriptor(&self) -> &HarnessDescriptor {
        &self.descriptor
    }

    /// Codex selects Plan through the app server. Its ordinary CLI template
    /// remains act-only, including in a mixed iteration.
    fn supports_subject_mode(&self, mode: SessionMode, interactive: bool) -> bool {
        mode == SessionMode::Act
            || self.has_plan_mode()
            || (interactive && self.supports_scripted_plan())
    }

    /// Only the validated Codex app-server profile lets a user follow-up select Plan.
    pub(crate) fn supports_scripted_plan(&self) -> bool {
        self.descriptor.codex_interactive() && self.descriptor.interaction_support().is_ok()
    }

    /// The first subject round belongs to the runner because it can supply stdin and the files an
    /// `interactive` round needs.
    pub(crate) fn initial_subject_command(
        &self,
        mode: SessionMode,
        interactive: bool,
        guard: bool,
        agent_model: Option<&str>,
        agent_env: &BTreeMap<String, String>,
    ) -> Option<String> {
        if !self.supports_subject_mode(mode, interactive) {
            return None;
        }
        let dispatch = &self.descriptor.dispatch;
        let template = match &dispatch.initial_subject {
            Some(initial) => &initial.exec_template,
            None => dispatch.exec_template.as_ref()?,
        };
        Some(self.render_template(template, mode, interactive, guard, agent_model, agent_env))
    }

    /// The command for each later round, which resumes the same session.
    pub(crate) fn resume_subject_command(
        &self,
        mode: SessionMode,
        interactive: bool,
        guard: bool,
        agent_model: Option<&str>,
        agent_env: &BTreeMap<String, String>,
    ) -> Option<String> {
        if !self.supports_subject_mode(mode, interactive) {
            return None;
        }
        let template = &self.descriptor.conversation.as_ref()?.resume_exec_template;
        Some(self.render_template(template, mode, interactive, guard, agent_model, agent_env))
    }

    /// The single-dispatch command: the exec template with `{model_arg}` /
    /// `{guard_args}` / `{mode_args}` filled for this run and session mode.
    /// Empty when no template is wired.
    fn render_exec_command(
        &self,
        mode: SessionMode,
        guard: bool,
        agent_model: Option<&str>,
        agent_env: &BTreeMap<String, String>,
    ) -> String {
        let Some(template) = &self.descriptor.dispatch.exec_template else {
            return String::new();
        };
        self.render_template(template, mode, false, guard, agent_model, agent_env)
    }

    /// `template` with `{model_arg}` / `{guard_args}` / `{mode_args}` / `{interaction_args}`
    /// filled, wrapped with the git-environment prelude and the `[dispatch.env]` exports every
    /// harness process gets.
    fn render_template(
        &self,
        template: &str,
        mode: SessionMode,
        interactive: bool,
        guard: bool,
        agent_model: Option<&str>,
        agent_env: &BTreeMap<String, String>,
    ) -> String {
        let model_arg = render_cli_model_arg(self.model_flag(), agent_model);
        render_agent_dispatch_command(
            &subst(
                template,
                &[
                    ("model_arg", &model_arg),
                    ("guard_args", self.guard_args(guard)),
                    ("mode_args", self.mode_args(mode)),
                    ("interaction_args", self.interaction_args(interactive)),
                ],
            ),
            agent_env,
        )
    }

    /// The command template `role` runs: its own when the descriptor declares one, else
    /// `exec_template`. Subject dispatch is rendered separately by the runner.
    fn role_template(&self, role: DispatchRole) -> Option<&String> {
        let dispatch = &self.descriptor.dispatch;
        let own = match role {
            DispatchRole::Agent => None,
            DispatchRole::Judge => dispatch.judge_exec_template.as_ref(),
            DispatchRole::Responder => dispatch.responder_exec_template.as_ref(),
        };
        own.or(dispatch.exec_template.as_ref())
    }

    /// The `{mode_args}` value for a round: the descriptor's plan or act
    /// fragment, or empty for a harness that declares no plan mode.
    fn mode_args(&self, mode: SessionMode) -> &str {
        match (&self.descriptor.plan_mode, mode) {
            (Some(plan_mode), SessionMode::Plan) => &plan_mode.plan_args,
            (Some(plan_mode), SessionMode::Act) => &plan_mode.act_args,
            (None, _) => "",
        }
    }

    /// The `{interaction_args}` value for a round: the descriptor's fragment in an interactive
    /// one, empty everywhere else.
    fn interaction_args(&self, interactive: bool) -> &str {
        match &self.descriptor.interaction {
            Some(interaction) if interactive => &interaction.launch_args,
            _ => "",
        }
    }

    /// The `{guard_args}` value for this run: the descriptor's fragment when
    /// the guard is armed, empty otherwise.
    fn guard_args(&self, guard: bool) -> &str {
        if guard {
            self.descriptor.dispatch.guard_args.as_deref().unwrap_or("")
        } else {
            ""
        }
    }

    fn model_flag(&self) -> Option<&str> {
        self.descriptor.model.as_ref().map(|m| m.flag.as_str())
    }
}

impl HarnessAdapter for DescriptorAdapter {
    fn label(&self) -> String {
        self.descriptor.label.clone()
    }

    fn skills_dir(&self, repo_root: &Path) -> Option<PathBuf> {
        self.descriptor.skills_dir.as_ref().map(|dir| {
            dir.split('/')
                .fold(repo_root.to_path_buf(), |path, segment| path.join(segment))
        })
    }

    fn framework_ignore_paths(&self) -> Vec<String> {
        let mut paths = crate::sandbox::framework_owned_entries().to_vec();
        if let Some(skills_dir) = &self.descriptor.skills_dir {
            paths.push(format!("/{skills_dir}/"));
        }
        if let Some(guard) = &self.descriptor.guard
            && let Some(staged) = crate::adapters::guard::guard_staged_file(guard)
        {
            paths.push(format!("/{staged}"));
        }
        paths
    }

    fn project_skill_dirs(&self, repo_root: &Path) -> Vec<PathBuf> {
        self.descriptor
            .skills_dir
            .iter()
            .chain(&self.descriptor.additional_project_skill_dirs)
            .map(|dir| {
                dir.split('/')
                    .fold(repo_root.to_path_buf(), |path, segment| path.join(segment))
            })
            .collect()
    }

    fn run_capabilities(&self) -> HarnessRunCapabilities {
        HarnessRunCapabilities {
            supports_guard: self.descriptor.run.supports_guard,
            supports_bootstrap_with_no_stage: self.descriptor.run.supports_bootstrap_with_no_stage,
            supports_stage_name_with_no_stage: self
                .descriptor
                .run
                .supports_stage_name_with_no_stage,
        }
    }

    fn config_dir_names(&self) -> Vec<String> {
        self.descriptor.config_dirs.clone()
    }

    fn dispatch_environment(&self) -> BTreeMap<String, String> {
        self.descriptor.dispatch.env.clone()
    }

    fn tool_vocabulary(&self) -> ToolVocabulary {
        self.descriptor.tools.vocabulary()
    }

    fn guard_native_tools(&self) -> GuardNativeTools {
        self.descriptor
            .guard
            .as_ref()
            .map(|guard| GuardNativeTools {
                worktree_tools: guard.worktree_tools.clone(),
                mcp_tool_prefixes: guard.mcp_tool_prefixes.clone(),
            })
            .unwrap_or_default()
    }

    fn staged_slug(
        &self,
        prefix: &str,
        iteration: u32,
        condition: &str,
        skill_name: &str,
    ) -> String {
        render_staged_slug(
            &self.descriptor.staging,
            prefix,
            iteration,
            condition,
            skill_name,
        )
    }

    fn validate_stage_name(&self, name: &str) -> Result<(), String> {
        match stage_name_error(
            &self.descriptor.staging,
            self.stage_name_regex.as_ref(),
            name,
        ) {
            Some(message) => Err(message),
            None => Ok(()),
        }
    }

    fn rewrites_frontmatter_name(&self) -> bool {
        self.descriptor.staging.rewrites_frontmatter_name
    }

    fn advertises_staged_slug_name(&self) -> bool {
        self.descriptor.staging.advertises_staged_slug_name
    }

    fn render_available_skills_block(&self, skills: &[AvailableSkill]) -> String {
        match &self.descriptor.skills_block {
            Some(block) => render_skills_block(&block.header, &block.item, &block.footer, skills),
            None => render_skills_block(DEFAULT_HEADER, DEFAULT_ITEM, "", skills),
        }
    }

    fn skill_surface_phrase(&self) -> String {
        self.descriptor
            .staging
            .surface_phrase
            .clone()
            .unwrap_or_else(|| "as a discoverable skill".to_string())
    }

    fn skill_unresolved_phrase(&self) -> String {
        self.descriptor
            .staging
            .unresolved_phrase
            .clone()
            .unwrap_or_else(|| "If the staged skill cannot be resolved".to_string())
    }

    fn cli_events_filename(&self) -> Option<String> {
        self.descriptor
            .transcript
            .as_ref()
            .map(|t| t.events_filename.clone())
    }

    fn parse_cli_events(&self, path: &Path) -> io::Result<Vec<ToolInvocation>> {
        match &self.descriptor.transcript {
            Some(transcript) => transcript.parse(path),
            None => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "transcript ingest is not wired for the {} harness",
                    self.label()
                ),
            )),
        }
    }

    fn parse_cli_events_full(&self, path: &Path) -> io::Result<TranscriptSummary> {
        match &self.descriptor.transcript {
            Some(transcript) => transcript.parse_full(path),
            None => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "transcript ingest is not wired for the {} harness",
                    self.label()
                ),
            )),
        }
    }

    fn observation_support(&self) -> ObservationSupport {
        self.descriptor.observation_support()
    }

    fn read_observations(&self, input: &PositionedInput, round: u32) -> RoundObservations {
        self.descriptor
            .transcript
            .as_ref()
            .map_or_else(RoundObservations::default, |transcript| {
                transcript.read_observations(input, round)
            })
    }

    fn surfaces_permission_denials(&self) -> bool {
        self.descriptor
            .transcript
            .as_ref()
            .is_some_and(TranscriptSection::surfaces_permission_denials)
    }

    fn permission_denials_parser(&self) -> Option<super::capabilities::TranscriptParser> {
        let transcript = self.descriptor.transcript.as_ref()?;
        transcript.permission_denials_parser.or(transcript.parser)
    }

    fn parse_permission_denials(&self, path: &Path) -> io::Result<Vec<PermissionDenial>> {
        match &self.descriptor.transcript {
            Some(transcript) => transcript.parse_permission_denials(path),
            // No transcript table: nothing to read, and no error — a harness
            // without ingest simply carries no denial signal.
            None => Ok(Vec::new()),
        }
    }

    fn surfaces_session_surface(&self) -> bool {
        self.descriptor
            .transcript
            .as_ref()
            .is_some_and(TranscriptSection::surfaces_session_surface)
    }

    fn parse_session_surface(&self, path: &Path) -> io::Result<Option<SessionSurface>> {
        match &self.descriptor.transcript {
            Some(transcript) => transcript.parse_session_surface(path),
            None => Ok(None),
        }
    }

    fn transcript_skill_invocation(&self) -> Option<(String, String)> {
        match &self.descriptor.transcript {
            Some(t) if !t.surfaces_skill_invocation => None,
            Some(t) if t.skill_access.is_some() || t.skill_read.is_some() => None,
            Some(t) => Some((
                t.skill_tool.clone().unwrap_or_else(|| "Skill".to_string()),
                t.skill_arg.clone().unwrap_or_else(|| "skill".to_string()),
            )),
            // No transcript table: the default signature (the meta-check only
            // fires when a run record carries invocations anyway).
            None => Some(("Skill".to_string(), "skill".to_string())),
        }
    }

    fn transcript_skill_evidence(&self) -> Option<crate::adapters::SkillEvidenceSignature> {
        use crate::adapters::SkillEvidenceSignature;

        let transcript = self.descriptor.transcript.as_ref()?;
        if !transcript.surfaces_skill_invocation {
            return None;
        }
        if let Some(access) = &transcript.skill_access {
            return Some(SkillEvidenceSignature::StagedPathAccess {
                tool: access.tool.clone(),
                command_arg: access.command_arg.clone(),
                exit_code_arg: access.exit_code_arg.clone(),
                read_commands: access.read_commands.clone(),
            });
        }
        if let Some(read) = &transcript.skill_read {
            return Some(SkillEvidenceSignature::StagedFileRead {
                tools: read.tools.clone(),
            });
        }
        Some(SkillEvidenceSignature::Invocation {
            tool: transcript
                .skill_tool
                .clone()
                .unwrap_or_else(|| "Skill".to_string()),
            arg: transcript
                .skill_arg
                .clone()
                .unwrap_or_else(|| "skill".to_string()),
        })
    }

    fn cli_model_flag(&self) -> Option<String> {
        self.model_flag().map(str::to_string)
    }

    fn install_guard(
        &self,
        stage_root: &Path,
        guard_exe: &Path,
        ttl: Option<Duration>,
        guard_policy: &crate::core::GuardPolicyConfig,
    ) -> io::Result<PathBuf> {
        match &self.descriptor.guard {
            Some(guard) => {
                let skills_dir = self
                    .skills_dir(stage_root)
                    .expect("descriptor validation pairs [guard] with skills_dir");
                // The plan file a plan-mode session writes lands outside the env
                // (Claude Code: `~/.claude/plans`); denying it would change how
                // the agent plans, so its root is allowed beside the env.
                let extra_allowed_roots: Vec<PathBuf> = self
                    .plan_file()
                    .zip(std::env::home_dir())
                    .map(|(plan_file, home)| plan_file.expanded_root(&home))
                    .into_iter()
                    .collect();
                super::guard::install_guard(
                    guard,
                    &skills_dir,
                    stage_root,
                    guard_exe,
                    ttl,
                    guard_policy,
                    &extra_allowed_roots,
                )
            }
            None => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("--guard is not supported for the {} harness", self.label()),
            )),
        }
    }

    fn guard_armed_message(&self) -> Option<String> {
        self.descriptor
            .guard
            .as_ref()
            .map(|g| g.armed_message.clone())
    }

    fn guard_verdict(&self, payload: &str, marker: Option<GuardMarker>) -> Option<String> {
        let guard = self.descriptor.guard.as_ref()?;
        super::guard::guard_verdict(guard, &self.label(), payload, marker)
    }

    fn guard_hook_cleanup_dir(&self, stage_root: &Path) -> Option<PathBuf> {
        self.descriptor.guard.as_ref().and_then(|g| {
            super::guard::hook_cleanup_dir(g, self.descriptor.skills_dir.as_deref(), stage_root)
        })
    }

    fn detect_shadowed_skills(
        &self,
        scan_root: &Path,
        staged_skill_names: &[&str],
    ) -> Option<PluginShadowReport> {
        self.detect_shadowed_skills_with_state(
            scan_root,
            staged_skill_names,
            &mut ShadowPreflightState::default(),
        )
        .filter(|report| !report.is_empty())
    }

    fn detect_shadowed_skills_with_state(
        &self,
        scan_root: &Path,
        staged_skill_names: &[&str],
        state: &mut ShadowPreflightState,
    ) -> Option<PluginShadowReport> {
        self.descriptor.shadow.as_ref().and_then(|s| {
            s.preflight
                .detect_with_state(scan_root, staged_skill_names, state)
        })
    }

    fn isolates_live_sources(&self) -> bool {
        self.descriptor
            .shadow
            .as_ref()
            .is_some_and(|shadow| shadow.isolates_live_sources)
    }

    fn resolve_shadow_sources(&self, scan_root: &Path, sources: &mut [ShadowSource]) {
        if let Some(shadow) = &self.descriptor.shadow {
            shadow.preflight.resolve(scan_root, sources);
        } else {
            super::skill_shadow::resolve_as_coexisting(sources);
        }
    }

    fn has_dispatch_recipes(&self) -> bool {
        self.descriptor.dispatch.exec_template.is_some()
    }

    fn cli_exec_command(
        &self,
        guard: bool,
        agent_model: Option<&str>,
        agent_env: &BTreeMap<String, String>,
    ) -> Option<String> {
        self.cli_exec_command_in_mode(SessionMode::Act, guard, agent_model, agent_env)
    }

    fn cli_exec_command_for_role(
        &self,
        role: DispatchRole,
        agent_model: Option<&str>,
        agent_env: &BTreeMap<String, String>,
    ) -> Option<String> {
        self.role_template(role).map(|template| {
            self.render_template(
                template,
                SessionMode::Act,
                false,
                false,
                agent_model,
                agent_env,
            )
        })
    }

    fn has_plan_mode(&self) -> bool {
        self.descriptor.plan_mode.is_some()
    }

    fn plan_file(&self) -> Option<PlanFileSection> {
        self.descriptor.plan_mode.as_ref()?.plan_file.clone()
    }

    fn cli_exec_command_in_mode(
        &self,
        mode: SessionMode,
        guard: bool,
        agent_model: Option<&str>,
        agent_env: &BTreeMap<String, String>,
    ) -> Option<String> {
        if mode == SessionMode::Plan && !self.has_plan_mode() {
            return None;
        }
        self.descriptor
            .dispatch
            .exec_template
            .as_ref()
            .map(|_| self.render_exec_command(mode, guard, agent_model, agent_env))
    }

    fn initial_subject_stdin(&self) -> Option<InitialSubjectStdin> {
        self.descriptor
            .dispatch
            .initial_subject
            .as_ref()
            .map(|initial| initial.stdin)
    }

    fn has_conversation_resume(&self) -> bool {
        self.descriptor.conversation.is_some()
    }

    fn conversation_token_usage_aggregation(&self) -> super::TokenUsageAggregation {
        self.descriptor
            .conversation
            .as_ref()
            .map(|conversation| conversation.token_usage_aggregation)
            .unwrap_or_default()
    }

    fn cli_resume_command(
        &self,
        guard: bool,
        agent_model: Option<&str>,
        agent_env: &BTreeMap<String, String>,
    ) -> Option<String> {
        self.cli_resume_command_in_mode(SessionMode::Act, guard, agent_model, agent_env)
    }

    fn cli_resume_command_in_mode(
        &self,
        mode: SessionMode,
        guard: bool,
        agent_model: Option<&str>,
        agent_env: &BTreeMap<String, String>,
    ) -> Option<String> {
        self.resume_subject_command(mode, false, guard, agent_model, agent_env)
    }

    fn cli_next_steps(&self, ctx: CliDispatchContext<'_>) -> String {
        let ingest_line = format!(
            "ingest{} --iteration {} --harness {}",
            ctx.target_args, ctx.iteration, self.descriptor.label
        );
        if self.initial_subject_stdin().is_some() {
            return format!(
                "\nNext: eval-magic dispatch{} --iteration {} --harness {}\nThen run `eval-magic {ingest_line}`.",
                ctx.target_args, ctx.iteration, self.descriptor.label
            );
        }
        let Some(template) = &self.descriptor.dispatch.next_steps_template else {
            // Generic fallbacks: a runner-ready descriptor with an exec
            // template still earns a copy-pasteable recipe. The no-template
            // branch is diagnostic only because run preflight rejects it.
            return match &self.descriptor.dispatch.exec_template {
                Some(_) => format!(
                    "\nNext: iterate the tasks[] array in dispatch.json and dispatch each task \
                     with:\n{}\nThen run `{ingest_line}`.",
                    self.render_exec_command(
                        SessionMode::Act,
                        ctx.guard,
                        ctx.agent_model,
                        ctx.agent_env
                    )
                ),
                None => format!(
                    "\nThis descriptor is not runner-ready: add `[dispatch].exec_template` and \
                     a `[transcript]` parser before running evals.\nThen run `{ingest_line}`."
                ),
            };
        };
        let exec_command =
            self.render_exec_command(SessionMode::Act, ctx.guard, ctx.agent_model, ctx.agent_env);
        let iteration = ctx.iteration.to_string();
        let model_note = if ctx.agent_model.is_some() {
            self.descriptor.dispatch.model_note.as_deref().unwrap_or("")
        } else {
            ""
        };
        subst(
            template,
            &[
                ("exec_command", &exec_command),
                ("target_args", ctx.target_args),
                ("iteration", &iteration),
                ("model_note", model_note),
            ],
        )
    }

    fn cli_manifest_section(&self, ctx: CliManifestContext<'_>) -> Option<Vec<String>> {
        let Some(template) = self.descriptor.dispatch.manifest_template.as_ref() else {
            // An exec template without a manifest template still earns a
            // generic recipe section; without either, the manifest's shared
            // header text already covers the baseline handoff.
            self.descriptor.dispatch.exec_template.as_ref()?;
            let exec_command = self.render_exec_command(
                SessionMode::Act,
                ctx.guard,
                ctx.agent_model,
                ctx.agent_env,
            );
            return Some(
                format!(
                    "## Dispatch recipe\n\nFrom each task's `eval_root`, dispatch with:\n\
                     {exec_command}\n\nThe command must capture the configured transcript under \
                     `outputs/turn-<n>/`; ingest recovers the final response from that stream.\n"
                )
                .split('\n')
                .map(String::from)
                .collect(),
            );
        };
        let exec_command =
            self.render_exec_command(SessionMode::Act, ctx.guard, ctx.agent_model, ctx.agent_env);
        Some(
            subst(template, &[("exec_command", &exec_command)])
                .split('\n')
                .map(String::from)
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests;
