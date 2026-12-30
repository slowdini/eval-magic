//! The run plan, dry-run summary and next steps that
//! `run` prints.

use std::collections::BTreeSet;

use crate::adapters::descriptor::InitialSubjectStdin;
use crate::adapters::{CliDispatchContext, adapter_for};
use crate::cli::command_target_args;
use crate::core::{Assertion, BootstrapScope, RunContext};
use crate::pipeline::grade::judge_sample_count;
use crate::source::ResolvedSource;

use super::super::statistics::{
    format_minimum_attainable_fisher_p_value, format_minimum_attainable_rank_p_value,
    rubric_hint_line,
};
use super::super::util::mode_str;
use super::{Resolved, RunOptions};

/// ` (<short sha>)`, with `, uncommitted changes` when the copy carries some, or nothing for a
/// source in no repository.
fn revision_note(source: &ResolvedSource) -> String {
    match (source.revision.as_deref(), source.dirty) {
        (Some(sha), true) => format!(" ({}, uncommitted changes)", &sha[..7.min(sha.len())]),
        (Some(sha), false) => format!(" ({})", &sha[..7.min(sha.len())]),
        (None, _) => String::new(),
    }
}

/// Print the run plan (conditions, selection, staging mode) to stdout.
pub(super) fn print_run_plan(ctx: &RunContext, opts: &RunOptions, r: &Resolved) {
    let (verb, note) = if opts.dry_run {
        ("Planning", " — dry run, nothing is written")
    } else {
        ("Preparing", "")
    };
    println!(
        "{verb} {} iteration-{} ({}){note}",
        ctx.suite_label(),
        r.iteration,
        mode_str(r.mode)
    );
    println!(
        "  Subject prompt delivery: {}",
        InitialSubjectStdin::delivery_label(adapter_for(ctx.harness).initial_subject_stdin())
    );
    // A standalone suite is named apart from its skills: no member owns it, and a
    // reader has to be able to find it again.
    if let Some(suite) = &r.skill.suite {
        println!(
            "  eval suite: {}{}",
            suite.resolved_path.as_deref().unwrap_or(&suite.source),
            revision_note(suite)
        );
    }
    let render_paths = |paths: &[(String, String)]| {
        if paths.is_empty() {
            "(no skill)".to_string()
        } else if !r.skill.multi {
            paths[0].1.clone()
        } else {
            paths
                .iter()
                .map(|(name, path)| format!("{name}: {path}"))
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    println!("  {}: {}", r.cond_a, render_paths(&r.skill_paths_a));
    println!("  {}: {}", r.cond_b, render_paths(&r.skill_paths_b));
    // The conditions above name the copy; this names where the copy came from,
    // which is what a reader of the report has to be able to find again.
    for treatment in &r.skill.treatments {
        let source = &treatment.source;
        let revision = revision_note(source);
        println!(
            "  skill source{}: {}{revision}",
            if !r.skill.multi {
                String::new()
            } else {
                format!(" ({})", treatment.name)
            },
            source.resolved_path.as_deref().unwrap_or(&source.source)
        );
    }
    // The codebases the environments are built from, in the same shape as the
    // skill source line — and the one-checkout-per-iteration fact the caching
    // makes true.
    for codebase in &r.codebases {
        let source = &codebase.source;
        let revision = source
            .revision
            .as_deref()
            .map(|sha| format!(" ({})", &sha[..7.min(sha.len())]))
            .unwrap_or_default();
        println!(
            "  codebase: {}{revision} — materialized once per iteration",
            source.resolved_path.as_deref().unwrap_or(&source.source)
        );
    }
    // The two shapes are counted apart: "plan mode" alone no longer says
    // whether the run implements anything, and that is what an operator
    // reading the plan needs to know.
    let then_act = r
        .selected_evals
        .iter()
        .filter(|eval| eval.plan_mode.implements_the_plan())
        .count();
    let plan_only = r
        .selected_evals
        .iter()
        .filter(|eval| {
            eval.plan_mode.starts_in_plan_mode() && !eval.plan_mode.implements_the_plan()
        })
        .count();
    if then_act > 0 {
        println!(
            "  plan mode: {then_act} plan-then-act eval(s) start in the harness's native plan \
             mode and continue in act mode once the plan is approved"
        );
    }
    if plan_only > 0 {
        println!(
            "  plan mode: {plan_only} plan-only eval(s) start in the harness's native plan mode \
             and stop once the plan is presented, with outputs/plan.md as the output"
        );
    }
    let scripted = r
        .selected_evals
        .iter()
        .filter(|eval| eval.has_scripted_plan())
        .count();
    if scripted > 0 {
        println!("  plan mode: {scripted} eval(s) can enter Plan on a scripted follow-up");
    }
    let interactive = r
        .selected_evals
        .iter()
        .filter(|eval| eval.interaction.is_some())
        .count();
    if interactive > 0 && ctx.harness.name() == "codex" {
        println!(
            "  interactive: {interactive} eval(s) use Codex app-server for questions and any Plan review"
        );
    } else if interactive > 0 {
        println!(
            "  interactive: {interactive} eval(s) answer the agent's questions and review its \
             plans inside the session"
        );
    }
    if r.selected_evals.len() != r.total_evals {
        let (flag, ids) = match (opts.only, opts.skip) {
            (Some(ids), _) => ("--only", ids),
            (_, skip) => ("--skip", skip.unwrap_or(&[])),
        };
        println!(
            "  selection: {} of {} evals ({flag} {})",
            r.selected_evals.len(),
            r.total_evals,
            ids.join(", ")
        );
    }
    let mut binary_run_counts = BTreeSet::new();
    let mut sampled_endpoints: BTreeSet<(u32, Vec<u32>)> = BTreeSet::new();
    // Runs per condition of each eval whose endpoint is a rubric score. Those
    // evals are the strata of the rank test, so they leave the Fisher floor.
    let mut rubric_runs: Vec<u32> = Vec::new();
    // Runs per condition of every selected eval, for the hypothetical rubric floor.
    let mut all_runs: Vec<u32> = Vec::new();
    for eval in &r.selected_evals {
        let runs = eval.runs.unwrap_or(opts.runs);
        all_runs.push(runs);
        let assertions = eval.assertions.as_deref().unwrap_or(&[]);
        if assertions
            .iter()
            .any(|assertion| matches!(assertion, Assertion::RubricJudge(_)))
        {
            rubric_runs.push(runs);
            continue;
        }
        // An eval whose assertions all weigh 0 has no pass/fail endpoint to test.
        if !assertions.is_empty() && !assertions.iter().any(Assertion::counts_toward_pass_rate) {
            continue;
        }
        // Only assertions that count toward the pass rate decide the endpoint; a
        // weight-0 judge is still dispatched and recorded.
        let sample_counts: BTreeSet<u32> = assertions
            .iter()
            .filter(|assertion| assertion.counts_toward_pass_rate())
            .filter_map(|assertion| match assertion {
                Assertion::LlmJudge(judge) => {
                    Some(judge_sample_count(judge.samples, opts.judge_samples))
                }
                _ => None,
            })
            .collect();
        if sample_counts.iter().any(|count| *count > 1) {
            sampled_endpoints.insert((runs, sample_counts.into_iter().collect()));
        } else {
            binary_run_counts.insert(runs);
        }
    }
    for runs in binary_run_counts {
        let run_label = if runs == 1 { "run" } else { "runs" };
        println!(
            "  statistical floor: 2 conditions × {runs} {run_label}; minimum attainable \
             two-sided Fisher exact p on a binary endpoint is {}",
            format_minimum_attainable_fisher_p_value(runs)
        );
    }
    for (runs, sample_counts) in sampled_endpoints {
        let run_label = if runs == 1 { "run" } else { "runs" };
        let counts = sample_counts
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        println!(
            "  statistical endpoint: 2 conditions × {runs} {run_label}; LLM judge sample counts \
             per assertion: {counts}; report vote proportion and pass^k; the binary Fisher exact \
             floor does not apply"
        );
    }
    if !rubric_runs.is_empty() {
        let total: u32 = rubric_runs.iter().sum();
        let eval_label = if rubric_runs.len() == 1 {
            "eval"
        } else {
            "evals"
        };
        let run_label = if total == 1 { "run" } else { "runs" };
        println!(
            "  statistical test: {} rubric {eval_label}, 2 conditions × {total} {run_label} in \
             all; aggregate reports a stratified Mann-Whitney test of the per-run rubric score, \
             whose minimum attainable two-sided p is {}",
            rubric_runs.len(),
            format_minimum_attainable_rank_p_value(&rubric_runs)
        );
    }
    if rubric_runs.is_empty()
        && let Some(hint) = rubric_hint_line(&all_runs)
    {
        println!("  {hint}");
    }
    if opts.no_stage {
        println!(
            "  staging: disabled (--no-stage) — skills will be inlined into dispatch_prompt for harnesses without project-local skill discovery"
        );
    }
    if opts.neutral_prompt {
        println!(
            "  prompt: neutral (--neutral-prompt) — no eval framing, overlay list or staged identifier in the prompt; staged skills keep their real names (eval-magic docs isolation)"
        );
    }
    if ctx.bootstrap_path.is_some() && opts.bootstrap_scope == BootstrapScope::Treatment {
        println!(
            "  bootstrap: treatment arms only (--bootstrap-scope treatment) — a condition without the treatment gets no session-start context"
        );
    }
    if opts.codex_git_writes {
        println!(
            "  --codex-git-writes: private Git objects and app-server hook checks for both arms"
        );
    } else if opts.guard_armed() && ctx.harness.name() == "codex" {
        let state = if opts.dry_run {
            "would stage"
        } else {
            "staging requested"
        };
        println!("  guard: {state} for Codex (--no-guard to opt out)");
    } else if opts.guard_armed() {
        let state = if opts.dry_run { "would arm" } else { "armed" };
        println!(
            "  guard: {state} — the write guard blocks out-of-env writes during dispatch (--no-guard to opt out)"
        );
    }
}

/// Runs per condition of each selected eval, in config order.
fn selected_run_counts(opts: &RunOptions, r: &Resolved) -> Vec<u32> {
    r.selected_evals
        .iter()
        .map(|eval| eval.runs.unwrap_or(opts.runs))
        .collect()
}

/// 2 conditions × the runs of every selected eval.
fn planned_dispatch_count(run_counts: &[u32]) -> usize {
    2 * run_counts.iter().map(|&runs| runs as usize).sum::<usize>()
}

/// The `N dispatches required (…)` line, without its leading blank line. `num_tasks` is the number
/// of dispatches the run wrote or, for a dry run, would write.
fn dispatch_requirement_line(run_counts: &[u32], num_tasks: usize) -> String {
    let evals = run_counts.len();
    let uniform_runs = run_counts
        .first()
        .filter(|&&n| run_counts.iter().all(|&m| m == n));
    match uniform_runs {
        Some(1) => format!("{num_tasks} dispatches required ({evals} evals × 2 conditions)."),
        Some(n) => {
            format!("{num_tasks} dispatches required ({evals} evals × 2 conditions × {n} runs).")
        }
        None => format!(
            "{num_tasks} dispatches required ({evals} evals × 2 conditions, per-eval run counts)."
        ),
    }
}

/// What a dry run prints after the plan: the dispatch count and what was not checked.
pub(super) fn print_dry_run_summary(opts: &RunOptions, r: &Resolved) {
    let run_counts = selected_run_counts(opts, r);
    println!(
        "\n{}",
        dispatch_requirement_line(&run_counts, planned_dispatch_count(&run_counts))
    );
    println!(
        "\n--dry-run: nothing was written. Run without --dry-run to prepare iteration-{}.\n  \
         Not checked in a dry run: the plugin-shadow preflight, ignore-file detection, task-environment\n  \
         setup, codebase checkout, and each eval's starting_state, setup and baseline_check. `run` itself\n  \
         spends no model usage; to inspect the generated prompts and RUNBOOK.md, run it normally and\n  \
         discard the iteration with `eval-magic teardown`.",
        r.iteration
    );
}

/// Print the workspace paths, dispatch count, and the harness-specific next-step
/// instructions.
pub(super) fn print_next_steps(
    ctx: &RunContext,
    opts: &RunOptions,
    r: &Resolved,
    num_tasks: usize,
) {
    let iteration = r.iteration;
    println!("\nWorkspace prepared: {}", r.iteration_dir.display());
    println!(
        "Dispatch manifest:  {}",
        r.iteration_dir.join("dispatch-manifest.md").display()
    );
    println!(
        "Dispatch tasks:     {}",
        r.iteration_dir.join("dispatch.json").display()
    );

    println!(
        "Runbook:            {} — a human-followed copy of the steps below.",
        r.iteration_dir.join("RUNBOOK.md").display()
    );
    println!(
        "\n{}",
        dispatch_requirement_line(&selected_run_counts(opts, r), num_tasks)
    );

    let target_args = command_target_args(ctx);
    // One command whatever the plan holds: scripted and one-shot tasks are both
    // runner-driven.
    println!(
        "{}",
        adapter_for(ctx.harness).cli_next_steps(CliDispatchContext {
            guard: opts.guard_armed(),
            target_args: &target_args,
            iteration,
            agent_model: opts.agent_model,
            agent_env: &opts.agent_env,
        })
    );
}

#[cfg(test)]
mod tests {
    use super::{dispatch_requirement_line, planned_dispatch_count};

    #[test]
    fn dispatch_requirement_line_covers_the_three_shapes() {
        assert_eq!(
            dispatch_requirement_line(&[1, 1], 4),
            "4 dispatches required (2 evals × 2 conditions)."
        );
        assert_eq!(
            dispatch_requirement_line(&[3, 3], 12),
            "12 dispatches required (2 evals × 2 conditions × 3 runs)."
        );
        assert_eq!(
            dispatch_requirement_line(&[1, 3], 8),
            "8 dispatches required (2 evals × 2 conditions, per-eval run counts)."
        );
    }

    #[test]
    fn planned_dispatch_count_is_two_conditions_times_every_run() {
        assert_eq!(planned_dispatch_count(&[1, 3]), 8);
        assert_eq!(planned_dispatch_count(&[2]), 4);
    }
}
