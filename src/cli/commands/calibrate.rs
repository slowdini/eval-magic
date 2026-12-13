//! `calibrate`: judge hand-written fixtures against the rubric levels they claim.

use std::time::Duration;

use anyhow::{Context, bail};
use serde_json::Value;

use crate::cli::calibrate_args::CalibrateArgs;
use crate::cli::run::drive::DispatchEnvelope;
use crate::cli::run::drive::judges::dispatch_calibration_judges;
use crate::cli::{
    iteration_dir, parse_id_list, report_harness_descriptor_drift, resolve_iteration,
    run_context_from,
};
use crate::core::{ConditionsRecord, Harness, layout};
use crate::pipeline::{
    CALIBRATION_FIXTURES_DIR, CalibrationInputs, ReportMeta, plan_calibration, report_calibration,
};
use crate::validation::validate_evals_config;

/// Plan the fixtures, dispatch one judge call per verdict, and report how each compared with its
/// expected level. Exits nonzero unless every fixture matched and every verdict is present.
pub(crate) fn run_calibrate(args: CalibrateArgs) -> anyhow::Result<()> {
    let ctx = run_context_from(&args.common)?;
    let iteration = resolve_iteration(&ctx, args.common.iteration)?;
    let iteration_dir = iteration_dir(&ctx, Some(iteration))?;
    report_harness_descriptor_drift(&ctx, &iteration_dir, iteration, false)?;

    for name in ["conditions.json", "dispatch.json"] {
        let path = iteration_dir.join(name);
        if !path.is_file() {
            bail!(
                "{} not found — run `eval-magic run` to prepare the iteration first",
                path.display()
            );
        }
    }
    let conditions_path = iteration_dir.join("conditions.json");
    let conditions: ConditionsRecord = serde_json::from_str(
        &std::fs::read_to_string(&conditions_path)
            .with_context(|| format!("failed to read {}", conditions_path.display()))?,
    )
    .with_context(|| format!("failed to parse {}", conditions_path.display()))?;

    // The live files, never the iteration's frozen copies: an edited rubric is judged as edited.
    let evals_path = ctx.evals_dir.join("evals.json");
    let evals_value: Value = serde_json::from_str(
        &std::fs::read_to_string(&evals_path)
            .with_context(|| format!("failed to read {}", evals_path.display()))?,
    )
    .with_context(|| format!("failed to parse {}", evals_path.display()))?;
    let evals = validate_evals_config(&evals_value, &evals_path.to_string_lossy())?;
    let fixtures_dir = ctx.evals_dir.join(CALIBRATION_FIXTURES_DIR);
    let calibration_dir = layout::calibration_dir(&iteration_dir);

    let only = parse_id_list(args.common.only.as_deref());
    let skip = parse_id_list(args.common.skip.as_deref());
    let plan = plan_calibration(&CalibrationInputs {
        evals: &evals,
        codebases: &conditions.codebases,
        fixtures_dir: &fixtures_dir,
        calibration_dir: &calibration_dir,
        judge_model: conditions.judge_model.as_deref(),
        judge_samples: conditions.judge_samples,
        only: only.as_deref(),
        skip: skip.as_deref(),
        overwrite: args.overwrite,
        dry_run: args.dry_run,
    })?;

    let harness = conditions.harness.map(Harness::name);
    println!(
        "Calibration fixtures: {} ({} fixture(s), {} rubric(s))",
        plan.fixtures_dir.display(),
        plan.fixtures.len(),
        plan.rubrics.len()
    );
    println!(
        "Judge calls: {} ({} verdict(s) already present); harness: {}; judge model: {}",
        plan.task_count,
        plan.reused_verdicts,
        harness.unwrap_or("unrecorded"),
        conditions
            .judge_model
            .as_deref()
            .unwrap_or("harness default")
    );
    for warning in &plan.warnings {
        eprintln!("⚠ {warning}");
    }

    if args.dry_run {
        for note in plan.coverage_notes() {
            println!("{note}");
        }
        println!(
            "Dry run: wrote the prompts and {}; no judge was dispatched.",
            plan.tasks_path.display()
        );
        return Ok(());
    }

    // A judge's cwd is its own directory, but it can still reach the previous report by absolute
    // path, so the report must be gone before any judge starts.
    plan.remove_stale_report()?;
    // `--timeout 0` means "no deadline", which is the only way to say it with a plain seconds flag.
    let timeout = (args.timeout > 0).then(|| Duration::from_secs(args.timeout));
    let summary = dispatch_calibration_judges(
        &iteration_dir,
        &plan.tasks_path,
        timeout,
        args.jobs as usize,
    )?;
    println!(
        "\nDispatched {} judge call(s), skipped {}: {}",
        summary.dispatched,
        summary.skipped,
        summary.verdict_line()
    );
    for failure in &summary.failures {
        eprintln!("⚠ {failure}");
    }

    // Reported even when dispatch was incomplete: a missing verdict makes its fixture unverifiable.
    let dispatch_path = iteration_dir.join("dispatch.json");
    let adapter = DispatchEnvelope::load(&dispatch_path)?.adapter(&dispatch_path)?;
    let report = report_calibration(
        &plan,
        ReportMeta {
            harness: harness.map(str::to_string),
            judge_model: conditions.judge_model.clone(),
            adapter: &adapter,
        },
    )?;
    println!("{}", report.render());
    for warning in &report.warnings {
        eprintln!("⚠ {warning}");
    }
    println!("Wrote {}", plan.report_path().display());

    if report.not_matched() > 0 {
        bail!(
            "calibration did not pass: {} of {} fixture(s) mismatched or unverifiable",
            report.not_matched(),
            report.summary.fixtures
        );
    }
    if !summary.complete() {
        bail!(
            "{} — rerun `eval-magic calibrate` to fill the gaps",
            summary.verdict_line()
        );
    }
    Ok(())
}
