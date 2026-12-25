//! Answers to completed async questions in a Codex turn.
//!
//! The app-server reader must keep consuming events while the responder runs. Poll one
//! decision at a time in item order so later questions see the replies already spent.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adapters::interaction::{
    Consult, Consulted, DecisionReason, History, Request, ResponderConfig, ResponderNote, Step,
    decide, settle,
};
use crate::core::InteractionPolicy;

/// What the runner hands the client at the start of each round. The responder inherits
/// the runner's environment. Its configuration holds only the command and consultation inputs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Session {
    pub policy: InteractionPolicy,
    pub responder: Option<ResponderConfig>,
    pub prior: Vec<Record>,
}

/// A decision consumes budget. Delivery to a live turn is recorded separately by the client.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    pub id: String,
    pub round: u32,
    pub reason: DecisionReason,
    pub reply: Option<String>,
    pub responder: Option<ResponderNote>,
    pub responder_ms: u64,
}

impl Record {
    fn replay(&self, history: &mut History) {
        history.record(
            self.round,
            Some(&self.id),
            self.reason,
            self.reply.as_deref(),
            self.responder.is_some(),
        );
    }
}

type Consultant = fn(&ResponderConfig, &Consult, &AtomicBool) -> Consulted;

struct Running {
    id: String,
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<(Consult, Consulted, u64)>,
}

pub(crate) struct Worker {
    policy: InteractionPolicy,
    responder: Option<Arc<ResponderConfig>>,
    round: u32,
    history: History,
    queue: VecDeque<(String, Request)>,
    running: Option<Running>,
    consult: Consultant,
}

impl Worker {
    pub(crate) fn with_consultant(session: Session, round: u32, consult: Consultant) -> Self {
        let mut history = History::default();
        for record in session.prior {
            record.replay(&mut history);
        }
        Self {
            policy: session.policy,
            responder: session.responder.map(Arc::new),
            round,
            history,
            queue: VecDeque::new(),
            running: None,
            consult,
        }
    }

    /// Only a completed, structured question can consume an answer. A repeated item ID
    /// would make the link from an answer to its question ambiguous.
    pub(crate) fn enqueue(&mut self, item: &Value) -> Result<()> {
        ensure!(
            item["type"] == "agentMessage"
                && item["delivery"] == "async"
                && item["text"].is_string(),
            "expected a Codex async agent message"
        );
        let id = item["id"]
            .as_str()
            .filter(|id| !id.trim().is_empty())
            .context("Codex question has no item ID")?;
        ensure!(
            !self.history.has_decided(id) && !self.pending_ids().any(|pending| pending == id),
            "duplicate Codex question ID {id:?}"
        );
        let request = normalize(&item["questions"])?;
        self.queue.push_back((id.to_owned(), request));
        Ok(())
    }

    fn pending_ids(&self) -> impl Iterator<Item = &String> {
        self.running
            .iter()
            .map(|active| &active.id)
            .chain(self.queue.iter().map(|(id, _)| id))
    }

    pub(crate) fn pending(&self) -> Vec<String> {
        self.pending_ids().cloned().collect()
    }

    /// Return a decision immediately when scripted. A responder runs on a separate thread
    /// and its decision is available on a later poll. Persist the start before
    /// spawning it, since a timeout can kill this process without running Drop.
    pub(crate) fn poll(
        &mut self,
        on_start: impl FnOnce(&str) -> Result<()>,
    ) -> Result<Option<Record>> {
        let (id, decision, responder_ms) = if let Some(active) = self.running.take() {
            if !active.thread.is_finished() {
                self.running = Some(active);
                return Ok(None);
            }
            let (consult, consulted, elapsed) = active
                .thread
                .join()
                .map_err(|_| anyhow::anyhow!("Codex responder thread panicked"))?;
            let decision = settle(
                &self.policy,
                &self.history,
                &consult.ask,
                consulted,
                consult.capture,
            );
            (active.id, decision, elapsed)
        } else {
            let Some((id, request)) = self.queue.pop_front() else {
                return Ok(None);
            };
            match decide(
                &self.policy,
                self.responder.is_some(),
                &self.history,
                &id,
                request,
            ) {
                Step::Decided(decision) => (id, decision, 0),
                Step::Consult(ask) => {
                    let consult = self.history.consult(self.round, ask);
                    on_start(&id)?;
                    self.start(id, consult)?;
                    return Ok(None);
                }
            }
        };
        let record = Record {
            id,
            round: self.round,
            reason: decision.reason,
            reply: decision.outcome.words().map(str::to_owned),
            responder: decision.responder,
            responder_ms,
        };
        record.replay(&mut self.history);
        Ok(Some(record))
    }

