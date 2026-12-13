//! Calibration planning, reporting, and the two schemas behind them. The builders every theme
//! shares live here; the tests are in the submodules.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::adapters::adapter_for;
use crate::core::{CodebaseUse, Harness, RunRecord, UnverifiableReason};
use crate::validation::{SchemaName, validate_against_schema, validate_evals_config};

/// A fixture id no other file, path or prompt may contain.
const FIXTURE_ID: &str = "level-1-vague-needle";

fn rubric(id: &str, levels: &[u32]) -> Value {
    let levels: Vec<Value> = levels
        .iter()
        .map(|points| {
            json!({"points": points, "criteria": format!("Criteria for {points} of {id}.")})
        })
        .collect();
    json!({
        "id": id, "type": "rubric_judge",
        "question": format!("Does the review satisfy {id}?"), "levels": levels
    })
}

fn eval_json(id: &str, assertions: Vec<Value>) -> Value {
    json!({
        "id": id, "prompt": format!("Prompt of {id}."), "expected_output": "A review.",
        "assertions": assertions
    })
}

fn evals_with(evals: Vec<Value>) -> EvalsConfig {
    validate_evals_config(
        &json!({"skill_name": "review-skill", "codebase": {"path": "."}, "evals": evals}),
        "test",
    )
    .unwrap()
}

/// Three evals: `review-loop` (two rubrics and a transcript check), `second-eval` (one rubric)
/// and `unused-eval` (one rubric, never given a fixture).
fn standard_evals() -> EvalsConfig {
    evals_with(vec![
        eval_json(
            "review-loop",
            vec![
                rubric("finds-defect", &[3, 2, 1, 0]),
                json!({"id": "ran-tests", "type": "transcript_check",
                       "check": "tool_invocation_matches", "pattern": "cargo"}),
                rubric("other-rubric", &[1, 0]),
            ],
        ),
        eval_json("second-eval", vec![rubric("tidy", &[1, 0])]),
        eval_json("unused-eval", vec![rubric("spare", &[1, 0])]),
    ])
}

fn fixture(eval: &str, assertion: &str, points: u32, message: &str) -> Value {
    json!({
        "eval": eval, "assertion": assertion, "expected_points": points, "final_message": message
    })
}

/// A skill's fixtures directory and an iteration's calibration directory under one temp root.
struct Env {
    temp: TempDir,
    fixtures: PathBuf,
    calibration: PathBuf,
    /// The codebases `conditions.json` would record; none unless a test sets them.
    codebases: Vec<CodebaseUse>,
}

impl Env {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let fixtures = temp.path().join("skill/evals/calibration");
        fs::create_dir_all(&fixtures).unwrap();
        let calibration = temp.path().join("iteration-1/calibration");
        Self {
            temp,
            fixtures,
            calibration,
            codebases: Vec::new(),
        }
    }

    fn write(&self, id: &str, body: Value) {
        fs::write(self.fixtures.join(format!("{id}.json")), body.to_string()).unwrap();
    }

    fn inputs<'a>(&'a self, evals: &'a EvalsConfig) -> CalibrationInputs<'a> {
        CalibrationInputs {
            evals,
            codebases: &self.codebases,
            fixtures_dir: &self.fixtures,
            calibration_dir: &self.calibration,
            judge_model: None,
            judge_samples: None,
            only: None,
            skip: None,
            overwrite: false,
            dry_run: false,
        }
    }

    fn plan(&self, evals: &EvalsConfig) -> CalibrationPlan {
        plan_calibration(&self.inputs(evals)).unwrap()
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(ToString::to_string).collect()
}

fn planned<'a>(plan: &'a CalibrationPlan, fixture_id: &str) -> &'a PlannedFixture {
    plan.fixtures
        .iter()
        .find(|fixture| fixture.fixture_id == fixture_id)
        .unwrap_or_else(|| panic!("no planned fixture {fixture_id}"))
}

fn response_file(fixture: &PlannedFixture, stem: &str) -> PathBuf {
    fixture
        .cell_dir
        .join("judge-responses")
        .join(format!("{stem}.json"))
}

fn capture_dir(fixture: &PlannedFixture, stem: &str) -> PathBuf {
    fixture.cell_dir.join("judge-responses").join(stem)
}

fn write_verdict(fixture: &PlannedFixture, stem: &str, body: Value) {
    fs::write(response_file(fixture, stem), body.to_string()).unwrap();
}

fn verdict(points: u32) -> Value {
    json!({"points": points, "evidence": "quoted from the evidence", "confidence": 0.8})
}

fn meta() -> ReportMeta<'static> {
    ReportMeta {
        harness: Some("claude-code".to_string()),
        judge_model: None,
        adapter: adapter_for(Harness::resolve("claude-code").unwrap()),
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// Every file (content) and directory (`None`) below `root`.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.insert(path.clone(), None);
                pending.push(path);
            } else {
                let content = fs::read(&path).unwrap();
                found.insert(path, Some(content));
            }
        }
    }
    found
}

fn plan_error(env: &Env, evals: &EvalsConfig) -> String {
    plan_calibration(&env.inputs(evals))
        .unwrap_err()
        .to_string()
}

fn sampled_evals(criteria_of_one: &str) -> EvalsConfig {
    let mut sampled = rubric("tidy", &[1, 0]);
    sampled["samples"] = json!(2);
    sampled["levels"][0]["criteria"] = json!(criteria_of_one);
    evals_with(vec![eval_json("second-eval", vec![sampled])])
}

mod bundle_parity;
mod fixture_links;
mod patch_fixtures;
mod plan;
mod report;
mod reuse_and_selection;
mod schemas;
