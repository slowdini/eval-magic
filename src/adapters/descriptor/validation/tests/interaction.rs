//! `[interaction]` invariants: the `{interaction_args}` slot needs the table, no judge or
//! responder may carry it, and the arguments must work wherever the slot sits.

use super::{TOOLED, err_of, load_descriptor};

const ARGS: &str = " --mcp-config <interaction_config> --permission-prompt-tool x";

fn descriptor(exec_slot: &str, resume_slot: &str, extra: &str) -> String {
    format!(
        "{TOOLED}\n\
         [transcript]\n\
         events_filename = \"demo-events.jsonl\"\n\
         parser = \"claude-stream-json\"\n\n\
         [dispatch]\n\
         exec_template = \"demo{{mode_args}}{exec_slot} <eval-root> <outputs_dir>\"\n\
         {extra}\n\
         [conversation]\n\
         resume_exec_template = \"demo resume{{mode_args}}{resume_slot} --cd <eval-root> \
         {{session_arg}} {{prompt_arg}} > <outputs_dir>/demo-events.jsonl\"\n\n\
         [plan_mode]\n\
         plan_args = \" --permission-mode plan\"\n\
         act_args = \" --permission-mode acceptEdits\"\n"
    )
}

fn table(launch_args: &str) -> String {
    format!("\n[interaction]\nhost = \"claude-permission-tool\"\nlaunch_args = \"{launch_args}\"\n")
}

const SLOT: &str = "{interaction_args}";

fn loaded(src: &str) -> crate::adapters::descriptor::HarnessDescriptor {
    load_descriptor(src, "test.toml").expect("the descriptor should load")
}

#[test]
fn an_interactive_harness_names_the_mode_an_approved_plan_continues_in() {
    let src = descriptor(SLOT, SLOT, "") + &table(ARGS);
    assert_eq!(
        loaded(&src).interaction_support().unwrap().act_mode,
        "acceptEdits"
    );

    let shorthand = src.replace(
        "--permission-mode acceptEdits",
        "--dangerously-skip-permissions",
    );
    assert_eq!(
        loaded(&shorthand).interaction_support().unwrap().act_mode,
        "bypassPermissions"
    );
}

/// These descriptors still run every other eval, so they load and only an interactive eval is
/// refused, with the reason.
#[test]
fn a_harness_that_cannot_run_interactive_evals_still_loads_and_says_why() {
    for (src, expected) in [
        (descriptor("", "", ""), "[interaction]"),
        (
            descriptor("", SLOT, "") + &table(ARGS),
            "dispatch.exec_template",
        ),
        (
            descriptor(SLOT, "", "") + &table(ARGS),
            "conversation.resume_exec_template",
        ),
        (
            (descriptor(SLOT, SLOT, "") + &table(ARGS))
                .replace("--permission-mode acceptEdits", "--yes"),
            "plan_mode.act_args",
        ),
    ] {
        let reason = loaded(&src).interaction_support().unwrap_err();
        assert!(reason.contains(expected), "{expected}: {reason}");
    }
}

/// The first round runs the alternate template when there is one, so that is the one that needs
/// the slot.
#[test]
fn an_initial_subject_template_needs_the_slot_itself() {
    let initial = |slot: &str| {
        descriptor(
            SLOT,
            SLOT,
            &format!(
                "[dispatch.initial_subject]\nstdin = \"text\"\n\
                 exec_template = \"demo{{mode_args}}{slot} --cd <eval-root> > \
                 <outputs_dir>/demo-events.jsonl\"\n"
            ),
        ) + &table(ARGS)
    };
    assert!(loaded(&initial(SLOT)).interaction_support().is_ok());
    let reason = loaded(&initial("")).interaction_support().unwrap_err();
    assert!(
        reason.contains("dispatch.initial_subject.exec_template"),
        "{reason}"
    );
}

/// Nothing would fill the slot, so it would reach the shell as written.
#[test]
fn rejects_the_slot_without_the_table() {
    for (src, field) in [
        (descriptor(SLOT, "", ""), "dispatch.exec_template"),
        (
            descriptor("", SLOT, ""),
            "conversation.resume_exec_template",
        ),
    ] {
        let error = err_of(&src);
        assert!(error.contains(field), "{error}");
        assert!(error.contains("[interaction]"), "{error}");
    }
}

/// The host answers for the user the agent under test talks to. A judge or responder has none.
#[test]
fn rejects_the_slot_in_a_judge_or_responder_template() {
    for role in ["judge", "responder"] {
        let own = format!(
            "{role}_exec_template = \"demo{{interaction_args}} <eval-root> \
             <dispatch_prompt_path> <outputs_dir>\""
        );
        let error = err_of(&(descriptor(SLOT, SLOT, &own) + &table(ARGS)));
        assert!(error.contains(&format!("{role}_exec_template")), "{error}");
        assert!(error.contains(SLOT), "{error}");
    }
}

/// `--mcp-config` takes every value up to the next flag, so the prompt after the slot would be
/// read as another config file.
#[test]
fn rejects_launch_arguments_that_would_swallow_the_prompt() {
    for args in [
        " --permission-prompt-tool x",
        " --permission-prompt-tool x --mcp-config <interaction_config>",
        " --mcp-config <interaction_config> other.json --permission-prompt-tool x",
    ] {
        let error = err_of(&(descriptor(SLOT, SLOT, "") + &table(args)));
        assert!(error.contains("launch_args"), "{args}: {error}");
        assert!(error.contains("<interaction_config>"), "{args}: {error}");
    }
}
