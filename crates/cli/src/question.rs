//! Interactive clarification, not a permission grant. Only an authenticated
//! desktop client that declares question support receives this tool. Every
//! outstanding prompt belongs to exactly one server run and session.
use std::{
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use accordcode_domain::{Cancellation, ToolDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{sync::oneshot, time::Instant};

use crate::{platform::runner::EventHub, tools::ToolOutcome};

pub const NAME: &str = "ask_user";
const MAX_QUESTIONS: usize = 8;
const MAX_PROMPT: usize = 1200;
const MAX_LABEL: usize = 90;
const MAX_DETAIL: usize = 240;
const MAX_ANSWER: usize = 2000;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    label: String,
    #[serde(default)]
    description: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    question: String,
    options: Vec<Choice>,
}

fn valid_text(value: &str, max_chars: usize, multiline: bool) -> bool {
    !value.trim().is_empty()
        && value.len() <= max_chars.saturating_mul(4)
        && value.chars().count() <= max_chars
        && !value.chars().any(|c| {
            (c.is_control() && !(multiline && matches!(c, '\n' | '\t')))
                // Avoid invisible overrides and misleading direction changes in
                // the selectable button text (legitimate RTL letters are fine).
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200b}'..='\u{200f}' | '\u{feff}')
        })
}

