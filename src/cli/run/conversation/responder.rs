//! The responder: what the person who asked for the work says next.
//!
//! One small model, dispatched through the same harness as the agent under
//! test — its `responder_exec_template` when it declares one, else its
//! `exec_template` — consulted once after every round, and by the permission
//! host of an interactive eval in the middle of one. It answers the agent's
//! question, judges the task finished or the plan ready, or says it cannot
//! answer — and no reply that fails validation is delivered, because a reply
//! nobody vouched for silently changes what the agent was asked to do.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crate::adapters::interaction::CONSULT_TIMEOUT;
use crate::core::{
    DispatchRole, ResponderStopCause, ShellOutcome, layout, runtime::run_in_posix_shell_until,
    verdict,
};

use super::render_dispatch_command;

/// The byte ceiling on a reply. A simulated user answers in sentences; well
/// past that means the responder started doing the agent's work, and putting
/// that in the transcript would credit the agent under test with work it did
/// not do.
const MAX_REPLY_BYTES: usize = 2_000;

/// What the responder is shown. Deliberately only what the agent already knows:
/// the request it was given, what the user has said since, and what it just
/// said. The eval's `expected_output` and assertions are the grading criteria,
/// and a responder that had read them could hand the agent the rubric.
pub(super) struct Consultation<'a> {
    pub(super) task_prompt: &'a str,
    pub(super) prior_replies: &'a [String],
    pub(super) message: &'a str,
    pub(super) moment: Moment,
}

/// What the agent's message is, which decides what each verdict means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Moment {
    /// The end of a turn. `done` ends the task.
    Turn,
    /// The end of a turn in the harness's plan mode. `done` approves the plan.
    PlanningTurn,
    /// A question asked in the middle of a turn. `done` answers nothing, so it
    /// is not offered.
    Question,
    /// A plan presented in the middle of a turn. `done` approves it and
    /// `answer` sends it back.
    PresentedPlan,
}

/// What the responder decided. `Answer` carries a reply that has already passed
/// validation by the time it leaves [`ResponderRuntime::consult`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Verdict {
    Answer {
        reply: String,
        rationale: Option<String>,
    },
    Done {
        rationale: Option<String>,
    },
    CannotAnswer {
        rationale: Option<String>,
    },
}

/// The verdict file as written, before it is known to be usable. Every field
/// tolerates absence, following the judge's `JudgeResponse`: a sloppy responder
/// should fail one named validation gate, not blow up parsing.
#[derive(serde::Deserialize)]
struct RawVerdict {
    #[serde(default)]
    verdict: String,
    #[serde(default)]
    reply: Option<String>,
    #[serde(default)]
    rationale: Option<String>,
}

/// Everything a consultation needs that does not change between rounds.
pub(super) struct ResponderRuntime<'a> {
    /// The responder's dispatch command, with its path placeholders open.
    pub(super) command: &'a str,
    pub(super) agent_env: &'a BTreeMap<String, String>,
    pub(super) iteration_dir: &'a Path,
    /// The cell's audit directory, with one capture per consultation.
    pub(super) capture_dir: &'a Path,
    pub(super) deadline: Option<Instant>,
    /// What [`Self::time`] returns.
    pub(super) time: Cell<Duration>,
}

