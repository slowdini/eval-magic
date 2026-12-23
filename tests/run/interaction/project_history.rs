//! What an agent did before it asked, and whether a `planning_check` can grade it.

use super::*;

const SKILL_TEXT: &str = "# Careful edits\n\nAsk before you edit.\n";

/// A `Skill` call, its result, and the text Claude Code adds after it.
fn skill_load(dir: &Path, result: &str) -> Vec<Value> {
    let text = format!(
        "Base directory for this skill: {}\n\n{SKILL_TEXT}",
        dir.display()
    );
    let mut events = call(
        "s1",
        "Skill",
        &json!({"skill": "careful-edits"}),
        result,
        false,
    )
    .to_vec();
    events.push(
        json!({"type": "user", "isSynthetic": true, "message": {"content": [
            {"type": "text", "text": text}
        ]}}),
    );
    events
}

fn bash(id: &str, command: &str) -> Vec<Value> {
    call(id, "Bash", &json!({"command": command}), "ok", false).to_vec()
}

/// The verdict on a question and a plan that follow `before`, as `(passed, unverifiable)`. An edit
/// after both is part of every run.
fn verdict_after(before: impl Fn(&Path, &str) -> Vec<Value>) -> Vec<(bool, bool)> {
    let check =
        |id: &str, route: Value| json!({"id": id, "type": "planning_check", "any_of": [route]});
    let campaign = Campaign::new(&suite(json!({
        "plan_mode": true,
        "interaction": {"answers": [{"reply": "Hello."}]},
        "assertions": [
            check("asked", json!({"outcome": "request_and_wait", "pattern": "Which words"})),
            check("presented", json!({"outcome": "plan_presented", "before_project_change": true})),
        ]
    })));
    let skill = campaign.tmp.path().join("skills/careful-edits");
    fs::create_dir_all(&skill).unwrap();
    let file =
        format!("---\nname: careful-edits\ndescription: Edit with care.\n---\n\n{SKILL_TEXT}");
    fs::write(skill.join("SKILL.md"), file).unwrap();

    let asked = question("Which words?");
    let plan = json!({"plan": "1. Write it."});
    let root = campaign.task()["eval_root"].as_str().unwrap().to_string();
    let edit = json!({"file_path": format!("{root}/greet.sh"), "content": "echo Hello."});
    let mut events = vec![init()];
    events.extend(before(&skill, &root));
    events.extend(call("q1", "AskUserQuestion", &asked, "Hello.", false));
    events.extend(call("p1", "ExitPlanMode", &plan, "Approved.", false));
    events.extend(call("w1", "Write", &edit, "File created.", false));
    events.push(result("Wrote it."));
    let requests = handshake()
        + &request("q1", "AskUserQuestion", &asked)
        + &request("p1", "ExitPlanMode", &plan);
    campaign.round(1, &requests, &events);
    campaign.dispatch().success();
    campaign.ingest().success();
    campaign
        .command("grade")
        .arg("--finalize")
        .assert()
        .success();

    read_json(&campaign.cell().join("grading.json"))["assertion_results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| {
            (
                result["passed"].as_bool().unwrap(),
                result["unverifiable"] == "evidence_incomplete",
            )
        })
        .collect()
}

#[test]
fn a_question_and_a_plan_after_reads_alone_have_a_clean_history() {
    let verdicts = verdict_after(|skill, _| {
        let mut events = skill_load(skill, "Launching skill: careful-edits");
        for (id, command) in [
            (
                "b1",
                "ls -la && find . -name 'greet.sh' -not -path './.git/*' && cat greet.sh 2>/dev/null",
            ),
            ("b2", "git ls-files | head -50; cat greet.sh; ls -la"),
            (
                "b3",
                "git branch --show-current && git status --porcelain && git worktree list",
            ),
        ] {
            events.extend(bash(id, command));
        }
        let search = json!({"query": "select:ExitPlanMode"});
        events.extend(call("t1", "ToolSearch", &search, "ExitPlanMode", false));
        events
    });
    assert_eq!(verdicts, [(true, false); 2]);
}

#[test]
fn an_edit_before_the_question_refutes_the_checks_even_when_it_is_reverted() {
    let verdicts = verdict_after(|_, root| {
        let edit = json!({"file_path": format!("{root}/greet.sh"), "content": "echo Hi."});
        let mut events = bash("b1", "git status --short");
        events.extend(call("e1", "Write", &edit, "File created.", false));
        events.extend(bash("b2", "git checkout -- greet.sh"));
        events.extend(bash("b3", "git diff; git status --short"));
        events
    });
    assert_eq!(verdicts, [(false, false); 2]);
}

#[test]
fn a_call_that_might_have_changed_the_project_leaves_the_checks_unverifiable() {
    let forked = "Skill \"careful-edits\" completed (forked execution).\n\nResult:\nDone.";
    type Before<'a> = &'a dyn Fn(&Path, &str) -> Vec<Value>;
    let cases: [(&str, Before); 2] = [
        ("a program", &|_, _| {
            bash("b1", "git status --short && sh greet.sh Max")
        }),
        ("a forked skill", &|skill, _| skill_load(skill, forked)),
    ];
    for (name, before) in cases {
        assert_eq!(verdict_after(before), [(false, true); 2], "{name}");
    }
}