    fn start(&mut self, id: String, consult: Consult) -> Result<()> {
        let responder = self
            .responder
            .clone()
            .context("no Codex responder configured")?;
        let dispatch = self.consult;
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::clone(&cancel);
        let thread = thread::Builder::new()
            .name("codex-responder".into())
            .spawn(move || {
                let started = Instant::now();
                let consulted = dispatch(&responder, &consult, &cancelled);
                let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                (consult, consulted, elapsed)
            })
            .context("could not start Codex responder thread")?;
        self.running = Some(Running { id, cancel, thread });
        Ok(())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(active) = self.running.take() {
            active.cancel.store(true, Ordering::Relaxed);
            let _ = active.thread.join();
        }
    }
}

/// One message takes one reply, even if it includes several questions. Only titles are
/// eligible for regex matching. The responder also sees any options.
fn normalize(questions: &Value) -> Result<Request> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Question {
        title: String,
        options: Option<Vec<String>>,
    }
    let questions =
        Vec::<Question>::deserialize(questions).context("invalid Codex async questions")?;
    ensure!(!questions.is_empty(), "empty Codex async question group");
    let mut titles = Vec::new();
    let mut lines = Vec::new();
    for (index, question) in questions.into_iter().enumerate() {
        let title = question.title.trim();
        ensure!(!title.is_empty(), "blank Codex question title");
        lines.push(format!("{}. {title}", index + 1));
        for option in question.options.unwrap_or_default() {
            let option = option.trim();
            ensure!(!option.is_empty(), "blank Codex question option");
            lines.push(format!("   - {option}"));
        }
        titles.push(question.title);
    }
    Ok(Request::Question {
        text: titles.join("\n"),
        prompt: lines.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::adapters::cli_command::shell_quote_arg;
    use crate::core::{InteractionAnswer, layout, runtime::test_binary_path};

    fn session() -> Session {
        Session {
            policy: InteractionPolicy {
                answers: vec![
                    InteractionAnswer {
                        reply: "French and formal.".into(),
                        question_matches: Some("tone".into()),
                    },
                    InteractionAnswer {
                        reply: "Later.".into(),
                        question_matches: None,
                    },
                ],
                max_replies: Some(1),
                ..Default::default()
            },
            responder: None,
            prior: Vec::new(),
        }
    }

    fn question(id: &str) -> Value {
        json!({"type":"agentMessage", "delivery":"async", "id":id, "text":"Choose a tone.",
            "questions":[{"title":"Which language?", "options":["French", "Pick a tone"]}]})
    }

    fn group(id: &str) -> Value {
        let mut item = question(id);
        item["questions"].as_array_mut().unwrap().push(json!({
            "title": "Which tone?", "options": ["Formal", "Informal"]
        }));
        item
    }

    #[test]
    fn groups_match_only_titles_and_preserve_the_answer_order_and_bound_across_resume() {
        let mut worker = Worker::new(session(), 1);
        worker.enqueue(&question("mismatch")).unwrap();
        worker.enqueue(&group("match")).unwrap();
        assert_eq!(worker.pending(), ["mismatch", "match"]);
        assert!(worker.enqueue(&group("match")).is_err());
        let first = worker.poll(|_| Ok(())).unwrap().unwrap();
        assert_eq!(first.reason, DecisionReason::QuestionMismatch);
        assert_eq!(first.reply, None);
        let second = worker.poll(|_| Ok(())).unwrap().unwrap();
        assert_eq!(second.reply.as_deref(), Some("French and formal."));
        assert_eq!(second.responder_ms, 0);
        assert!(worker.pending().is_empty());
        assert_eq!(worker.poll(|_| Ok(())).unwrap(), None);

        let resumed = Session {
            prior: vec![first, second],
            ..session()
        };
        let mut worker = Worker::new(serde_json::from_value(json!(resumed)).unwrap(), 2);
        assert!(worker.enqueue(&group("match")).is_err());
        worker.enqueue(&question("later")).unwrap();
        let last = worker.poll(|_| Ok(())).unwrap().unwrap();
        assert_eq!(last.round, 2);
        assert_eq!(last.reason, DecisionReason::ReplyLimitReached);
        assert_eq!(last.reply, None);
    }

    #[test]
    fn async_questions_may_omit_options_or_pass_null() {
        let questions =
            json!([{"title":"Which language?"},{"title":"Which tone?", "options":null}]);
        assert_eq!(
            normalize(&questions).unwrap(),
            Request::Question {
                text: "Which language?\nWhich tone?".into(),
                prompt: "1. Which language?\n2. Which tone?".into()
            }
        );
    }

    #[test]
    fn rejects_untyped_and_malformed_questions_before_spending_a_reply() {
        let mut worker = Worker::new(session(), 1);
        for (pointer, invalid) in [
            ("/id", json!(" ")),
            ("/type", json!("userMessage")),
            ("/delivery", json!("other")),
            ("/questions", json!([])),
            ("/questions/1/title", json!(" ")),
            (
                "/questions/1",
                json!({"title": "Which tone?", "isSecret": true}),
            ),
            ("/questions/0/options", json!("a")),
            ("/questions/1/options/1", json!(false)),
            ("/questions/0/options/0", json!(" ")),
        ] {
            let mut malformed = group("q");
            *malformed.pointer_mut(pointer).unwrap() = invalid;
            assert!(worker.enqueue(&malformed).is_err(), "{malformed}");
        }
        assert!(worker.pending().is_empty());
        worker.enqueue(&group("q")).unwrap();
        assert_eq!(
            worker.poll(|_| Ok(())).unwrap().unwrap().reason,
            DecisionReason::ScriptedAnswer
        );
    }

    fn responding(dir: &tempfile::TempDir, flags: &str) -> Session {
        Session {
            policy: InteractionPolicy::default(),
            responder: Some(ResponderConfig {
                command: format!(
                    "{} __fixture {flags}",
                    shell_quote_arg(&test_binary_path().to_string_lossy())
                ),
                iteration_dir: dir.path().join("eval/iteration-1"),
                capture_dir: dir.path().join("captures"),
                task_prompt: "Write a greeting.".into(),
                prior_replies: vec!["Use Python.".into()],
                deadline_ms: None,
            }),
            prior: Vec::new(),
        }
    }

    fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(value) = check() {
                return value;
            }
            assert!(Instant::now() < deadline, "responder stalled");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn slow_consultations_run_one_at_a_time_and_share_only_the_users_replies() {
        let dir = tempfile::tempdir().unwrap();
        let session = responding(
            &dir,
            r#"--sleep-ms 25 --write verdict.json --text '{"verdict":"answer","reply":"French."}'"#,
        );
        let mut worker = Worker::new(session, 2);
        worker.enqueue(&question("a")).unwrap();
        assert_eq!(worker.poll(|_| Ok(())).unwrap(), None);
        worker.enqueue(&group("b")).unwrap();
        assert_eq!(worker.pending(), ["a", "b"]);
        let first = wait_for(|| worker.poll(|_| Ok(())).unwrap());
        assert_eq!(first.id, "a");
        assert!(first.responder_ms >= 20);
        assert_eq!(first.reply.as_deref(), Some("French."));
        assert_eq!(worker.pending(), ["b"]);
        let second = wait_for(|| worker.poll(|_| Ok(())).unwrap());
        assert_eq!(second.id, "b");
        assert_eq!(second.reason, DecisionReason::ResponderAnswer);
        let capture = second.responder.unwrap().capture;
        assert_eq!(capture, "turn-2-request-2");
        let prompt =
            fs::read_to_string(dir.path().join("captures").join(capture).join("prompt.txt"))
                .unwrap();
        assert!(prompt.contains("1. Use Python.\n2. French."), "{prompt}");
        assert!(
            prompt.contains("Which tone?") && prompt.contains("- Formal"),
            "{prompt}"
        );
        assert!(!prompt.contains("Choose a tone."));
    }

    #[test]
    fn dropping_a_worker_stops_its_running_responder_and_discards_queued_work() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let session = responding(
            &dir,
            &format!(
                "--write-pid {} --sleep-ms 30000",
                shell_quote_arg(&pid.to_string_lossy())
            ),
        );
        let scratch = layout::responders_dir(&session.responder.as_ref().unwrap().iteration_dir);
        let mut worker = Worker::new(session, 1);
        worker.enqueue(&question("a")).unwrap();
        worker.enqueue(&question("b")).unwrap();
        assert_eq!(worker.poll(|_| Ok(())).unwrap(), None);
        wait_for(|| fs::read_to_string(&pid).ok()?.trim().parse::<u32>().ok());
        let start = Instant::now();
        drop(worker);
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(fs::read_dir(scratch).unwrap().next().is_none());
        assert!(!dir.path().join("captures/turn-1-request-2").exists());
    }
}