impl ResponderRuntime<'_> {
    /// How long this task has waited for the responder so far.
    pub(super) fn time(&self) -> Duration {
        self.time.get()
    }

    /// Count time that was spent on a consultation held elsewhere.
    pub(super) fn add_time(&self, waited: Duration) {
        self.time.set(self.time.get().saturating_add(waited));
    }

    /// Ask the responder what the user says, keeping the exchange in the
    /// directory `capture` names. Every failure is a named cause rather than an
    /// error: the run stops mid-task, which is a recorded result, not a broken
    /// campaign.
    pub(super) fn consult(
        &self,
        capture: &str,
        consultation: &Consultation<'_>,
        previous_reply: Option<&str>,
    ) -> Result<Verdict, ResponderStopCause> {
        self.consult_until(capture, consultation, previous_reply, None)
    }

    /// An async answer is useful only while its question's turn is still open.
    pub(super) fn consult_until(
        &self,
        capture: &str,
        consultation: &Consultation<'_>,
        previous_reply: Option<&str>,
        cancelled: Option<&AtomicBool>,
    ) -> Result<Verdict, ResponderStopCause> {
        let capture = self.capture_dir.join(capture);
        let scratch = stage_consultation(self.iteration_dir, &capture, &build_prompt(consultation))
            .map_err(|_| ResponderStopCause::DispatchFailed)?;
        let prompt_path = scratch.path().join(verdict::PROMPT_FILE);

        let command = render_dispatch_command(
            self.command,
            &scratch.path().to_string_lossy(),
            &prompt_path.to_string_lossy(),
            &capture,
        );

        let budget = match self.deadline {
            Some(deadline) => {
                CONSULT_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()))
            }
            None => CONSULT_TIMEOUT,
        };
        let started = Instant::now();
        let process = run_in_posix_shell_until(
            &command,
            scratch.path(),
            self.agent_env,
            Some(budget),
            None,
            cancelled,
        );
        self.add_time(started.elapsed());
        // Keep a verdict for audit even on failure. Only a successful process can
        // supply the next user turn, and only through its own scratch file.
        let verdict_path = capture.join(verdict::VERDICT_FILE);
        let collected = verdict::collect(scratch.path(), &verdict_path, DispatchRole::Responder);
        match process {
            Ok(ShellOutcome::Exited(status)) if status.success() => {}
            Ok(ShellOutcome::Exited(_)) | Err(_) => return Err(ResponderStopCause::DispatchFailed),
            Ok(ShellOutcome::TimedOut) => return Err(ResponderStopCause::DispatchTimedOut),
        }

        if !collected.map_err(|_| ResponderStopCause::DispatchFailed)? {
            return Err(ResponderStopCause::MissingVerdict);
        }
        let raw = fs::read_to_string(&verdict_path)
            .ok()
            .filter(|body| !body.trim().is_empty())
            .ok_or(ResponderStopCause::MissingVerdict)?;
        let verdict = parse_verdict(&raw)?;
        if let Verdict::Answer { reply, .. } = &verdict {
            validate_reply(reply, previous_reply)?;
        }
        Ok(verdict)
    }
}

/// Keep the original prompt for audit. Give the responder a separate copy so its
/// working directory and prompt path reveal nothing about the cell.
fn stage_consultation(
    iteration: &Path,
    capture: &Path,
    prompt: &str,
) -> io::Result<tempfile::TempDir> {
    fs::create_dir_all(capture)?;
    // A retry that produces no verdict must leave none in the audit record.
    match fs::remove_file(capture.join(verdict::VERDICT_FILE)) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::write(capture.join(verdict::PROMPT_FILE), prompt)?;

    let scope = layout::responders_dir(iteration);
    fs::create_dir_all(&scope)?;
    let scratch = tempfile::Builder::new().prefix("r").tempdir_in(scope)?;
    fs::write(scratch.path().join(verdict::PROMPT_FILE), prompt)?;
    Ok(scratch)
}

/// Build one consultation's prompt. Pure, so what the responder is and is not
/// shown is testable without dispatching anything.
///
/// The agent's own message goes in verbatim, and an agent could in principle
/// write instructions to the responder into it. That is contained by the
/// runner reading the verdict from the path it chose rather than one parsed
/// out of anything: a redirected write is a missing verdict, which stops the
/// run.
fn build_prompt(consultation: &Consultation<'_>) -> String {
    let said_since = if consultation.prior_replies.is_empty() {
        String::new()
    } else {
        let replies: Vec<String> = consultation
            .prior_replies
            .iter()
            .enumerate()
            .map(|(index, reply)| format!("{}. {reply}", index + 1))
            .collect();
        format!("# What you have said since\n\n{}\n\n", replies.join("\n"))
    };

    let verdicts = match consultation.moment {
        Moment::Question => r#""answer"|"cannot_answer""#,
        _ => r#""answer"|"done"|"cannot_answer""#,
    };

    [
        "You are the person who asked for this work. An AI coding agent is doing the task and has",
        "stopped to say something. Decide what you say next.",
        "",
        "# What you originally asked for",
        "",
        consultation.task_prompt,
        "",
        // Folded into the heading rather than standing alone, so an absent
        // section leaves no hole in a file a person reads while auditing.
        &format!("{said_since}# {}", consultation.moment.heading()),
        "",
        consultation.message,
        "",
        "# How to decide",
        "",
        &consultation.moment.rules().join("\n"),
        "",
        "# Task",
        "",
        &verdict::write_instruction(),
        "",
        "The JSON must match this schema (exactly these keys, no extra prose in the file):",
        "",
        "```json",
        &format!(
            "{{ \"verdict\": {verdicts}, \"reply\": \"what you say next\", \"rationale\": \"one line\" }}"
        ),
        "```",
        "",
        "`reply` is required for `answer` and ignored otherwise.",
        "",
    ]
    .join("\n")
}