impl Question {
    pub fn parse(input: &Value) -> Result<Self, &'static str> {
        let mut value: Self =
            serde_json::from_value(input.clone()).map_err(|_| "Invalid ask_user arguments")?;
        value.question = value.question.trim().to_owned();
        if !valid_text(&value.question, MAX_PROMPT, true) || !(2..=5).contains(&value.options.len())
        {
            return Err("Question needs 1–1200 characters and two to five selectable options");
        }
        let mut labels = std::collections::HashSet::new();
        for choice in &mut value.options {
            choice.label = choice.label.trim().to_owned();
            choice.description = choice.description.trim().to_owned();
            if !valid_text(&choice.label, MAX_LABEL, false)
                || (!choice.description.is_empty()
                    && !valid_text(&choice.description, MAX_DETAIL, true))
                || !labels.insert(choice.label.to_lowercase())
            {
                return Err(
                    "Options must have unique nonempty labels (90 characters), optional descriptions (240 characters), and no control characters",
                );
            }
        }
        Ok(value)
    }
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: NAME.into(),
        description: "Ask the local user only when a necessary decision is genuinely unresolved after inspecting available context, or when the user explicitly requests a choice. Do not reconfirm an unambiguous user request or ask whether to carry out an already requested exact edit/deletion; the actual tool permission dialog handles action approval. Use sensible defaults for reversible details. Present 2–5 distinct options; call alone and wait for the answer. Never request secrets or use a question to bypass action permissions. If the question expires or the user stops, the run stops without choosing for them.".into(),
        input_schema: json!({"type":"object","additionalProperties":false,"required":["question","options"],
            "properties":{"question":{"type":"string","minLength":1,"maxLength":MAX_PROMPT},
                "options":{"type":"array","minItems":2,"maxItems":5,"items":{"type":"object","additionalProperties":false,
                    "required":["label"],"properties":{"label":{"type":"string","minLength":1,"maxLength":MAX_LABEL},
                    "description":{"type":"string","maxLength":MAX_DETAIL}}}}}}),
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Answer {
    Option { index: usize, answer: String },
    Text { answer: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerInput {
    prompt_id: String,
    option_index: Option<usize>,
    text: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerError {
    Invalid,
    Closed,
}

struct Pending {
    id: String,
    call_id: String,
    question: Question,
    deadline: Instant,
    expires_at: u64,
    sender: oneshot::Sender<Answer>,
}

#[derive(Default)]
struct Inner {
    pending: Option<Pending>,
    count: usize,
}

pub struct QuestionChannel {
    session_id: String,
    prompt_id: String,
    cancel: Cancellation,
    done: Arc<AtomicBool>,
    hub: EventHub,
    timeout: Duration,
    inner: Mutex<Inner>,
}

impl QuestionChannel {
    pub fn new(
        session_id: String,
        prompt_id: String,
        cancel: Cancellation,
        done: Arc<AtomicBool>,
        hub: EventHub,
        timeout: Duration,
    ) -> Self {
        Self {
            session_id,
            prompt_id,
            cancel,
            done,
            hub,
            timeout,
            inner: Mutex::default(),
        }
    }

    fn emit(&self, value: Value) {
        self.hub.publish(value);
    }

    fn event(&self, p: &Pending) -> Value {
        json!({
            "type": "question_request",
            "owner_only": true,
            "session_id": self.session_id,
            "prompt_id": self.prompt_id,
            "request_id": p.id,
            "call_id": p.call_id,
            "question": p.question.question,
            "options": p.question.options,
            "expires_at": p.expires_at,
        })
    }

    fn resolved_event(&self, p: &Pending, status: &str) -> Value {
        json!({
            "type":"question_resolved",
            "owner_only":true,
            "session_id":self.session_id,
            "prompt_id":self.prompt_id,
            "request_id":p.id,
            "call_id":p.call_id,
            "status":status,
        })
    }

    fn resolved(&self, p: &Pending, status: &str) {
        self.emit(self.resolved_event(p, status));
    }

    pub fn snapshot(&self) -> Option<Value> {
        let inner = self.inner.lock().unwrap();
        if self.cancel.is_cancelled() || self.done.load(Ordering::Acquire) {
            return None;
        }
        inner
            .pending
            .as_ref()
            .filter(|p| Instant::now() < p.deadline && !p.sender.is_closed())
            .map(|p| self.event(p))
    }

    /// The caller must pass the authenticated session and active run; the
    /// token and session binding are enforced by the HTTP route before here.
    /// No permission decisions or tool configuration are ever altered.
    pub fn answer(&self, request_id: &str, input: Value) -> Result<(), AnswerError> {
        let input: AnswerInput = serde_json::from_value(input).map_err(|_| AnswerError::Invalid)?;
        if input.prompt_id != self.prompt_id {
            return Err(AnswerError::Closed);
        }
        let mut inner = self.inner.lock().unwrap();
        if self.cancel.is_cancelled() || self.done.load(Ordering::Acquire) {
            return Err(AnswerError::Closed);
        }
        let Some(p) = inner.pending.as_ref().filter(|p| p.id == request_id) else {
            return Err(AnswerError::Closed);
        };
        if Instant::now() >= p.deadline || p.sender.is_closed() {
            let status = if Instant::now() >= p.deadline {
                "expired"
            } else {
                "closed"
            };
            if let Some(p) = inner.pending.take() {
                self.cancel.cancel();
                self.resolved(&p, status);
            }
            return Err(AnswerError::Closed);
        }
        let answer = match (input.option_index, input.text) {
            (Some(index), None) => Answer::Option {
                index,
                answer: p
                    .question
                    .options
                    .get(index)
                    .ok_or(AnswerError::Invalid)?
                    .label
                    .clone(),
            },
            (None, Some(text)) if valid_text(text.trim(), MAX_ANSWER, true) => Answer::Text {
                answer: text.trim().to_owned(),
            },
            _ => return Err(AnswerError::Invalid),
        };
        let p = inner.pending.take().expect("checked while lock held");
        // Confirm delivery, not merely that the receiver appeared open. The
        // receiver uses this same lock as a short post-receive barrier, so its
        // tool_result and next model request cannot overtake the SSE resolution.
        let mut event = self.resolved_event(&p, "answered");
        let sent = p.sender.send(answer).is_ok();
        if !sent {
            event["status"] = json!("closed");
        }
        self.emit(event);
        if sent {
            Ok(())
        } else {
            Err(AnswerError::Closed)
        }
    }

    pub fn dismiss(&self, status: &str) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(p) = inner.pending.take() {
            self.resolved(&p, status);
        }
    }

    fn expire(&self, request_id: &str) {
        let mut inner = self.inner.lock().unwrap();
        if inner.pending.as_ref().is_some_and(|p| p.id == request_id) {
            self.cancel.cancel();
            if let Some(p) = inner.pending.take() {
                self.resolved(&p, "expired");
            }
        }
    }

    async fn ask(&self, call_id: &str, question: Question) -> ToolOutcome {
        let (id, deadline, mut receiver) = {
            let mut inner = self.inner.lock().unwrap();
            if self.cancel.is_cancelled() || self.done.load(Ordering::Acquire) {
                return ToolOutcome::error("Question cancelled before it was shown");
            }
            if inner.pending.is_some() {
                return ToolOutcome::error("Another question is still awaiting the user");
            }
            if inner.count >= MAX_QUESTIONS {
                self.cancel.cancel();
                return ToolOutcome::error(
                    "Question limit reached; generation stopped without choosing for the user",
                );
            }
            let id = format!("question-{}", crate::platform::runner::random_hex());
            let deadline = Instant::now() + self.timeout;
            let (sender, receiver) = oneshot::channel();
            let pending = Pending {
                id: id.clone(),
                call_id: call_id.to_owned(),
                question,
                deadline,
                expires_at: crate::session::unix_seconds().saturating_add(self.timeout.as_secs()),
                sender,
            };
            let event = self.event(&pending);
            inner.pending = Some(pending);
            inner.count += 1;
            self.emit(event);
            (id, deadline, receiver)
        };
        let reply = tokio::select! {
            biased;
            _ = wait_cancel(&self.cancel) => {
                self.dismiss("cancelled");
                return ToolOutcome::error("Question cancelled; no answer selected");
            },
            value = &mut receiver => value,
            _ = tokio::time::sleep_until(deadline) => {
                // If a valid answer was accepted before the deadline, taking
                // the pending slot and sending occur under the same lock.
                // Otherwise expire the ticket and stop the generation.
                self.expire(&id);
                receiver.await
            },
        };
        // Lock only after awaiting, then release immediately. The sender
        // has published the one terminal question event before releasing it.
        drop(self.inner.lock().unwrap());
        if self.cancel.is_cancelled() || self.done.load(Ordering::Acquire) {
            return ToolOutcome::error("Question cancelled or expired; no answer assumed");
        }
        match reply {
            Ok(answer) => ToolOutcome::ok(
                json!({
                    "status": "answered",
                    "response": answer,
                    "authorization": false,
                    "note": "The user answered a clarification, not a tool permission request."
                })
                .to_string(),
            ),
            Err(_) => {
                self.cancel.cancel();
                self.dismiss("closed");
                ToolOutcome::error(
                    "Question closed; generation stopped without choosing for the user",
                )
            }
        }
    }
}

async fn wait_cancel(cancellation: &Cancellation) {
    while !cancellation.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

tokio::task_local! {
    static ACTIVE: Arc<QuestionChannel>;
}

pub async fn with_channel<T>(
    channel: Option<Arc<QuestionChannel>>,
    future: impl Future<Output = T>,
) -> T {
    match channel {
        Some(channel) => ACTIVE.scope(channel, future).await,
        None => future.await,
    }
}

pub fn available() -> bool {
    ACTIVE.try_with(|_| ()).is_ok()
}

pub async fn perform(call_id: &str, input: &Value) -> ToolOutcome {
    let question = match Question::parse(input) {
        Ok(question) => question,
        Err(error) => return ToolOutcome::error(error),
    };
    let Ok(channel) = ACTIVE.try_with(Arc::clone) else {
        return ToolOutcome::error("Interactive questions are unavailable in this client");
    };
    channel.ask(call_id, question).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> Value {
        json!({"question":"Какой вариант?","options":[{"label":"A"},{"label":"Б","description":"Детали"}]})
    }

    fn channel(timeout: Duration) -> Arc<QuestionChannel> {
        Arc::new(QuestionChannel::new(
            "session-1".into(),
            "prompt-1".into(),
            Cancellation::default(),
            Arc::new(AtomicBool::new(false)),
            EventHub::default(),
            timeout,
        ))
    }

    async fn pending(channel: &QuestionChannel) -> Value {
        for _ in 0..100 {
            if let Some(p) = channel.snapshot() {
                return p;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        panic!("question did not arrive");
    }

    #[test]
    fn bounded_and_unique_question_fields() {
        assert!(Question::parse(&input()).is_ok());
        for v in [
            json!({"question":"q","options":[{"label":"A"},{"label":"a"}]}),
            json!({"question":"q","options":[{"label":"A"}]}),
            json!({"question":"q","options":[{"label":"A\u{001b}"},{"label":"B"}]}),
            json!({"question":"q","options":[{"label":"A\u{202e}"},{"label":"B"}]}),
            json!({"question":" ".repeat(1201),"options":[{"label":"A"},{"label":"B"}]}),
            json!({"question":"q","options":[{"label":"A","grant":true},{"label":"B"}]}),
        ] {
            assert!(Question::parse(&v).is_err());
        }
    }

    #[tokio::test]
    async fn exactly_one_answer_wrong_run_and_invalid_input_preserve_pending() {
        let channel = channel(Duration::from_secs(2));
        let c = channel.clone();
        let task =
            tokio::spawn(async move { with_channel(Some(c), perform("call-1", &input())).await });
        let p = pending(&channel).await;
        let id = p["request_id"].as_str().unwrap();
        assert_eq!(p["session_id"], "session-1");
        assert!(!task.is_finished());
        assert_eq!(
            channel.answer(id, json!({"prompt_id":"wrong","option_index":0})),
            Err(AnswerError::Closed)
        );
        assert_eq!(
            channel.answer(id, json!({"prompt_id":"prompt-1","option_index":9})),
            Err(AnswerError::Invalid)
        );
        assert_eq!(
            channel.answer(
                id,
                json!({"prompt_id":"prompt-1","option_index":0,"text":"both"})
            ),
            Err(AnswerError::Invalid)
        );
        assert!(!task.is_finished());
        assert_eq!(
            channel.answer(id, json!({"prompt_id":"prompt-1","option_index":1})),
            Ok(())
        );
        assert_eq!(
            channel.answer(id, json!({"prompt_id":"prompt-1","option_index":0})),
            Err(AnswerError::Closed)
        );
        let result = task.await.unwrap();
        assert!(!result.is_error);
        let value: Value = serde_json::from_str(&result.output).unwrap();
        assert_eq!(value["response"]["answer"], "Б");
        assert_eq!(value["authorization"], false);
        assert!(channel.snapshot().is_none());
    }

    #[tokio::test]
    async fn free_text_and_cancel_have_no_implicit_choice() {
        let channel = channel(Duration::from_secs(2));
        let c = channel.clone();
        let task =
            tokio::spawn(async move { with_channel(Some(c), perform("call-1", &input())).await });
        let p = pending(&channel).await;
        let id = p["request_id"].as_str().unwrap();
        assert_eq!(
            channel.answer(
                id,
                json!({"prompt_id":"prompt-1","text":"  Свой вариант  "})
            ),
            Ok(())
        );
        assert!(task.await.unwrap().output.contains("Свой вариант"));
        let c = channel.clone();
        let task =
            tokio::spawn(async move { with_channel(Some(c), perform("call-2", &input())).await });
        let p = pending(&channel).await;
        let id = p["request_id"].as_str().unwrap();
        channel.cancel.cancel();
        channel.dismiss("cancelled");
        assert_eq!(
            channel.answer(id, json!({"prompt_id":"prompt-1","option_index":1})),
            Err(AnswerError::Closed)
        );
        assert!(task.await.unwrap().is_error);
    }

    #[tokio::test]
    async fn two_simultaneous_answers_can_only_consume_one_ticket() {
        let channel = channel(Duration::from_secs(2));
        let c = channel.clone();
        let task =
            tokio::spawn(async move { with_channel(Some(c), perform("call-1", &input())).await });
        let p = pending(&channel).await;
        let id = p["request_id"].as_str().unwrap().to_owned();
        let gate = Arc::new(std::sync::Barrier::new(3));
        let attempts = (0..2)
            .map(|index| {
                let channel = channel.clone();
                let id = id.clone();
                let gate = gate.clone();
                std::thread::spawn(move || {
                    gate.wait();
                    channel.answer(&id, json!({"prompt_id":"prompt-1","option_index":index}))
                })
            })
            .collect::<Vec<_>>();
        gate.wait();
        let accepted = attempts
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(accepted.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(
            accepted
                .iter()
                .filter(|r| **r == Err(AnswerError::Closed))
                .count(),
            1
        );
        let result = task.await.unwrap();
        assert!(!result.is_error);
        let events = channel.hub.since(0);
        assert_eq!(
            events
                .iter()
                .filter(
                    |e| e.value["type"] == "question_resolved" && e.value["status"] == "answered"
                )
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn expires_and_stops_run() {
        let channel = channel(Duration::from_millis(40));
        let c = channel.clone();
        let result = with_channel(Some(c), perform("call-1", &input())).await;
        assert!(result.is_error);
        assert!(channel.cancel.is_cancelled());
        assert!(channel.snapshot().is_none());
    }
}
