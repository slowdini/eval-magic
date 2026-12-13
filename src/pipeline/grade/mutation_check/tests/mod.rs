use super::*;
use crate::core::EvalsConfig;
use crate::core::layout;
use serde_json::{Value, json};

mod judging;
mod lifecycle;
mod outcomes;
mod patches;

/// A `__fixture` invocation as a shell command line.
fn fixture(args: &[&str]) -> String {
    let exe = crate::core::runtime::test_binary_path();
    assert!(
        exe.is_file(),
        "the __fixture command needs the eval-magic binary at {}; \
         run `cargo test`, which builds bins, or `cargo build` first",
        exe.display()
    );
    let mut command = format!("\"{}\" __fixture", exe.display());
    for arg in args {
        command.push_str(&format!(" \"{arg}\""));
    }
    command
}

/// Exits 0 only while `src/lib.txt` holds exactly `expected`.
fn suite(expected: &str) -> String {
    fixture(&["--require-file-text", "src/lib.txt", expected])
}

/// The directories one task is graded in.
struct World {
    /// The suite directory: mutant and reference sources resolve beneath it.
    evals_dir: PathBuf,
    iteration_dir: PathBuf,
    eval_root: PathBuf,
}

impl World {
    fn lib(&self) -> PathBuf {
        self.eval_root.join("src/lib.txt")
    }

    fn run_dir(&self) -> PathBuf {
        layout::cell_dir(&self.iteration_dir, "e1", "with_skill")
    }

    fn outputs(&self) -> PathBuf {
        self.eval_root
            .join(".eval-magic-outputs/eval-e1/with_skill")
    }
}

/// A skill with a bad and a good replacement file, and a finished task whose `src/lib.txt` holds
/// `good`.
fn world(root: &Path) -> World {
    let evals_dir = root.join("skill/evals");
    let iteration_dir = root.join("iteration-1");
    let eval_root = iteration_dir.join("env-g1-with_skill");
    fs::create_dir_all(evals_dir.join("mutants")).unwrap();
    fs::create_dir_all(evals_dir.join("reference")).unwrap();
    fs::write(evals_dir.join("mutants/bad.txt"), "bad").unwrap();
    fs::write(evals_dir.join("reference/good.txt"), "good").unwrap();
    fs::create_dir_all(eval_root.join("src")).unwrap();
    fs::write(eval_root.join("src/lib.txt"), "good").unwrap();
    let world = World {
        evals_dir,
        iteration_dir,
        eval_root,
    };
    write_dispatch(&world, false);
    world
}

/// One task `e1/with_skill` with a `run.json`; with `shared`, a second task on the same root.
fn write_dispatch(world: &World, shared: bool) {
    let task = |eval: &str| {
        let run_record =
            layout::cell_dir(&world.iteration_dir, eval, "with_skill").join("run.json");
        fs::create_dir_all(run_record.parent().unwrap()).unwrap();
        fs::write(&run_record, format!("{{\"run\":\"{eval}\"}}")).unwrap();
        json!({
            "eval_id": eval,
            "condition": "with_skill",
            "eval_root": world.eval_root,
            "outputs_dir": world.outputs(),
            "run_record_path": run_record
        })
    };
    let mut tasks = vec![task("e1")];
    if shared {
        tasks.push(task("e2"));
    }
    fs::write(
        world.iteration_dir.join("dispatch.json"),
        serde_json::to_vec(&json!({ "tasks": tasks })).unwrap(),
    )
    .unwrap();
}

/// A check whose mutant overwrites `src/lib.txt` with the bad file.
fn mutant_check(command: &str) -> AssertionMutationCheck {
    AssertionMutationCheck {
        id: "catches".into(),
        command: command.into(),
        mutant: replace(&[("src/lib.txt", "mutants/bad.txt")]),
        reference: None,
        timeout_seconds: None,
        weight: None,
    }
}

fn replace(entries: &[(&str, &str)]) -> MutationChange {
    MutationChange::Replace {
        replace: entries
            .iter()
            .map(|(destination, source)| (destination.to_string(), source.to_string()))
            .collect(),
    }
}

/// The authored form of [`mutant_check`], for building an `EvalsConfig`.
fn check_json(id: &str, command: &str) -> Value {
    json!({
        "id": id,
        "type": "mutation_check",
        "command": command,
        "mutant": { "replace": { "src/lib.txt": "mutants/bad.txt" } }
    })
}

fn config_with(assertions: Vec<Value>) -> EvalsConfig {
    serde_json::from_value(json!({
        "skill_name": "demo",
        "evals": [{
            "id": "e1",
            "prompt": "p",
            "expected_output": "o",
            "assertions": assertions
        }]
    }))
    .unwrap()
}