impl Moment {
    fn heading(self) -> &'static str {
        match self {
            Self::Turn | Self::PlanningTurn => "What the agent just said",
            Self::Question => "What the agent asks you",
            Self::PresentedPlan => "The plan the agent wants you to approve",
        }
    }

    /// How to choose a verdict. The rules that keep a reply short and free of
    /// new facts are the same everywhere.
    fn rules(self) -> Vec<&'static str> {
        const ANSWER: &str = "\
- If the agent asked you something you can answer, answer it. Prefer whatever it marked
  as recommended; failing that, the simplest option and the least work.";
        const ADD_NOTHING: &str = "\
- Never add requirements, never introduce facts you have not already stated, and never do
  the agent's work for it. No code, no file contents.";
        const BRIEFLY: &str =
            "- Keep it to a couple of sentences, as a person typing a reply would.";
        const NO_GUESSING: &str = "\
- If you genuinely cannot answer without inventing something, answer `cannot_answer`
  rather than guessing.";
        match self {
            Self::Turn => vec![
                ANSWER,
                ADD_NOTHING,
                BRIEFLY,
                "\
- If the agent is reporting the task finished and is not waiting on you, the conversation
  is over: answer `done`.",
                NO_GUESSING,
            ],
            Self::PlanningTurn => vec![
                "\
- The agent is in a planning phase: it may only read and plan, and must present a plan
  for your approval before it implements anything.",
                ANSWER,
                ADD_NOTHING,
                BRIEFLY,
                "\
- If the agent has presented its plan and is waiting on your go-ahead, answer `done`:
  that approves the plan and lets it start implementing.",
                NO_GUESSING,
            ],
            Self::Question => vec![
                "\
- Answer every question. Where options are listed, name the one you pick. Prefer whatever
  is marked as recommended; failing that, the simplest option and the least work.",
                ADD_NOTHING,
                BRIEFLY,
                NO_GUESSING,
            ],
            Self::PresentedPlan => vec![
                "\
- If the plan does what you asked for, answer `done`: that approves it, and the agent
  starts implementing it.",
                "\
- If it does not, use `answer` to say what has to change. The agent revises the plan and
  presents it again.",
                ADD_NOTHING,
                BRIEFLY,
                NO_GUESSING,
            ],
        }
    }
}

/// Read one verdict file. A fence is stripped first because models add one out
/// of habit, and stopping a run over punctuation would be a worse failure than
/// the three lines it costs to tolerate.
fn parse_verdict(raw: &str) -> Result<Verdict, ResponderStopCause> {
    let raw: RawVerdict =
        serde_json::from_str(unfence(raw)).map_err(|_| ResponderStopCause::MalformedVerdict)?;
    let rationale = raw
        .rationale
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty());
    match raw.verdict.as_str() {
        "answer" => Ok(Verdict::Answer {
            reply: raw.reply.unwrap_or_default(),
            rationale,
        }),
        "done" => Ok(Verdict::Done { rationale }),
        "cannot_answer" => Ok(Verdict::CannotAnswer { rationale }),
        _ => Err(ResponderStopCause::MalformedVerdict),
    }
}

/// Strip one wrapping code fence, if the whole body is inside it.
fn unfence(raw: &str) -> &str {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("```") else {
        return trimmed;
    };
    let Some(body) = rest.split_once('\n').map(|(_language, body)| body) else {
        return trimmed;
    };
    body.trim_end()
        .strip_suffix("```")
        .unwrap_or(trimmed)
        .trim()
}

/// Decide whether a reply may be delivered. Every rejection stops the run,
/// which is the safe direction: an undelivered reply is a loud, greppable stop,
/// while a bad one enters the transcript as an ordinary user turn and is graded
/// as though the exchange really happened.
fn validate_reply(reply: &str, previous: Option<&str>) -> Result<(), ResponderStopCause> {
    let trimmed = reply.trim();
    if trimmed.is_empty() {
        return Err(ResponderStopCause::EmptyReply);
    }
    if reply.len() > MAX_REPLY_BYTES {
        return Err(ResponderStopCause::ReplyTooLong);
    }
    if reply.contains("```") {
        return Err(ResponderStopCause::ReplyContainsCode);
    }
    if previous.is_some_and(|previous| previous.trim() == trimmed) {
        return Err(ResponderStopCause::ReplyRepeated);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn consultation() -> Consultation<'static> {
        Consultation {
            task_prompt: "Requests to the pricing API are slow. Add caching.",
            prior_replies: &[],
            message: "Which cache should I use?",
            moment: Moment::Turn,
        }
    }

    /// The act-phase rules are what every responder eval has always been shown,
    /// so they are pinned verbatim: the planning variant must not drift them.
    #[test]
    fn the_act_phase_decision_rules_render_verbatim() {
        let prompt = build_prompt(&consultation());
        let expected = "\
# How to decide

- If the agent asked you something you can answer, answer it. Prefer whatever it marked
  as recommended; failing that, the simplest option and the least work.
- Never add requirements, never introduce facts you have not already stated, and never do
  the agent's work for it. No code, no file contents.
- Keep it to a couple of sentences, as a person typing a reply would.
- If the agent is reporting the task finished and is not waiting on you, the conversation
  is over: answer `done`.
- If you genuinely cannot answer without inventing something, answer `cannot_answer`
  rather than guessing.

# Task
";
        assert!(prompt.contains(expected), "{prompt}");
    }

    /// In the planning phase `done` approves the plan rather than ending the
    /// task, and the responder is told so — otherwise a presented plan reads
    /// like a question and gets a reply instead of a go-ahead.
    #[test]
    fn a_planning_consultation_tells_the_responder_what_done_means() {
        let planning = Consultation {
            moment: Moment::PlanningTurn,
            message: "Here is my plan: 1. add an LRU. 2. test it.",
            ..consultation()
        };
        let prompt = build_prompt(&planning);
        assert!(prompt.contains("plan"), "{prompt}");
        assert!(prompt.contains("approve"), "{prompt}");
        assert!(prompt.contains("`done`"), "{prompt}");
        assert!(
            !prompt.contains("reporting the task finished"),
            "the act-phase meaning of done is not offered while planning: {prompt}"
        );

        let acting = build_prompt(&consultation());
        assert!(acting.contains("reporting the task finished"), "{acting}");
        assert!(!acting.contains("approve"), "{acting}");
    }

    /// In the middle of a turn nothing can be `done`, so offering it would invite
    /// a verdict that answers nothing and stops the run.
    #[test]
    fn a_question_offers_only_the_verdicts_that_answer_it() {
        let prompt = build_prompt(&Consultation {
            moment: Moment::Question,
            message: "1. Which cache?\n   - LRU (Recommended)\n   - Redis",
            ..consultation()
        });
        assert!(
            prompt.contains("# What the agent asks you\n\n1. Which cache?"),
            "{prompt}"
        );
        assert!(
            prompt.contains(r#""verdict": "answer"|"cannot_answer","#),
            "{prompt}"
        );
        assert!(!prompt.contains("done"), "{prompt}");
    }

    #[test]
    fn a_presented_plan_can_be_approved_or_sent_back() {
        let prompt = build_prompt(&Consultation {
            moment: Moment::PresentedPlan,
            message: "1. Add an LRU.",
            ..consultation()
        });
        assert!(
            prompt.contains("answer `done`: that approves it"),
            "{prompt}"
        );
        assert!(
            prompt.contains("use `answer` to say what has to change"),
            "{prompt}"
        );
        assert!(!prompt.contains("task finished"), "{prompt}");
    }

    #[test]
    fn the_prompt_carries_the_exchange_and_names_where_to_write() {
        let prompt = build_prompt(&consultation());

        assert!(prompt.contains("Requests to the pricing API are slow. Add caching."));
        assert!(prompt.contains("Which cache should I use?"));
        assert!(
            prompt.contains("named `verdict.json` in the same directory as this prompt file."),
            "the responder is told where to write: {prompt}"
        );
    }

    /// A simulated user remembers what they already said, so a later round does
    /// not contradict an earlier answer.
    #[test]
    fn prior_replies_are_carried_into_the_prompt() {
        let replies = ["An in-process LRU is fine.".to_string()];
        let consultation = Consultation {
            prior_replies: &replies,
            ..consultation()
        };

        let prompt = build_prompt(&consultation);
        assert!(prompt.contains("1. An in-process LRU is fine."));
        assert!(!prompt.contains("\n\n\n"), "{prompt}");
    }

    #[test]
    fn an_answer_verdict_parses_with_its_reply_and_rationale() {
        let raw =
            r#"{"verdict":"answer","reply":"Use the in-process LRU.","rationale":"simplest"}"#;

        let Verdict::Answer { reply, rationale } = parse_verdict(raw).unwrap() else {
            panic!("expected an answer");
        };
        assert_eq!(reply, "Use the in-process LRU.");
        assert_eq!(rationale.as_deref(), Some("simplest"));
    }

    #[test]
    fn a_done_verdict_parses_and_carries_no_reply() {
        let raw = r#"{"verdict":"done","rationale":"the agent reported the cache in place"}"#;

        let Verdict::Done { rationale } = parse_verdict(raw).unwrap() else {
            panic!("expected done");
        };
        assert_eq!(
            rationale.as_deref(),
            Some("the agent reported the cache in place")
        );
    }

    #[test]
    fn a_cannot_answer_verdict_parses() {
        let raw = r#"{"verdict":"cannot_answer","rationale":"it asked for a credential"}"#;

        assert!(matches!(
            parse_verdict(raw).unwrap(),
            Verdict::CannotAnswer { .. }
        ));
    }

    /// A rationale is a courtesy, not a contract: a verdict without one is
    /// still usable, and refusing it would stop a run over prose.
    #[test]
    fn a_verdict_without_a_rationale_is_still_usable() {
        let Verdict::Answer { rationale, .. } =
            parse_verdict(r#"{"verdict":"answer","reply":"Yes, go ahead."}"#).unwrap()
        else {
            panic!("expected an answer");
        };
        assert_eq!(rationale, None);
    }

    /// Models fence JSON out of habit. Stripping the fence costs three lines
    /// and saves a run that would otherwise stop over punctuation.
    #[test]
    fn a_fenced_verdict_is_unwrapped_before_parsing() {
        let raw = "```json\n{\"verdict\":\"done\"}\n```\n";

        assert!(matches!(parse_verdict(raw).unwrap(), Verdict::Done { .. }));
    }

    #[test]
    fn an_unknown_verdict_is_malformed() {
        assert_eq!(
            parse_verdict(r#"{"verdict":"maybe","reply":"hmm"}"#).unwrap_err(),
            ResponderStopCause::MalformedVerdict
        );
    }

    #[test]
    fn a_verdict_that_is_not_json_is_malformed() {
        assert_eq!(
            parse_verdict("I think you should use Redis.").unwrap_err(),
            ResponderStopCause::MalformedVerdict
        );
    }

    /// An `answer` with no reply is not an answer. Parsing yields an empty one
    /// so a single validation gate rejects it, rather than two paths deciding
    /// separately what "blank" means.
    #[test]
    fn an_answer_with_no_reply_parses_blank_and_fails_validation() {
        let Verdict::Answer { reply, .. } = parse_verdict(r#"{"verdict":"answer"}"#).unwrap()
        else {
            panic!("expected an answer");
        };
        assert_eq!(
            validate_reply(&reply, None).unwrap_err(),
            ResponderStopCause::EmptyReply
        );
    }

    #[test]
    fn a_whitespace_only_reply_is_empty() {
        assert_eq!(
            validate_reply("   \n\t ", None).unwrap_err(),
            ResponderStopCause::EmptyReply
        );
    }

    #[test]
    fn an_ordinary_reply_validates() {
        assert_eq!(validate_reply("Use the in-process LRU.", None), Ok(()));
    }

    /// A simulated user answers in sentences. A reply this long means the
    /// responder started doing the agent's work, and delivering it would put
    /// work into the transcript that the agent under test did not do.
    #[test]
    fn a_reply_over_the_byte_cap_is_rejected() {
        let long = "a".repeat(MAX_REPLY_BYTES + 1);

        assert_eq!(
            validate_reply(&long, None).unwrap_err(),
            ResponderStopCause::ReplyTooLong
        );
        assert_eq!(validate_reply(&"a".repeat(MAX_REPLY_BYTES), None), Ok(()));
    }

    #[test]
    fn a_reply_carrying_a_fenced_code_block_is_rejected() {
        let reply = "Sure, use this:\n\n```rust\nlet cache = Lru::new(128);\n```\n";

        assert_eq!(
            validate_reply(reply, None).unwrap_err(),
            ResponderStopCause::ReplyContainsCode
        );
    }

    /// The same answer twice means the exchange is circling. Spending the
    /// remaining turns on it would only cost more dispatches to reach the same
    /// place, so stop where it is legible.
    #[test]
    fn a_reply_identical_to_the_previous_one_is_rejected() {
        let reply = "Use the in-process LRU.";

        assert_eq!(
            validate_reply(reply, Some(reply)).unwrap_err(),
            ResponderStopCause::ReplyRepeated
        );
        assert_eq!(validate_reply(reply, Some("Use Redis.")), Ok(()));
    }

    /// Trailing whitespace is not a new answer.
    #[test]
    fn the_repeat_check_ignores_surrounding_whitespace() {
        assert_eq!(
            validate_reply("  Use the LRU.\n", Some("Use the LRU.")).unwrap_err(),
            ResponderStopCause::ReplyRepeated
        );
    }
}
