use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use accordcode_domain::{
    AccordError, ContentBlock, ErrorKind, Message, MessageRole, Result, Usage,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tools::TodoItem;

const MAX_SESSION_BYTES: u64 = 32 * 1024 * 1024;
const SESSION_DELETE_MARKER: &[u8] = b"accordcode-session-delete-v1\n";
const SNAPSHOT_MAX_FILES: usize = 500;
const SNAPSHOT_MAX_FILE_BYTES: u64 = 256 * 1024;
const SNAPSHOT_SKIP: [&str; 8] = [
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    ".idea",
    ".cache",
    "dist",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CouncilToolTrace {
    pub id: String,
    pub name: String,
    pub description: String,
    pub output: String,
    pub is_error: bool,
}

pub fn truncate_trace_output(text: &str) -> String {
    const LIMIT: usize = 4000;
    if text.len() <= LIMIT {
        return text.to_owned();
    }
    let end = text
        .char_indices()
        .take_while(|(index, _)| *index <= LIMIT)
        .last()
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    format!("{}… [truncated]", &text[..end])
}

/// Timing is observed on the server, not reconstructed from SSE arrival/replay.
#[derive(Default)]
pub(crate) struct StreamRate {
    first: Option<Instant>,
    last: Option<Instant>,
    after_first_chars: u64,
}
impl StreamRate {
    pub(crate) fn observe(&mut self, delta: &str, at: Instant) {
        if delta.is_empty() {
            return;
        }
        if self.first.is_none() {
            self.first = Some(at);
        } else {
            self.after_first_chars = self
                .after_first_chars
                .saturating_add(delta.chars().count() as u64);
        }
        self.last = Some(at);
    }

    pub(crate) fn elapsed_seconds(&self) -> Option<f64> {
        let duration = self.last?.checked_duration_since(self.first?)?;
        // A single chunk or a burst in one scheduler tick is not a usable measurement.
        (duration.as_millis() >= 100).then_some(duration.as_secs_f64())
    }

    pub(crate) fn chars_per_second(&self) -> Option<f64> {
        Some(self.after_first_chars as f64 / self.elapsed_seconds()?)
    }
}

/// The normalized usage count is total provider output (potentially includes
/// reasoning and tool arguments); don't report a text-only rate when it cannot
/// be separated. Never infer tokens from characters.
pub(crate) fn text_output_rate(
    usage: &Usage,
    reported: bool,
    had_reasoning: bool,
    had_tools: bool,
    stream: &StreamRate,
) -> Option<f64> {
    if !reported || had_tools || (had_reasoning && usage.reasoning_tokens.is_none()) {
        return None;
    }
    let tokens = usage
        .output_tokens
        .checked_sub(usage.reasoning_tokens.unwrap_or(0))?;
    if tokens == 0 {
        return None;
    }
    Some(tokens as f64 / stream.elapsed_seconds()?)
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ResponseMetrics {
    pub ttft_ms: u64,
    pub decode_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tps: f64,
    pub model: String,
    #[serde(default)]
    pub connection_id: Option<String>,
    pub role: String,
    pub cost_usd: Option<f64>,
    pub estimated: bool,
    #[serde(default)]
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    /// Provider-reported subset of output tokens, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    /// Observed request-to-first-generated-event latency, absent for older or empty responses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_ttft_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_tokens_per_second: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_chars_per_second: Option<f64>,
    /// Provenance boundary: older records may contain synthetic timing/cost.
    #[serde(default)]
    pub measurements_v1: bool,
    /// Measured entire request duration, including time to first generated event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_elapsed_ms: Option<u64>,
    /// Exact byte length of serialized normalized request, NOT provider wire bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_input_bytes: Option<u64>,
    /// Exact Unicode scalar count of streamed assistant text (not reasoning or tools).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_output_chars: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_chars_per_second: Option<f64>,
    /// Mathematical cost based on configured price and reported usage; never billing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calculated_cost_usd: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum SessionEvent {
    SessionStart {
        cwd: String,
        connection_id: String,
        model: String,
        timestamp: u64,
    },
    UserMessage {
        turn: u64,
        text: String,
        timestamp: u64,
    },
    AssistantMessage {
        turn: u64,
        message: Message,
        reasoning: Option<String>,
        interrupted: bool,
    },
    ToolCall {
        turn: u64,
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        turn: u64,
        id: String,
        name: String,
        output: String,
        is_error: bool,
        diff: Option<String>,
        #[serde(default)]
        duration_ms: Option<u64>,
    },
    Todo {
        turn: u64,
        todos: Vec<TodoItem>,
    },
    UsageRecord {
        turn: u64,
        metrics: ResponseMetrics,
    },
    CouncilPhase {
        turn: u64,
        role: String,
        model: String,
        phase: String,
        status: String,
        text: String,
        budget_spent: u64,
        #[serde(default)]
        reasoning: String,
        #[serde(default)]
        tools: Vec<CouncilToolTrace>,
        #[serde(default)]
        metrics: Option<ResponseMetrics>,
    },
    Interrupted {
        turn: u64,
        partial: String,
    },
    Compaction {
        turn: u64,
        summary: String,
        messages: Vec<Message>,
        todos: Vec<TodoItem>,
    },
    Rewind {
        turn: u64,
        code: bool,
        dialog: bool,
    },
}

#[derive(Clone, Debug)]
pub struct TranscriptEntry {
    pub turn: u64,
    pub kind: TranscriptKind,
}

#[derive(Clone, Debug)]
pub enum TranscriptKind {
    User(String),
    Assistant {
        text: String,
        reasoning: Option<String>,
        tool_calls: Vec<(String, String, Value)>,
        interrupted: bool,
        metrics: Option<ResponseMetrics>,
    },
    ToolResult {
        id: String,
        name: String,
        output: String,
        is_error: bool,
        diff: Option<String>,
        duration_ms: Option<u64>,
    },
    Council {
        role: String,
        phase: String,
        status: String,
        text: String,
        reasoning: String,
        tools: Vec<CouncilToolTrace>,
        metrics: Option<ResponseMetrics>,
    },
    Notice(String),
}

#[derive(Clone, Debug, Default)]
pub struct TurnCheckpoint {
    pub turn: u64,
    pub user_text: String,
    pub timestamp: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SessionState {
    pub id: String,
    pub cwd: String,
    pub created_at: u64,
    pub connection_id: String,
    pub model: String,
    pub history: Vec<Message>,
    pub transcript: Vec<TranscriptEntry>,
    pub todos: Vec<TodoItem>,
    pub metrics: Vec<ResponseMetrics>,
    context_metric: Option<ResponseMetrics>,
    context_snapshots: BTreeMap<u64, Option<ResponseMetrics>>,
    pub turn: u64,
    pub checkpoints: Vec<TurnCheckpoint>,
    pub events: Vec<SessionEvent>,
    history_snapshots: BTreeMap<u64, Vec<Message>>,
    transcript_snapshots: BTreeMap<u64, Vec<TranscriptEntry>>,
    metric_snapshots: BTreeMap<u64, Vec<ResponseMetrics>>,
    todo_snapshots: BTreeMap<u64, Vec<TodoItem>>,
    turn_metrics: BTreeMap<u64, ResponseMetrics>,
    council_turns: BTreeSet<u64>,
    council_accum: BTreeMap<u64, CouncilPhaseAccumulator>,
}

#[derive(Clone, Debug, Default)]
struct CouncilPhaseAccumulator {
    text: String,
    reasoning: String,
    tools: Vec<CouncilToolTrace>,
}

impl SessionState {
    pub fn latest_assistant_text(&self) -> Option<&str> {
        self.transcript
            .iter()
            .rev()
            .find_map(|entry| match &entry.kind {
                TranscriptKind::Assistant { text, .. } if !text.trim().is_empty() => {
                    Some(text.as_str())
                }
                _ => None,
            })
    }

    pub fn reported_context_metric(
        &self,
        connection_id: &str,
        model: &str,
    ) -> Option<&ResponseMetrics> {
        self.context_metric.as_ref().filter(|metric| {
            !metric.estimated
                && metric.model == model
                && metric.connection_id.as_deref() == Some(connection_id)
        })
    }

    /// Provider-reported usage only; estimated metrics are not exact counts.
    pub fn reported_context_usage(&self, connection_id: &str, model: &str) -> Option<u64> {
        self.context_usage(connection_id, model)
            .and_then(|(tokens, estimated)| (!estimated).then_some(tokens))
    }

    /// Usage of the latest ordinary chat request, if it used the selected model.
    pub fn context_usage(&self, connection_id: &str, model: &str) -> Option<(u64, bool)> {
        self.context_metric
            .as_ref()
            .filter(|metric| {
                metric.model == model && metric.connection_id.as_deref() == Some(connection_id)
            })
            .map(|metric| {
                (
                    metric.input_tokens.saturating_add(metric.output_tokens),
                    metric.estimated,
                )
            })
    }
    /// Display fallback for an idle/new session and after history changes.
    /// Provider metrics remain authoritative when available and scoped to the
    /// selected model. The fallback includes tool schema overhead and history;
    /// runtime instructions and attachment encodings can change the next request.
    #[cfg(test)]
    pub fn display_context_usage(&self, connection_id: &str, model: &str) -> (u64, bool) {
        self.context_usage(connection_id, model).unwrap_or_else(|| {
            static SCHEMAS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
            let overhead = *SCHEMAS.get_or_init(|| {
                (serde_json::to_string(&crate::tools::definitions())
                    .unwrap_or_default()
                    .len() as u64)
                    .div_ceil(4)
            });
            (
                crate::config::estimate_tokens(&self.history, None).saturating_add(overhead),
                true,
            )
        })
    }

    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            ..Default::default()
        }
    }

    pub fn apply(&mut self, event: &SessionEvent) {
        self.events.push(event.clone());
        match event {
            SessionEvent::SessionStart {
                cwd,
                connection_id,
                model,
                timestamp,
            } => {
                self.cwd = cwd.clone();
                self.connection_id = connection_id.clone();
                self.model = model.clone();
                self.created_at = *timestamp;
            }
            SessionEvent::UserMessage {
                turn,
                text,
                timestamp,
            } => {
                self.turn = self.turn.max(*turn);
                self.history_snapshots.insert(*turn, self.history.clone());
                self.transcript_snapshots
                    .insert(*turn, self.transcript.clone());
                self.metric_snapshots.insert(*turn, self.metrics.clone());
                self.context_snapshots
                    .insert(*turn, self.context_metric.clone());
                self.context_metric = None;
                self.todo_snapshots.insert(*turn, self.todos.clone());
                self.turn_metrics.remove(turn);
                self.checkpoints.push(TurnCheckpoint {
                    turn: *turn,
                    user_text: text.clone(),
                    timestamp: *timestamp,
                });
                self.history.push(Message {
                    role: MessageRole::User,
                    content: vec![ContentBlock::Text { text: text.clone() }],
                });
                self.transcript.push(TranscriptEntry {
                    turn: *turn,
                    kind: TranscriptKind::User(text.clone()),
                });
            }
            SessionEvent::AssistantMessage {
                turn,
                message,
                reasoning,
                interrupted,
            } => {
                self.turn = self.turn.max(*turn);
                if self.council_turns.contains(turn) {
                    let mut message_text = String::new();
                    for block in &message.content {
                        if let ContentBlock::Text { text } = block {
                            message_text.push_str(text);
                        }
                    }
                    let accumulator = self.council_accum.entry(*turn).or_default();
                    if let Some(reasoning) =
                        reasoning.as_ref().filter(|value| !value.trim().is_empty())
                    {
                        if !accumulator.reasoning.is_empty() {
                            accumulator.reasoning.push_str("\n\n");
                        }
                        accumulator.reasoning.push_str(reasoning);
                    }
                    if !message_text.trim().is_empty() {
                        accumulator.text = message_text;
                    }
                    return;
                }
                let mut text = String::new();
                let mut tools = Vec::new();
                for block in &message.content {
                    match block {
                        ContentBlock::Text { text: part } => text.push_str(part),
                        ContentBlock::ToolUse { id, name, input } => {
                            tools.push((id.clone(), name.clone(), input.clone()))
                        }
                        _ => {}
                    }
                }
                let metrics = self.turn_metrics.get(turn).cloned();
                self.history.push(message.clone());
                self.transcript.push(TranscriptEntry {
                    turn: *turn,
                    kind: TranscriptKind::Assistant {
                        text,
                        reasoning: reasoning.clone(),
                        tool_calls: tools,
                        interrupted: *interrupted,
                        metrics,
                    },
                });
            }
            SessionEvent::ToolCall {
                turn,
                id,
                name,
                input,
            } => {
                self.turn = self.turn.max(*turn);
                if self.council_turns.contains(turn) {
                    let accumulator = self.council_accum.entry(*turn).or_default();
                    accumulator.tools.push(CouncilToolTrace {
                        id: id.clone(),
                        name: name.clone(),
                        description: crate::tools::description_for(name, input),
                        output: String::new(),
                        is_error: false,
                    });
                    return;
                }
                if let Some(entry) = self.transcript.iter_mut().rev().find(|entry| {
                    entry.turn == *turn && matches!(&entry.kind, TranscriptKind::Assistant { .. })
                }) {
                    if let TranscriptKind::Assistant { tool_calls, .. } = &mut entry.kind
                        && !tool_calls.iter().any(|(call_id, _, _)| call_id == id)
                    {
                        tool_calls.push((id.clone(), name.clone(), input.clone()));
                    }
                } else {
                    self.transcript.push(TranscriptEntry {
                        turn: *turn,
                        kind: TranscriptKind::Assistant {
                            text: String::new(),
                            reasoning: None,
                            tool_calls: vec![(id.clone(), name.clone(), input.clone())],
                            interrupted: false,
                            metrics: None,
                        },
                    });
                }
            }
            SessionEvent::ToolResult {
                turn,
                id,
                name,
                output,
                is_error,
                diff,
                duration_ms,
            } => {
                self.turn = self.turn.max(*turn);
                self.context_metric = None;
                if self.council_turns.contains(turn) {
                    let accumulator = self.council_accum.entry(*turn).or_default();
                    if let Some(entry) = accumulator
                        .tools
                        .iter_mut()
                        .rev()
                        .find(|entry| entry.id == *id)
                    {
                        entry.output = truncate_trace_output(output);
                        entry.is_error = *is_error;
                    }
                    return;
                }
                self.history.push(Message {
                    role: MessageRole::User,
                    content: vec![ContentBlock::ToolResult {
                        tool_use_id: id.clone(),
                        content: output.clone(),
                        is_error: *is_error,
                    }],
                });
                self.transcript.push(TranscriptEntry {
                    turn: *turn,
                    kind: TranscriptKind::ToolResult {
                        id: id.clone(),
                        name: name.clone(),
                        output: output.clone(),
                        is_error: *is_error,
                        diff: diff.clone(),
                        duration_ms: *duration_ms,
                    },
                });
            }
            SessionEvent::Todo { todos, .. } => self.todos = todos.clone(),
            SessionEvent::UsageRecord { turn, metrics } => {
                self.metrics.push(metrics.clone());
                if metrics.role == "assistant" && !self.council_turns.contains(turn) {
                    self.context_metric = Some(metrics.clone());
                }
                self.turn_metrics.insert(*turn, metrics.clone());
            }
            SessionEvent::CouncilPhase {
                turn,
                role,
                phase,
                status,
                text,
                reasoning,
                tools,
                metrics,
                ..
            } => {
                self.turn = self.turn.max(*turn);
                self.council_turns.insert(*turn);
                if status == "running" {
                    self.council_accum
                        .insert(*turn, CouncilPhaseAccumulator::default());
                    return;
                }
                let accumulator = self.council_accum.remove(turn).unwrap_or_default();
                let reasoning_text = if !reasoning.trim().is_empty() {
                    reasoning.clone()
                } else {
                    accumulator.reasoning
                };
                let tool_trace = if !tools.is_empty() {
                    tools.clone()
                } else {
                    accumulator.tools
                };
                let display_text = if !accumulator.text.trim().is_empty() {
                    accumulator.text
                } else {
                    text.clone()
                };
                self.transcript.push(TranscriptEntry {
                    turn: *turn,
                    kind: TranscriptKind::Council {
                        role: role.clone(),
                        phase: phase.clone(),
                        status: status.clone(),
                        text: display_text,
                        reasoning: reasoning_text,
                        tools: tool_trace,
                        metrics: metrics.clone(),
                    },
                });
            }
            SessionEvent::Interrupted { turn, partial } => {
                self.turn = self.turn.max(*turn);
                if self.council_turns.contains(turn) {
                    return;
                }
                self.transcript.push(TranscriptEntry {
                    turn: *turn,
                    kind: TranscriptKind::Notice(format!(
                        "response interrupted after {} chars",
                        partial.chars().count()
                    )),
                });
            }
            SessionEvent::Compaction {
                turn,
                summary,
                messages,
                todos,
            } => {
                self.turn = self.turn.max(*turn);
                self.context_metric = None;
                self.history = messages.clone();
                self.todos = todos.clone();
                self.transcript.push(TranscriptEntry {
                    turn: *turn,
                    kind: TranscriptKind::Notice(format!(
                        "compacted history: {} chars summary",
                        summary.chars().count()
                    )),
                });
            }
            SessionEvent::Rewind { turn, dialog, .. } => {
                if *dialog {
                    if let Some(history) = self.history_snapshots.get(turn).cloned() {
                        self.history = history;
                    }
                    if let Some(transcript) = self.transcript_snapshots.get(turn).cloned() {
                        self.transcript = transcript;
                    }
                    if let Some(metrics) = self.metric_snapshots.get(turn).cloned() {
                        self.metrics = metrics;
                    }
                    if let Some(metric) = self.context_snapshots.get(turn).cloned() {
                        self.context_metric = metric;
                    }
                    if let Some(todos) = self.todo_snapshots.get(turn).cloned() {
                        self.todos = todos;
                    }
                    let target_turn = *turn;
                    self.checkpoints.retain(|point| point.turn < target_turn);
                    self.council_turns.retain(|turn| *turn < target_turn);
                    self.council_accum.retain(|turn, _| *turn < target_turn);
                    self.turn = self.checkpoints.last().map_or(0, |point| point.turn);
                }
            }
        }
    }
}

impl ResponseMetrics {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ttft_ms: u64,
        decode_ms: u64,
        input_tokens: u64,
        output_tokens: u64,
        tps: f64,
        model: String,
        role: String,
        cost_usd: Option<f64>,
        estimated: bool,
    ) -> Self {
        Self {
            ttft_ms,
            decode_ms,
            input_tokens,
            output_tokens,
            tps,
            model,
            connection_id: None,
            role,
            cost_usd,
            estimated,
            cached_input_tokens: 0,
            reasoning_tokens: None,
            cache_write_tokens: 0,
            observed_ttft_ms: None,
            text_tokens_per_second: None,
            reasoning_chars_per_second: None,
            measurements_v1: false,
            request_elapsed_ms: None,
            local_input_bytes: None,
            local_output_chars: None,
            local_chars_per_second: None,
            calculated_cost_usd: None,
        }
    }

    pub fn exact_input_tokens(&self) -> Option<u64> {
        (!self.estimated).then_some(self.input_tokens)
    }
    pub fn exact_output_tokens(&self) -> Option<u64> {
        (!self.estimated).then_some(self.output_tokens)
    }
    pub fn exact_cached_input_tokens(&self) -> Option<u64> {
        (!self.estimated && self.cached_input_tokens > 0).then_some(self.cached_input_tokens)
    }
    pub fn exact_cache_write_tokens(&self) -> Option<u64> {
        (!self.estimated && self.cache_write_tokens > 0).then_some(self.cache_write_tokens)
    }
    pub fn exact_reasoning_tokens(&self) -> Option<u64> {
        (!self.estimated).then_some(self.reasoning_tokens).flatten()
    }
    pub fn exact_ttft_ms(&self) -> Option<u64> {
        self.measurements_v1
            .then_some(self.observed_ttft_ms)
            .flatten()
    }
    pub fn exact_tps(&self) -> Option<f64> {
        (self.measurements_v1
            && !self.estimated
            && self.request_elapsed_ms.is_some_and(|ms| ms >= 100)
            && self.tps.is_finite()
            && self.tps > 0.0
            && self.output_tokens > 0)
            .then_some(self.tps)
    }
    pub fn exact_text_rate(&self) -> Option<f64> {
        (self.measurements_v1 && !self.estimated)
            .then_some(self.text_tokens_per_second)
            .flatten()
            .filter(|v| v.is_finite() && *v > 0.0)
    }
    pub fn calculated_cost(&self) -> Option<f64> {
        (self.measurements_v1 && !self.estimated)
            .then_some(self.calculated_cost_usd)
            .flatten()
            .filter(|v| v.is_finite() && *v >= 0.0)
    }
    /// Boundary for all UI/IPC representations. The on-disk serde format
    /// intentionally keeps private safety estimates for compatibility.
    pub fn public_json(&self) -> Value {
        serde_json::json!({
            "model":self.model, "connection_id":self.connection_id, "role":self.role,
            "input_tokens":self.exact_input_tokens(), "output_tokens":self.exact_output_tokens(),
            "cached_input_tokens":self.exact_cached_input_tokens(), "cache_write_tokens":self.exact_cache_write_tokens(),
            "reasoning_tokens":self.exact_reasoning_tokens(),
            "cost_usd":null, "calculated_cost_usd":self.calculated_cost(),
            "ttft_ms":self.exact_ttft_ms(), "observed_ttft_ms":self.exact_ttft_ms(),
            "decode_ms":(self.measurements_v1 && self.decode_ms >= 100).then_some(self.decode_ms),
            "request_elapsed_ms":self.measurements_v1.then_some(self.request_elapsed_ms).flatten(),
            "tps":self.exact_tps(), "text_tokens_per_second":self.exact_text_rate(),
            "reasoning_chars_per_second":self.measurements_v1.then_some(self.reasoning_chars_per_second).flatten().filter(|v|v.is_finite()&&*v>0.0),
            "local_input_bytes":self.measurements_v1.then_some(self.local_input_bytes).flatten(),
            "local_output_chars":self.measurements_v1.then_some(self.local_output_chars).flatten(),
            "local_chars_per_second":self.measurements_v1.then_some(self.local_chars_per_second).flatten().filter(|v|v.is_finite()&&*v>0.0),
            "usage_reported":!self.estimated, "estimated":false
        })
    }

    pub fn tps_text(&self) -> String {
        let mut parts = Vec::new();
        if let Some(rate) = self.exact_text_rate() {
            parts.push(format!("{rate:.1} text tok/s"));
        } else if let Some(rate) = self.exact_tps() {
            parts.push(format!("{rate:.1} output tok/s (request avg)"));
        } else if let Some(rate) = self
            .measurements_v1
            .then_some(self.local_chars_per_second)
            .flatten()
            .filter(|v| v.is_finite() && *v > 0.0)
        {
            parts.push(format!("{rate:.1} chars/s"));
        }
        if let Some(ttft) = self.exact_ttft_ms() {
            parts.push(format!("TTFT {:.1}s", ttft as f64 / 1000.0));
        }
        if parts.is_empty() {
            "Metrics unavailable".into()
        } else {
            parts.join(" · ")
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CostSummary {
    pub total_usd: f64,
    pub known: bool,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub cache_write_tokens: u64,
}

pub fn metric_cost(
    metric: &ResponseMetrics,
    prices: Option<&BTreeMap<String, crate::config::Price>>,
) -> Option<f64> {
    if let Some(cost) = metric.cost_usd {
        return Some(cost);
    }
    let price = prices
        .and_then(|prices| crate::pricing::resolve_price(prices, "", &metric.model))
        .or_else(|| crate::pricing::builtin_price(&metric.model))?;
    let usage = Usage {
        input_tokens: metric.input_tokens,
        output_tokens: metric.output_tokens,
        cached_input_tokens: metric.cached_input_tokens,
        reasoning_tokens: metric.reasoning_tokens,
        cache_write_tokens: metric.cache_write_tokens,
    };
    usage_cost(&usage, Some(&price))
}

pub fn summarize_costs_with(
    metrics: &[ResponseMetrics],
    prices: Option<&BTreeMap<String, crate::config::Price>>,
) -> CostSummary {
    let mut summary = CostSummary {
        known: true,
        ..CostSummary::default()
    };
    for metric in metrics {
        summary.input_tokens = summary.input_tokens.saturating_add(metric.input_tokens);
        summary.output_tokens = summary.output_tokens.saturating_add(metric.output_tokens);
        summary.cached_input_tokens = summary
            .cached_input_tokens
            .saturating_add(metric.cached_input_tokens);
        summary.cache_write_tokens = summary
            .cache_write_tokens
            .saturating_add(metric.cache_write_tokens);
        match metric_cost(metric, prices) {
            Some(cost) => summary.total_usd += cost,
            None => summary.known = false,
        }
    }
    summary
}

pub fn summarize_costs(metrics: &[ResponseMetrics]) -> CostSummary {
    summarize_costs_with(metrics, None)
}

pub fn human_tokens(tokens: u64) -> String {
    fn compact(value: f64, suffix: &str) -> String {
        let rounded = (value * 10.0).round() / 10.0;
        if (rounded - rounded.round()).abs() < 0.05 {
            format!("{}{suffix}", rounded.round() as u64)
        } else {
            format!("{rounded:.1}{suffix}")
        }
    }
    if tokens < 1_000 {
        tokens.to_string()
    } else if tokens < 999_500 {
        compact(tokens as f64 / 1_000.0, "k")
    } else if tokens < 999_500_000 {
        compact(tokens as f64 / 1_000_000.0, "M")
    } else {
        compact(tokens as f64 / 1_000_000_000.0, "B")
    }
}

pub fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

pub fn validate_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 128
        || id.starts_with('-')
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(AccordError::invalid(
            "Invalid session ID (use 1–128 letters, digits, underscores or internal hyphens)",
        ));
    }
    Ok(())
}

pub fn new_session_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    format!("ses-{nanos:x}-{:x}", std::process::id())
}

fn storage_error(message: &'static str) -> AccordError {
    AccordError {
        kind: ErrorKind::Storage,
        message: message.to_owned(),
    }
}

fn private_dir(path: &Path) -> Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|_| storage_error("Cannot create private sessions directory"))?;
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| storage_error("Cannot inspect sessions directory"))?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(storage_error("Sessions directory must be private (0700)"));
    }
    Ok(())
}

pub(crate) const UNKNOWN_RESULT: &str = "Interrupted. Outcome unknown. Do not retry this operation. Inspect current state and ask the user before further changes.";

// Repair only the normalized view. Never synthesize a success or re-run a
// call from the log. Scope IDs to one assistant batch (providers reuse IDs).
pub(crate) fn close_incomplete_calls(history: &mut Vec<Message>) {
    let mut pending = Vec::<String>::new();
    let mut repaired = Vec::with_capacity(history.len());
    fn close(pending: &mut Vec<String>, repaired: &mut Vec<Message>) {
        for tool_use_id in pending.drain(..) {
            repaired.push(Message {
                role: MessageRole::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id,
                    is_error: true,
                    content: UNKNOWN_RESULT.into(),
                }],
            });
        }
    }
    for message in history.drain(..) {
        if !message
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolResult { .. }))
        {
            close(&mut pending, &mut repaired);
        }
        for block in &message.content {
            match block {
                ContentBlock::ToolUse { id, .. } => pending.push(id.clone()),
                ContentBlock::ToolResult { tool_use_id, .. } => {
                    pending.retain(|id| id != tool_use_id)
                }
                _ => {}
            }
        }
        repaired.push(message);
    }
    close(&mut pending, &mut repaired);
    *history = repaired;
}

#[derive(Clone)]
pub struct SessionStore {
    directory: PathBuf,
}

#[derive(Default, Serialize, Deserialize)]
struct SessionPreferences {
    #[serde(default)]
    archived: bool,
    title: Option<String>,
    pinned: bool,
}

impl SessionStore {
    fn preferences_path(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || !self.path_for(id).is_file()
        {
            return Err(storage_error("Invalid session ID"));
        }
        Ok(self.directory.join(format!("{id}.meta.json")))
    }

    fn preferences(&self, id: &str) -> Result<SessionPreferences> {
        let path = self.preferences_path(id)?;
        match fs::read(path) {
            Ok(data) => {
                serde_json::from_slice(&data).map_err(|_| storage_error("Invalid session metadata"))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(SessionPreferences::default())
            }
            Err(_) => Err(storage_error("Cannot read session metadata")),
        }
    }

    pub fn update_preferences(
        &self,
        id: &str,
        title: Option<Option<String>>,
        pinned: Option<bool>,
    ) -> Result<()> {
        self.patch_preferences(id, title, pinned, None)
    }

    pub fn patch_preferences(
        &self,
        id: &str,
        title: Option<Option<String>>,
        pinned: Option<bool>,
        archived: Option<bool>,
    ) -> Result<()> {
        let _session = self.open_existing(id)?;
        let mut prefs = self.preferences(id)?;
        if let Some(title) = title {
            prefs.title = title;
        }
        if let Some(pinned) = pinned {
            prefs.pinned = pinned;
        }
        if let Some(archived) = archived {
            prefs.archived = archived;
        }
        self.save_preferences(id, &prefs)?;
        if archived == Some(true) {
            crate::tools::cancel_session_terminals(id);
        }
        Ok(())
    }

    fn save_preferences(&self, id: &str, prefs: &SessionPreferences) -> Result<()> {
        let path = self.preferences_path(id)?;
        let bytes = serde_json::to_vec(prefs)
            .map_err(|_| storage_error("Cannot serialize session metadata"))?;
        let temporary = self.directory.join(format!(
            ".{id}.meta.{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|_| storage_error("Cannot create session metadata"))?;
        let result = file
            .write_all(&bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temporary, &path));
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result.map_err(|_| storage_error("Cannot save session metadata"))
    }
    pub fn open(storage: &Path) -> Result<Self> {
        let directory = storage.join("sessions");
        private_dir(&directory)?;
        Ok(Self { directory })
    }

    fn path_for(&self, id: &str) -> PathBuf {
        self.directory.join(format!("{id}.jsonl"))
    }

    fn snapshot_dir(&self, id: &str) -> PathBuf {
        self.directory.join(format!("{id}.snaps"))
    }

    fn deletion_marker_path(&self, id: &str) -> PathBuf {
        self.directory.join(format!("{id}.delete"))
    }

    fn deletion_marker(&self, id: &str) -> Result<bool> {
        let path = self.deletion_marker_path(id);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => {
                let bytes = fs::read(&path)
                    .map_err(|_| storage_error("Cannot read session deletion marker"))?;
                if bytes.as_slice() != SESSION_DELETE_MARKER {
                    return Err(storage_error("Unexpected session deletion marker"));
                }
                Ok(true)
            }
            Ok(_) => Err(storage_error("Unexpected session deletion marker")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(storage_error("Cannot inspect session deletion marker")),
        }
    }

    fn ensure_not_deleting(&self, id: &str) -> Result<()> {
        if self.deletion_marker(id)? {
            Err(storage_error("Session deletion is pending; retry delete"))
        } else {
            Ok(())
        }
    }

    fn write_deletion_marker(&self, id: &str) -> Result<()> {
        let path = self.deletion_marker_path(id);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(mut file) => {
                let result = file
                    .write_all(SESSION_DELETE_MARKER)
                    .and_then(|()| file.sync_all());
                if result.is_err() {
                    let _ = fs::remove_file(&path);
                    return Err(storage_error("Cannot write session deletion marker"));
                }
                Ok(())
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                self.deletion_marker(id).map(|_| ())
            }
            Err(_) => Err(storage_error("Cannot create session deletion marker")),
        }
    }

    pub fn create(
        &self,
        id: &str,
        cwd: &str,
        connection_id: &str,
        model: &str,
    ) -> Result<SessionLog> {
        validate_id(id)?;
        self.ensure_not_deleting(id)?;
        let path = self.path_for(id);
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .append(true)
            .mode(0o600)
            .open(&path)
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::AlreadyExists => AccordError::invalid(
                    "Session ID already exists. Use --resume <id> to reopen it",
                ),
                _ => storage_error("Cannot create session file"),
            })?;
        file.try_lock_shared()
            .map_err(|_| storage_error("Cannot lock new session"))?;
        let log = SessionLog {
            id: id.to_owned(),
            store: self.clone(),
            file: Some(Mutex::new(file)),
        };
        log.append(&SessionEvent::SessionStart {
            cwd: cwd.to_owned(),
            connection_id: connection_id.to_owned(),
            model: model.to_owned(),
            timestamp: unix_seconds(),
        })?;
        Ok(log)
    }

    pub fn open_existing(&self, id: &str) -> Result<SessionLog> {
        validate_id(id)?;
        self.ensure_not_deleting(id)?;
        let path = self.path_for(id);
        if !path.is_file() {
            return Err(AccordError {
                kind: ErrorKind::NotFound,
                message: format!("Session not found: {id}"),
            });
        }
        let file = OpenOptions::new()
            .read(true)
            .append(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .mode(0o600)
            .open(&path)
            .map_err(|_| storage_error("Cannot open session file"))?;
        file.try_lock_shared()
            .map_err(|_| storage_error("Session is busy"))?;
        if !file.metadata().is_ok_and(|m| m.is_file() && m.nlink() == 1) {
            return Err(storage_error("Invalid session file"));
        }
        Ok(SessionLog {
            id: id.to_owned(),
            store: self.clone(),
            file: Some(Mutex::new(file)),
        })
    }

    pub fn latest_id(&self) -> Result<Option<String>> {
        let mut sessions = self.list()?;
        sessions.sort_by_key(|meta| meta.updated_at);
        Ok(sessions.last().map(|meta| meta.id.clone()))
    }

    /// Write only visible conversation text to a new, owner-readable local file.
    pub fn export_transcript(&self, id: &str, destination: &Path) -> Result<()> {
        let (_, state) = self.load(id)?;
        let mut transcript = String::from("# Conversation\n");
        // A rewind removes messages from the visible transcript, not the event log.
        for entry in state.transcript {
            let (role, text) = match entry.kind {
                TranscriptKind::User(text) => ("User", text),
                TranscriptKind::Assistant { text, .. } => ("Assistant", text),
                TranscriptKind::Council { text, .. } => ("Council", text),
                _ => continue,
            };
            let mut visible = String::new();
            let mut remaining = text.as_str();
            while let Some(start) = remaining.find("[image:") {
                visible.push_str(&remaining[..start]);
                visible.push_str("[image omitted]");
                let Some(end) = remaining[start..].find(']') else {
                    remaining = "";
                    break;
                };
                remaining = &remaining[start + end + 1..];
            }
            visible.push_str(remaining);
            if !visible.trim().is_empty() {
                transcript.push_str(&format!("\n## {role}\n\n{visible}\n"));
            }
        }
        Self::write_export(destination, &transcript)
    }

    pub fn write_export(destination: &Path, transcript: &str) -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(destination)
            .map_err(|_| storage_error("Cannot create export (destination must not exist)"))?;
        file.write_all(transcript.as_bytes())
            .map_err(|_| storage_error("Cannot write export"))
    }

    pub fn is_archived(&self, id: &str) -> Result<bool> {
        Ok(self.preferences(id)?.archived)
    }

    pub fn set_archived(&self, id: &str, archived: bool) -> Result<()> {
        self.patch_preferences(id, None, None, Some(archived))
    }

    pub fn delete_archived(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        let marker_exists = self.deletion_marker(id)?;
        let path = self.path_for(id);
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(file) => Some(file),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && marker_exists => None,
            Err(_) => return Err(storage_error("Cannot open session to delete")),
        };
        if let Some(file) = &file {
            // All active logs hold shared locks, including sessions in other processes.
            file.try_lock().map_err(|_| {
                storage_error("Close this session in all windows before deleting it")
            })?;
            if !file.metadata().is_ok_and(|m| m.is_file() && m.nlink() == 1) {
                return Err(storage_error("Invalid session file"));
            }
        }

        let prefs = self.directory.join(format!("{id}.meta.json"));
        let prefs_metadata = match fs::symlink_metadata(&prefs) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err(storage_error("Cannot inspect session metadata")),
        };
        if let Some(metadata) = &prefs_metadata {
            if !metadata.is_file() {
                return Err(AccordError::invalid(
                    "Only archived sessions can be deleted",
                ));
            }
            let bytes =
                fs::read(&prefs).map_err(|_| storage_error("Cannot read session metadata"))?;
            let preferences: SessionPreferences = serde_json::from_slice(&bytes)
                .map_err(|_| storage_error("Invalid session metadata"))?;
            if !preferences.archived {
                return Err(AccordError::invalid(
                    "Only archived sessions can be deleted",
                ));
            }
        } else if !marker_exists {
            return Err(AccordError::invalid(
                "Only archived sessions can be deleted",
            ));
        }

        let snapshots = self.snapshot_dir(id);
        let invalid = || storage_error("Unexpected snapshot contents. Session kept.");
        let mut snapshot_files = Vec::new();
        match fs::symlink_metadata(&snapshots) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(meta) if meta.is_dir() => {
                for entry in fs::read_dir(&snapshots).map_err(|_| invalid())? {
                    let entry = entry.map_err(|_| invalid())?;
                    let name = entry.file_name().into_string().map_err(|_| invalid())?;
                    let number = name
                        .strip_suffix(".json")
                        .or_else(|| name.strip_prefix('.')?.strip_suffix(".tmp"));
                    if !number
                        .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
                        || !entry.file_type().is_ok_and(|t| t.is_file())
                    {
                        return Err(invalid());
                    }
                    snapshot_files.push(entry.path());
                }
            }
            _ => return Err(invalid()),
        }

        // The marker survives any mid-deletion error and prevents ID reuse.
        self.write_deletion_marker(id)?;
        let pending = || storage_error("Session deletion is pending; retry delete");
        for snapshot in snapshot_files {
            match fs::remove_file(snapshot) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(pending()),
            }
        }
        match fs::remove_dir(&snapshots) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(pending()),
        }
        if prefs_metadata.is_some() {
            match fs::remove_file(&prefs) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(pending()),
            }
        }
        if file.is_some() {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(pending()),
            }
        }
        match fs::remove_file(self.deletion_marker_path(id)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(pending()),
        }
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<SessionMeta>> {
        self.list_by_archive(false)
    }

    pub fn list_by_archive(&self, archived: bool) -> Result<Vec<SessionMeta>> {
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(storage_error("Cannot list sessions")),
        };
        let mut sessions = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(id) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if self.deletion_marker(id)? {
                continue;
            }
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            let updated_at = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |duration| duration.as_secs());
            let preferences = self.preferences(id).unwrap_or_default();
            if preferences.archived != archived {
                continue;
            }
            let state = self.load(id).map(|(_, state)| state).unwrap_or_default();
            sessions.push(SessionMeta::from_state(id, &state, updated_at, preferences));
        }
        sessions.sort_by_key(|meta| meta.updated_at);
        Ok(sessions)
    }

    /// Metadata for one already-loaded transcript, including archived sessions.
    pub fn metadata(&self, state: &SessionState) -> Result<SessionMeta> {
        let id = &state.id;
        let preferences = self.preferences(id)?;
        let updated_at = fs::metadata(self.path_for(id))
            .and_then(|meta| meta.modified())
            .map_err(|_| storage_error("Cannot read session timestamp"))?
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs());
        Ok(SessionMeta::from_state(id, state, updated_at, preferences))
    }

    pub fn load(&self, id: &str) -> Result<(SessionLog, SessionState)> {
        let log = self.open_existing(id)?;
        let path = self.path_for(id);
        let file = File::open(&path).map_err(|_| AccordError {
            kind: ErrorKind::NotFound,
            message: format!("Session not found: {id}"),
        })?;
        let mut bytes = Vec::new();
        file.take(MAX_SESSION_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| storage_error("Cannot read session file"))?;
        if bytes.len() as u64 > MAX_SESSION_BYTES {
            return Err(storage_error("Session exceeds storage limit"));
        }
        let mut state = SessionState {
            id: id.to_owned(),
            ..Default::default()
        };
        for line in String::from_utf8_lossy(&bytes).lines() {
            if line.trim().is_empty() {
                continue;
            }
            // A torn trailing line from a crash is ignored; committed events remain.
            let Ok(event) = serde_json::from_str::<SessionEvent>(line) else {
                continue;
            };
            state.apply(&event);
        }
        close_incomplete_calls(&mut state.history);
        Ok((log, state))
    }

    pub fn fork(&self, source_id: &str) -> Result<String> {
        let _source_log = self.open_existing(source_id)?;
        let source = self.path_for(source_id);
        let bytes = fs::read(&source).map_err(|_| storage_error("Cannot read session to fork"))?;
        let new_id = new_session_id();
        let destination = self.path_for(&new_id);
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&destination)
            .map_err(|_| storage_error("Cannot create forked session"))?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|_| storage_error("Cannot write forked session"))?;
        let source_snapshots = self.snapshot_dir(source_id);
        if source_snapshots.is_dir() {
            let destination_snapshots = self.snapshot_dir(&new_id);
            fs::create_dir_all(&destination_snapshots)
                .map_err(|_| storage_error("Cannot copy session snapshots"))?;
            let _ = fs::set_permissions(&destination_snapshots, fs::Permissions::from_mode(0o700));
            if let Ok(entries) = fs::read_dir(&source_snapshots) {
                for entry in entries.flatten() {
                    if entry.path().is_file() {
                        let _ =
                            fs::copy(entry.path(), destination_snapshots.join(entry.file_name()));
                    }
                }
            }
        }
        Ok(new_id)
    }

    pub fn snapshot_workspace(&self, id: &str, cwd: &Path, turn: u64) -> Result<bool> {
        let directory = self.snapshot_dir(id);
        private_dir(&directory)?;
        let mut files = BTreeMap::new();
        let mut truncated = false;
        let mut stack = vec![cwd.to_path_buf()];
        while let Some(directory) = stack.pop() {
            let Ok(entries) = fs::read_dir(&directory) else {
                truncated = true;
                continue;
            };
            for entry in entries {
                let Ok(entry) = entry else {
                    truncated = true;
                    continue;
                };
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                let Ok(file_type) = entry.file_type() else {
                    truncated = true;
                    continue;
                };
                if file_type.is_dir() {
                    if !SNAPSHOT_SKIP.contains(&name.as_str()) {
                        stack.push(path);
                    }
                    continue;
                }
                if !file_type.is_file() {
                    continue;
                }
                if files.len() >= SNAPSHOT_MAX_FILES {
                    truncated = true;
                    break;
                }
                let Ok(metadata) = entry.metadata() else {
                    truncated = true;
                    continue;
                };
                if metadata.len() > SNAPSHOT_MAX_FILE_BYTES {
                    truncated = true;
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else {
                    truncated = true;
                    continue;
                };
                let Ok(text) = String::from_utf8(bytes) else {
                    truncated = true;
                    continue;
                };
                let Some(relative) = path.strip_prefix(cwd).ok().and_then(Path::to_str) else {
                    truncated = true;
                    continue;
                };
                let relative = relative.to_owned();
                files.insert(relative, text);
            }
        }
        let payload = serde_json::json!({
            "cwd": cwd.to_string_lossy(),
            "turn": turn,
            "truncated": truncated,
            "files": files,
        });
        let destination = directory.join(format!("{turn}.json"));
        let temporary = directory.join(format!(".{turn}.tmp"));
        let bytes =
            serde_json::to_vec(&payload).map_err(|_| storage_error("Cannot serialize snapshot"))?;
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|_| storage_error("Cannot write workspace snapshot"))?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temporary, &destination))
            .map_err(|_| storage_error("Cannot commit workspace snapshot"))?;
        Ok(truncated)
    }

    pub fn restore_workspace(&self, id: &str, turn: u64) -> Result<usize> {
        let path = self.snapshot_dir(id).join(format!("{turn}.json"));
        let text = fs::read_to_string(&path).map_err(|_| AccordError {
            kind: ErrorKind::NotFound,
            message: format!("No code snapshot for turn {turn}"),
        })?;
        let payload: Value =
            serde_json::from_str(&text).map_err(|_| storage_error("Invalid workspace snapshot"))?;
        let cwd = payload["cwd"]
            .as_str()
            .filter(|cwd| !cwd.is_empty())
            .ok_or_else(|| storage_error("Invalid workspace snapshot directory"))?;
        let cwd =
            fs::canonicalize(cwd).map_err(|_| storage_error("Cannot access snapshot workspace"))?;
        let files = payload["files"]
            .as_object()
            .ok_or_else(|| storage_error("Invalid workspace snapshot files"))?;
        let truncated = payload["truncated"].as_bool().unwrap_or(true);
        let mut restored = 0usize;
        for (relative, content) in files {
            if content.as_str().is_none() {
                return Err(storage_error("Invalid workspace snapshot content"));
            }
            let mut path = cwd.clone();
            let mut components = Path::new(relative).components().peekable();
            if components.peek().is_none() {
                return Err(storage_error("Invalid workspace snapshot path"));
            }
            for component in components {
                let Component::Normal(name) = component else {
                    return Err(storage_error("Invalid workspace snapshot path"));
                };
                path.push(name);
                match fs::symlink_metadata(&path) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return Err(storage_error("Cannot restore through a symbolic link"));
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err(storage_error("Cannot inspect snapshot path")),
                }
            }
        }
        let mut to_remove = Vec::new();
        if !truncated {
            let mut current = BTreeSet::new();
            let mut stack = vec![cwd.clone()];
            while let Some(directory) = stack.pop() {
                let Ok(entries) = fs::read_dir(&directory) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    let name = entry.file_name().to_string_lossy().to_string();
                    let Ok(file_type) = entry.file_type() else {
                        continue;
                    };
                    if file_type.is_dir() {
                        if !SNAPSHOT_SKIP.contains(&name.as_str()) {
                            stack.push(path);
                        }
                    } else if file_type.is_file()
                        && let Ok(relative) = path.strip_prefix(&cwd)
                        && let Some(relative) = relative.to_str()
                    {
                        current.insert(relative.to_owned());
                    }
                }
            }
            for relative in current {
                if !files.contains_key(&relative) {
                    let path = cwd.join(&relative);
                    if fs::metadata(&path)
                        .is_ok_and(|metadata| metadata.len() <= SNAPSHOT_MAX_FILE_BYTES)
                        && fs::read(&path)
                            .ok()
                            .and_then(|bytes| String::from_utf8(bytes).ok())
                            .is_some()
                    {
                        to_remove.push(path);
                    }
                }
            }
        }
        for (relative, content) in files {
            let path = cwd.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|_| storage_error("Cannot create snapshot directory"))?;
            }
            let content = content
                .as_str()
                .ok_or_else(|| storage_error("Invalid workspace snapshot content"))?;
            fs::write(&path, content).map_err(|_| storage_error("Cannot restore snapshot file"))?;
            restored += 1;
        }
        for path in to_remove {
            fs::remove_file(path)
                .map_err(|_| storage_error("Cannot remove file during snapshot restore"))?;
        }
        Ok(restored)
    }

    pub fn export_markdown(&self, state: &SessionState) -> String {
        let mut markdown = format!(
            "# AccordCode session {}\n\n- Created: {}\n- Directory: `{}`\n- Model: `{}`\n\n",
            state.id, state.created_at, state.cwd, state.model
        );
        for entry in &state.transcript {
            match &entry.kind {
                TranscriptKind::User(text) => {
                    markdown.push_str(&format!("## User\n\n{text}\n\n"));
                }
                TranscriptKind::Assistant {
                    text,
                    reasoning,
                    tool_calls,
                    interrupted,
                    metrics,
                } => {
                    markdown.push_str("## Assistant\n\n");
                    if let Some(reasoning) =
                        reasoning.as_ref().filter(|value| !value.trim().is_empty())
                    {
                        markdown.push_str(&format!(
                            "<details><summary>thinking</summary>\n\n{reasoning}\n\n</details>\n\n"
                        ));
                    }
                    markdown.push_str(text);
                    if *interrupted {
                        markdown.push_str("\n\n_(interrupted)_");
                    }
                    markdown.push('\n');
                    for (_, name, input) in tool_calls {
                        markdown.push_str(&format!("\nTool call `{name}`: `{}`\n", input));
                    }
                    if let Some(metrics) = metrics {
                        markdown.push_str(&format!("\n_{}_\n", metrics.tps_text()));
                    }
                    markdown.push('\n');
                }
                TranscriptKind::ToolResult {
                    name,
                    output,
                    is_error,
                    diff,
                    ..
                } => {
                    markdown.push_str(&format!(
                        "### Tool `{name}` ({})\n\n```\n{}\n```\n\n",
                        if *is_error { "error" } else { "ok" },
                        output
                    ));
                    if let Some(diff) = diff {
                        markdown.push_str(&format!("```diff\n{diff}```\n\n"));
                    }
                }
                TranscriptKind::Council {
                    role,
                    phase,
                    status,
                    text,
                    reasoning,
                    tools,
                    metrics,
                } => {
                    markdown.push_str(&format!("### Council {role} · {phase} · {status}\n\n"));
                    if !reasoning.trim().is_empty() {
                        markdown.push_str(&format!(
                            "<details><summary>thinking</summary>\n\n{reasoning}\n\n</details>\n\n"
                        ));
                    }
                    if !tools.is_empty() {
                        for tool in tools {
                            markdown.push_str(&format!(
                                "- `{}` {} — {}\n",
                                tool.name,
                                tool.description,
                                if tool.is_error { "error" } else { "ok" }
                            ));
                        }
                        markdown.push('\n');
                    }
                    markdown.push_str(&format!("{text}\n\n"));
                    if let Some(metrics) = metrics {
                        markdown.push_str(&format!("_{}_\n\n", metrics.tps_text()));
                    }
                }
                TranscriptKind::Notice(text) => {
                    markdown.push_str(&format!("> {text}\n\n"));
                }
            }
        }
        markdown
    }
}

pub struct SessionLog {
    pub id: String,
    store: SessionStore,
    file: Option<Mutex<File>>,
}

impl SessionLog {
    pub fn ephemeral(store: &SessionStore) -> Self {
        Self {
            id: new_session_id(),
            store: store.clone(),
            file: None,
        }
    }
    pub fn append(&self, event: &SessionEvent) -> Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let line = serde_json::to_string(event)
            .map_err(|_| storage_error("Cannot serialize session event"))?;
        let mut file = file
            .lock()
            .map_err(|_| storage_error("Session log lock failed"))?;
        // A crash can leave a partial JSON line. Separate it from the next
        // record without truncating the user's original bytes.
        use std::os::unix::fs::FileExt;
        let mut line = line;
        let len = file
            .metadata()
            .map_err(|_| storage_error("Cannot inspect session"))?
            .len();
        if len > 0 {
            let mut last = [0];
            file.read_exact_at(&mut last, len - 1)
                .map_err(|_| storage_error("Cannot check session tail"))?;
            if last[0] != b'\n' {
                line.insert(0, '\n');
            }
        }
        line.push('\n');
        if len.saturating_add(line.len() as u64) > MAX_SESSION_BYTES {
            return Err(storage_error("Session exceeds storage limit"));
        }
        file.write_all(line.as_bytes())
            .and_then(|()| file.sync_data())
            .map_err(|_| storage_error("Cannot append session event"))
    }

    pub fn snapshot_workspace(&self, cwd: &Path, turn: u64) -> Result<bool> {
        if self.file.is_none() {
            return Ok(false);
        }
        self.store.snapshot_workspace(&self.id, cwd, turn)
    }
}

impl Drop for SessionLog {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            let file = file
                .into_inner()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // A subprocess can inherit the descriptor until exec. Unlocking the
            // open file description releases the lock for that descriptor too.
            let _ = file.unlock();
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    pub updated_at: u64,
    pub created_at: u64,
    pub cwd: String,
    pub model: String,
    pub turns: usize,
    pub first_message: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    pub cost_usd: f64,
    pub cost_known: bool,
    #[serde(default)]
    pub usage_complete: bool,
    #[serde(default)]
    pub calculated_cost_usd: Option<f64>,
    #[serde(default)]
    pub local_input_bytes: Option<u64>,
    #[serde(default)]
    pub local_output_chars: Option<u64>,
    pub has_council: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub name: Option<String>,
}

impl SessionMeta {
    pub fn exact_input_tokens(&self) -> Option<u64> {
        self.usage_complete.then_some(self.input_tokens)
    }
    pub fn exact_output_tokens(&self) -> Option<u64> {
        self.usage_complete.then_some(self.output_tokens)
    }
    pub fn calculated_cost(&self) -> Option<f64> {
        self.calculated_cost_usd
            .filter(|v| v.is_finite() && *v >= 0.0)
    }
    pub fn public_json(&self) -> Value {
        serde_json::json!({
            "id":self.id,"updated_at":self.updated_at,"created_at":self.created_at,
            "cwd":self.cwd,"model":self.model,"turns":self.turns,"first_message":self.first_message,
            "name":self.name,"archived":self.archived,"pinned":self.pinned,"has_council":self.has_council,
            "input_tokens":self.exact_input_tokens(),"output_tokens":self.exact_output_tokens(),
            "cached_input_tokens":(self.usage_complete&&self.cached_input_tokens>0).then_some(self.cached_input_tokens),
            "cost_usd":null,"cost_known":false,"calculated_cost_usd":self.calculated_cost(),
            "local_input_bytes":self.local_input_bytes,"local_output_chars":self.local_output_chars,
            "usage_complete":self.usage_complete
        })
    }
    fn from_state(
        id: &str,
        state: &SessionState,
        updated_at: u64,
        preferences: SessionPreferences,
    ) -> Self {
        let first = state
            .checkpoints
            .first()
            .map_or_else(String::new, |point| point.user_text.clone());
        let costs = summarize_costs(&state.metrics);
        let has_council = state
            .transcript
            .iter()
            .any(|entry| matches!(entry.kind, TranscriptKind::Council { .. }));
        Self {
            id: id.to_owned(),
            updated_at,
            created_at: state.created_at,
            cwd: state.cwd.clone(),
            model: state.model.clone(),
            turns: state.checkpoints.len(),
            first_message: preferences.title.clone().unwrap_or(first),
            name: preferences.title,
            archived: preferences.archived,
            input_tokens: costs.input_tokens,
            output_tokens: costs.output_tokens,
            cached_input_tokens: costs.cached_input_tokens,
            cost_usd: costs.total_usd,
            cost_known: costs.known,
            usage_complete: !state.metrics.is_empty() && state.metrics.iter().all(|m| !m.estimated),
            calculated_cost_usd: (!state.metrics.is_empty())
                .then(|| {
                    state
                        .metrics
                        .iter()
                        .try_fold(0.0, |sum, m| Some(sum + m.calculated_cost()?))
                })
                .flatten()
                .filter(|v| v.is_finite()),
            local_input_bytes: (!state.metrics.is_empty())
                .then(|| {
                    state.metrics.iter().try_fold(0u64, |sum, m| {
                        sum.checked_add(m.measurements_v1.then_some(m.local_input_bytes).flatten()?)
                    })
                })
                .flatten(),
            local_output_chars: (!state.metrics.is_empty())
                .then(|| {
                    state.metrics.iter().try_fold(0u64, |sum, m| {
                        sum.checked_add(
                            m.measurements_v1
                                .then_some(m.local_output_chars)
                                .flatten()?,
                        )
                    })
                })
                .flatten(),
            has_council,
            pinned: preferences.pinned,
        }
    }
}

/// A price calculation is not billing. Missing normalized cache counters
/// are indistinguishable from zero; do not calculate with differentiated
/// rates unless the relevant buckets are actually reported as nonzero.
pub(crate) fn calculated_usage_cost(
    usage: &Usage,
    price: Option<&crate::config::Price>,
) -> Option<f64> {
    let price = price?;
    if [
        Some(price.input_per_million),
        Some(price.output_per_million),
        price.cached_input_per_million,
        price.cache_write_per_million,
    ]
    .into_iter()
    .flatten()
    .any(|v| !v.is_finite() || v < 0.0)
    {
        return None;
    }
    if usage.input_tokens > 0
        && ((price
            .cached_input_per_million
            .is_some_and(|p| p != price.input_per_million)
            && usage.cached_input_tokens == 0)
            || (price
                .cache_write_per_million
                .is_some_and(|p| p != price.input_per_million)
                && usage.cache_write_tokens == 0))
    {
        return None;
    }
    if usage
        .cached_input_tokens
        .checked_add(usage.cache_write_tokens)?
        > usage.input_tokens
    {
        return None;
    }
    usage_cost(usage, Some(price)).filter(|v| v.is_finite() && *v >= 0.0)
}

/// Count the exact JSON serialization bytes without retaining request data.
pub(crate) fn serialized_json_bytes(value: &impl Serialize) -> Option<u64> {
    struct Count(u64);
    impl Write for Count {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(data.len() as u64)
                .ok_or_else(|| std::io::Error::other("byte count overflow"))?;
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Count(0);
    serde_json::to_writer(&mut counter, value).ok()?;
    Some(counter.0)
}

pub fn usage_cost(usage: &Usage, price: Option<&crate::config::Price>) -> Option<f64> {
    let price = price?;
    let cached = usage.cached_input_tokens.min(usage.input_tokens);
    let cache_write = usage
        .cache_write_tokens
        .min(usage.input_tokens.saturating_sub(cached));
    let uncached = usage
        .input_tokens
        .saturating_sub(cached)
        .saturating_sub(cache_write);
    let cached_rate = price
        .cached_input_per_million
        .unwrap_or(price.input_per_million);
    let write_rate = price
        .cache_write_per_million
        .unwrap_or(price.input_per_million);
    Some(
        uncached as f64 / 1_000_000.0 * price.input_per_million
            + cached as f64 / 1_000_000.0 * cached_rate
            + cache_write as f64 / 1_000_000.0 * write_rate
            + usage.output_tokens as f64 / 1_000_000.0 * price.output_per_million,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn old_tool_results_default_to_unknown_duration() {
        let event: SessionEvent = serde_json::from_value(serde_json::json!({
            "type": "tool_result", "data": {"turn": 1, "id": "x", "name": "bash", "output": "ok", "is_error": false, "diff": null}
        })).unwrap();
        let mut state = SessionState::default();
        state.apply(&event);
        assert!(
            matches!(&state.transcript[0].kind, TranscriptKind::ToolResult { duration_ms: None, output, .. } if output == "ok")
        );
    }

    #[test]
    fn latest_assistant_text_skips_empty_and_user_messages() {
        let mut state = SessionState::default();
        let assistant = |text: &str| TranscriptEntry {
            turn: 1,
            kind: TranscriptKind::Assistant {
                text: text.into(),
                reasoning: None,
                tool_calls: vec![],
                interrupted: false,
                metrics: None,
            },
        };
        assert_eq!(state.latest_assistant_text(), None);
        state.transcript.push(assistant("first"));
        state.transcript.push(assistant("latest"));
        state.transcript.push(assistant("  "));
        state.transcript.push(TranscriptEntry {
            turn: 2,
            kind: TranscriptKind::User("question".into()),
        });
        assert_eq!(state.latest_assistant_text(), Some("latest"));
    }
    #[test]
    fn old_metrics_without_connection_are_not_used_for_context() {
        let metric: ResponseMetrics = serde_json::from_value(serde_json::json!({
            "ttft_ms": 0, "decode_ms": 0, "input_tokens": 100,
            "output_tokens": 10, "tps": 0.0, "model": "m",
            "role": "assistant", "cost_usd": null, "estimated": false
        }))
        .unwrap();
        let mut state = SessionState::new("test");
        state.apply(&SessionEvent::UsageRecord {
            turn: 1,
            metrics: metric,
        });
        assert_eq!(state.context_usage("connection", "m"), None);
    }

    #[test]
    fn context_usage_tracks_latest_chat_and_rewind() {
        use super::{ResponseMetrics, SessionEvent, SessionState};
        let mut state = SessionState::new("test");
        let metric = |role: &str, model: &str, input, output, estimated| {
            let mut metric = ResponseMetrics::new(
                0,
                0,
                input,
                output,
                0.0,
                model.into(),
                role.into(),
                None,
                estimated,
            );
            metric.connection_id = Some("connection".into());
            metric
        };
        state.apply(&SessionEvent::UsageRecord {
            turn: 1,
            metrics: metric("assistant", "m", 1000, 100, false),
        });
        state.apply(&SessionEvent::UserMessage {
            turn: 2,
            text: "hi".into(),
            timestamp: 0,
        });
        assert_eq!(state.context_usage("connection", "m"), None);
        state.apply(&SessionEvent::UsageRecord {
            turn: 2,
            metrics: metric("planner", "m", 9999, 0, false),
        });
        assert_eq!(state.context_usage("connection", "m"), None);
        state.apply(&SessionEvent::UsageRecord {
            turn: 2,
            metrics: metric("assistant", "m", 1200, 40, true),
        });
        assert_eq!(state.context_usage("connection", "m"), Some((1240, true)));
        assert_eq!(state.reported_context_usage("connection", "m"), None);
        assert_eq!(state.context_usage("connection", "other"), None);
        assert_eq!(state.context_usage("other_connection", "m"), None);
        state.apply(&SessionEvent::ToolResult {
            turn: 2,
            id: "call".into(),
            name: "read_file".into(),
            output: "new context".into(),
            is_error: false,
            diff: None,
            duration_ms: None,
        });
        assert_eq!(state.context_usage("connection", "m"), None);
        state.apply(&SessionEvent::UsageRecord {
            turn: 2,
            metrics: metric("assistant", "m", 1200, 40, true),
        });
        state.apply(&SessionEvent::Rewind {
            turn: 2,
            code: false,
            dialog: true,
        });
        assert_eq!(state.context_usage("connection", "m"), Some((1100, false)));
        assert_eq!(state.reported_context_usage("connection", "m"), Some(1100));
        state.apply(&SessionEvent::Compaction {
            turn: 3,
            summary: String::new(),
            messages: vec![],
            todos: vec![],
        });
        assert_eq!(state.context_usage("connection", "m"), None);
    }
    #[test]
    fn context_display_estimates_when_usage_is_missing_or_model_changes() {
        let mut state = SessionState::new("fixture");
        let fresh = state.display_context_usage("one", "model");
        assert!(fresh.0 > 0 && fresh.1);
        state.apply(&SessionEvent::UserMessage {
            turn: 1,
            text: "x".repeat(4000),
            timestamp: 0,
        });
        let next = state.display_context_usage("one", "model");
        assert!(next.1 && next.0 > fresh.0 + 900);
        state.apply(&SessionEvent::UsageRecord {
            turn: 1,
            metrics: ResponseMetrics {
                connection_id: Some("one".into()),
                model: "model".into(),
                role: "assistant".into(),
                input_tokens: 12,
                output_tokens: 4,
                ..Default::default()
            },
        });
        assert_eq!(state.display_context_usage("one", "model"), (16, false));
        assert!(state.display_context_usage("one", "other").1);
    }

    #[test]
    fn separate_stream_rates_are_observed_and_provider_scoped() {
        use std::time::Duration;
        let start = Instant::now();
        let mut rate = StreamRate::default();
        rate.observe("first burst", start);
        assert_eq!(rate.chars_per_second(), None);
        rate.observe("éёж", start + Duration::from_millis(500));
        assert_eq!(rate.chars_per_second(), Some(6.0));
        let usage = Usage {
            input_tokens: 50,
            output_tokens: 20,
            reasoning_tokens: Some(8),
            cached_input_tokens: 0,
            cache_write_tokens: 0,
        };
        assert_eq!(
            text_output_rate(&usage, true, true, false, &rate),
            Some(24.0)
        );
        assert_eq!(text_output_rate(&usage, false, false, false, &rate), None);
        assert_eq!(text_output_rate(&usage, true, false, true, &rate), None);
        let usage = Usage {
            reasoning_tokens: None,
            ..usage
        };
        assert_eq!(text_output_rate(&usage, true, true, false, &rate), None);
        assert_eq!(
            text_output_rate(&usage, true, false, false, &rate),
            Some(40.0)
        );
        let old:ResponseMetrics=serde_json::from_value(serde_json::json!({
            "ttft_ms":200,"decode_ms":500,"input_tokens":12,"output_tokens":20,"tps":40.0,"model":"fixture","role":"assistant","cost_usd":null,"estimated":false
        })).unwrap();
        assert_eq!(old.observed_ttft_ms, None);
        assert_eq!(old.text_tokens_per_second, None);
        assert_eq!(old.reasoning_chars_per_second, None);
    }

    #[test]
    fn public_metric_only_reports_known_counts_and_provenance() {
        let mut metric = ResponseMetrics::new(
            970,
            500,
            71,
            24,
            48.0,
            "m".into(),
            "assistant".into(),
            Some(0.13),
            true,
        );
        let raw = serde_json::to_value(&metric).unwrap();
        assert_eq!(raw["input_tokens"], 71);
        assert_eq!(raw["cost_usd"], 0.13);
        let visible = metric.public_json();
        for field in [
            "input_tokens",
            "output_tokens",
            "ttft_ms",
            "observed_ttft_ms",
            "tps",
            "cost_usd",
            "calculated_cost_usd",
            "local_input_bytes",
        ] {
            assert!(visible[field].is_null(), "{field}: {visible}");
        }
        metric.measurements_v1 = true;
        metric.observed_ttft_ms = Some(1100);
        metric.request_elapsed_ms = Some(1700);
        metric.local_input_bytes = Some(440);
        metric.local_output_chars = Some(30);
        metric.local_chars_per_second = Some(30.0);
        let visible = metric.public_json();
        assert_eq!(visible["ttft_ms"], 1100);
        assert_eq!(visible["local_input_bytes"], 440);
        assert_eq!(visible["local_output_chars"], 30);
        assert_eq!(visible["local_chars_per_second"], 30.0);
        assert!(visible["output_tokens"].is_null());
        assert!(visible["tps"].is_null());
        metric.estimated = false;
        metric.calculated_cost_usd = Some(0.005);
        let visible = metric.public_json();
        assert_eq!(visible["input_tokens"], 71);
        assert_eq!(visible["output_tokens"], 24);
        assert!(visible["cached_input_tokens"].is_null());
        assert!(visible["cost_usd"].is_null());
        assert_eq!(visible["calculated_cost_usd"], 0.005);
        assert_eq!(visible["tps"], 48.0);
    }

    #[test]
    fn byte_count_exact_and_price_calculation_refuses_unknown_cache_breakdown() {
        let value = serde_json::json!({"unicode":"Привет! 🌎","escape":"newline\n"});
        assert_eq!(
            serialized_json_bytes(&value),
            Some(serde_json::to_vec(&value).unwrap().len() as u64)
        );
        let usage = Usage {
            input_tokens: 50,
            output_tokens: 20,
            ..Default::default()
        };
        let mut price = crate::config::Price {
            input_per_million: 1.0,
            output_per_million: 2.0,
            cached_input_per_million: None,
            cache_write_per_million: None,
        };
        let cost = calculated_usage_cost(&usage, Some(&price)).unwrap();
        assert!((cost - 0.00009).abs() < 1e-12);
        price.cached_input_per_million = Some(0.1);
        assert_eq!(calculated_usage_cost(&usage, Some(&price)), None);
        let usage = Usage {
            cached_input_tokens: 10,
            ..usage
        };
        assert!(calculated_usage_cost(&usage, Some(&price)).is_some());
    }

    #[test]
    fn session_public_aggregates_never_include_partial_estimates() {
        let mut state = SessionState::default();
        let mut known = ResponseMetrics::new(
            100,
            300,
            30,
            10,
            20.0,
            "m".into(),
            "assistant".into(),
            None,
            false,
        );
        known.measurements_v1 = true;
        known.local_input_bytes = Some(100);
        known.local_output_chars = Some(5);
        known.calculated_cost_usd = Some(0.003);
        state.metrics.push(known.clone());
        let meta = SessionMeta::from_state("session", &state, 0, SessionPreferences::default());
        let public = meta.public_json();
        assert_eq!(public["input_tokens"], 30);
        assert_eq!(public["local_input_bytes"], 100);
        assert_eq!(public["calculated_cost_usd"], 0.003);
        known.estimated = true;
        state.metrics.push(known);
        let meta = SessionMeta::from_state("session", &state, 0, SessionPreferences::default());
        let public = meta.public_json();
        assert!(public["input_tokens"].is_null());
        assert!(public["output_tokens"].is_null());
        assert!(public["calculated_cost_usd"].is_null());
        assert_eq!(public["local_input_bytes"], 200);
        assert_eq!(public["local_output_chars"], 10);
    }

    #[test]
    fn speed_label_distinguishes_ttft_and_estimated_tokens() {
        let mut metric = super::ResponseMetrics::new(
            1250,
            1000,
            10,
            20,
            20.0,
            "test".into(),
            "test".into(),
            None,
            false,
        );
        assert_eq!(metric.tps_text(), "Metrics unavailable");
        metric.measurements_v1 = true;
        metric.request_elapsed_ms = Some(1000);
        metric.observed_ttft_ms = Some(1250);
        assert_eq!(
            metric.tps_text(),
            "20.0 output tok/s (request avg) · TTFT 1.2s"
        );
        metric.estimated = true;
        assert_eq!(metric.tps_text(), "TTFT 1.2s");
        metric.request_elapsed_ms = None;
        metric.estimated = false;
        assert_eq!(metric.tps_text(), "TTFT 1.2s");
    }

    use super::*;
    use std::os::unix::fs::DirBuilderExt;

    fn temp_storage(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "accordcode-session-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .unwrap();
        dir
    }

    #[test]
    fn markdown_export_is_private_and_never_overwrites() {
        let storage = temp_storage("markdown");
        let store = SessionStore::open(&storage).unwrap();
        let log = store.create("demo", "/secret", "", "").unwrap();
        log.append(&SessionEvent::UserMessage {
            turn: 1,
            text: "Hello [image:/private/photo.png]".into(),
            timestamp: 1,
        })
        .unwrap();
        log.append(&SessionEvent::AssistantMessage {
            turn: 1,
            message: Message {
                role: MessageRole::Assistant,
                content: vec![
                    ContentBlock::Text {
                        text: "visible reply".into(),
                    },
                    ContentBlock::ToolUse {
                        id: "call".into(),
                        name: "bash".into(),
                        input: serde_json::json!({"command":"hidden command"}),
                    },
                ],
            },
            reasoning: Some("hidden thinking".into()),
            interrupted: false,
        })
        .unwrap();
        log.append(&SessionEvent::UserMessage {
            turn: 2,
            text: "hidden by rewind".into(),
            timestamp: 2,
        })
        .unwrap();
        log.append(&SessionEvent::Rewind {
            turn: 2,
            code: false,
            dialog: true,
        })
        .unwrap();
        let destination = storage.join("transcript.md");
        store.export_transcript("demo", &destination).unwrap();
        let text = fs::read_to_string(&destination).unwrap();
        assert!(text.contains("## User\n\nHello [image omitted]"));
        assert!(!text.contains("/private") && !text.contains("/secret"));
        assert!(text.contains("visible reply") && !text.contains("hidden"));
        assert_eq!(
            fs::metadata(&destination).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(store.export_transcript("demo", &destination).is_err());
        assert_eq!(fs::read_to_string(&destination).unwrap(), text);
        fs::remove_dir_all(storage).unwrap();
    }

    #[test]
    fn delete_archived_protects_open_sessions_and_preserves_neighbors() {
        let storage = temp_storage("delete-active");
        let first_window = SessionStore::open(&storage).unwrap();
        let second_window = SessionStore::open(&storage).unwrap();
        let target = first_window
            .create("ses-delete-active", "/tmp", "", "")
            .unwrap();
        let other_window_log = second_window.open_existing("ses-delete-active").unwrap();
        let neighbor = first_window.create("ses-neighbor", "/tmp", "", "").unwrap();
        first_window
            .set_archived("ses-delete-active", true)
            .unwrap();

        assert!(second_window.delete_archived("ses-delete-active").is_err());
        assert!(first_window.path_for("ses-delete-active").is_file());
        drop(other_window_log);
        drop(target);
        second_window.delete_archived("ses-delete-active").unwrap();
        assert!(!first_window.path_for("ses-delete-active").exists());
        assert!(first_window.path_for("ses-neighbor").is_file());
        drop(neighbor);
        assert!(first_window.delete_archived("ses-neighbor").is_err());
        assert!(first_window.path_for("ses-neighbor").is_file());
        fs::remove_dir_all(storage).unwrap();
    }

    #[test]
    fn delete_archived_rejects_foreign_files_and_symlinks() {
        let storage = temp_storage("delete-safety");
        let store = SessionStore::open(&storage).unwrap();
        let target = store.create("ses-delete-safe", "/tmp", "", "").unwrap();
        let neighbor = store.create("ses-safe-neighbor", "/tmp", "", "").unwrap();
        store.set_archived("ses-delete-safe", true).unwrap();
        drop(target);
        let snapshots = store.snapshot_dir("ses-delete-safe");
        fs::create_dir(&snapshots).unwrap();
        fs::write(snapshots.join("1.json"), "{}").unwrap();
        fs::write(snapshots.join("foreign.txt"), "keep").unwrap();
        assert!(store.delete_archived("ses-delete-safe").is_err());
        assert!(store.path_for("ses-delete-safe").is_file());
        assert!(snapshots.join("foreign.txt").is_file());

        fs::remove_file(snapshots.join("foreign.txt")).unwrap();
        fs::remove_file(snapshots.join("1.json")).unwrap();
        fs::remove_dir(&snapshots).unwrap();
        let neighbor_snapshots = store.snapshot_dir("ses-safe-neighbor");
        fs::create_dir(&neighbor_snapshots).unwrap();
        fs::write(neighbor_snapshots.join("1.json"), "neighbor").unwrap();
        std::os::unix::fs::symlink(&neighbor_snapshots, &snapshots).unwrap();
        assert!(store.delete_archived("ses-delete-safe").is_err());
        assert_eq!(
            fs::read_to_string(neighbor_snapshots.join("1.json")).unwrap(),
            "neighbor"
        );

        fs::remove_file(store.path_for("ses-delete-safe")).unwrap();
        std::os::unix::fs::symlink(
            store.path_for("ses-safe-neighbor"),
            store.path_for("ses-delete-safe"),
        )
        .unwrap();
        assert!(store.delete_archived("ses-delete-safe").is_err());
        assert!(store.path_for("ses-safe-neighbor").is_file());
        drop(neighbor);
        fs::remove_dir_all(storage).unwrap();
    }

    #[test]
    fn delete_archived_recovers_pending_partial_delete_without_reusing_id() {
        let storage = temp_storage("delete-retry");
        let store = SessionStore::open(&storage).unwrap();
        let log = store.create("ses-delete-retry", "/tmp", "", "").unwrap();
        store.set_archived("ses-delete-retry", true).unwrap();
        drop(log);
        let snapshots = store.snapshot_dir("ses-delete-retry");
        fs::create_dir(&snapshots).unwrap();
        fs::write(snapshots.join("1.json"), "{}").unwrap();
        let marker = store.directory.join("ses-delete-retry.delete");
        fs::write(&marker, b"accordcode-session-delete-v1\n").unwrap();
        let preferences = store.preferences_path("ses-delete-retry").unwrap();
        fs::remove_file(preferences).unwrap();
        fs::remove_file(store.path_for("ses-delete-retry")).unwrap();
        fs::remove_dir_all(&snapshots).unwrap();

        assert!(store.create("ses-delete-retry", "/tmp", "", "").is_err());
        store.delete_archived("ses-delete-retry").unwrap();
        assert!(!marker.exists());
        assert!(!store.path_for("ses-delete-retry").exists());
        fs::remove_dir_all(storage).unwrap();
    }

    #[test]
    fn ephemeral_and_duplicate_sessions_do_not_write_history() {
        let storage = temp_storage("privacy");
        let store = SessionStore::open(&storage).unwrap();
        let log = SessionLog::ephemeral(&store);
        log.append(&SessionEvent::UserMessage {
            turn: 1,
            text: "private".into(),
            timestamp: 100,
        })
        .unwrap();
        assert!(!log.snapshot_workspace(&storage, 1).unwrap());
        assert_eq!(fs::read_dir(&store.directory).unwrap().count(), 0);
        store.create("demo", "/project", "", "").unwrap();
        let before = fs::read(store.path_for("demo")).unwrap();
        assert!(store.create("demo", "/other", "", "").is_err());
        assert_eq!(fs::read(store.path_for("demo")).unwrap(), before);
        assert!(store.create("../bad", "/", "", "").is_err());
        assert!(store.load("../bad").is_err());
        fs::remove_dir_all(storage).unwrap();
    }

    #[test]
    fn interrupted_batch_repairs_only_missing_ids_once() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SessionStore::open(tmp.path()).unwrap();
        let log = store.create("crash", "/tmp/work", "conn", "model").unwrap();
        log.append(&SessionEvent::AssistantMessage {
            turn: 1,
            reasoning: None,
            interrupted: false,
            message: Message {
                role: MessageRole::Assistant,
                content: ["a-1", "a-10"]
                    .map(|id| ContentBlock::ToolUse {
                        id: id.into(),
                        name: "bash".into(),
                        input: serde_json::json!({"command":"echo probe"}),
                    })
                    .to_vec(),
            },
        })
        .unwrap();
        log.append(&SessionEvent::ToolResult {
            turn: 1,
            id: "a-1".into(),
            name: "bash".into(),
            output: "done".into(),
            is_error: false,
            diff: None,
            duration_ms: None,
        })
        .unwrap();
        drop(log);
        let mut history = store.load("crash").unwrap().1.history;
        close_incomplete_calls(&mut history);
        assert_eq!(history.len(), 3);
        assert!(
            matches!(&history[2].content[0],ContentBlock::ToolResult{tool_use_id,is_error:true,content} if tool_use_id=="a-10" && content.contains("unknown"))
        );
    }
    #[test]
    fn append_only_events_reload_export_fork_and_torn_tail() {
        let storage = temp_storage("events");
        let store = SessionStore::open(&storage).unwrap();
        let log = store
            .create("ses-test", "/tmp/work", "conn", "model")
            .unwrap();
        log.append(&SessionEvent::UserMessage {
            turn: 1,
            text: "hello".to_owned(),
            timestamp: 100,
        })
        .unwrap();
        log.append(&SessionEvent::AssistantMessage {
            turn: 1,
            message: Message {
                role: MessageRole::Assistant,
                content: vec![ContentBlock::Text {
                    text: "world".to_owned(),
                }],
            },
            reasoning: Some("thought".to_owned()),
            interrupted: false,
        })
        .unwrap();
        log.append(&SessionEvent::UsageRecord {
            turn: 1,
            metrics: ResponseMetrics::new(
                100,
                500,
                10,
                20,
                40.0,
                "model".to_owned(),
                "assistant".to_owned(),
                Some(0.001),
                false,
            ),
        })
        .unwrap();
        // Simulate a crash leaving a torn final line.
        let path = store.directory.join("ses-test.jsonl");
        {
            let mut file = OpenOptions::new().append(true).open(&path).unwrap();
            file.write_all(b"{\"type\":\"user_message\",\"data\":{\"trunc")
                .unwrap();
        }
        let (_, state) = store.load("ses-test").unwrap();
        assert_eq!(state.history.len(), 2);
        assert_eq!(state.turn, 1);
        assert_eq!(state.metrics.len(), 1);
        assert!(state.transcript.iter().any(|entry| matches!(
            &entry.kind,
            TranscriptKind::Assistant { reasoning: Some(reasoning), .. } if reasoning == "thought"
        )));
        let markdown = store.export_markdown(&state);
        assert!(markdown.contains("## User"));
        assert!(markdown.contains("hello"));
        assert!(markdown.contains("world"));
        let sessions = store.list().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].first_message, "hello");
        let fork_id = store.fork("ses-test").unwrap();
        assert_ne!(fork_id, "ses-test");
        assert!(store.directory.join(format!("{fork_id}.jsonl")).is_file());
        let (_, fork_state) = store.load(&fork_id).unwrap();
        assert_eq!(fork_state.history.len(), 2);
        log.append(&SessionEvent::UserMessage {
            turn: 2,
            text: "after crash".into(),
            timestamp: 101,
        })
        .unwrap();
        assert_eq!(store.load("ses-test").unwrap().1.history.len(), 3);
    }

    #[test]
    fn snapshot_restore_rejects_symlink_before_deleting_files() {
        use std::os::unix::fs::symlink;
        let storage = temp_storage("rewind-symlink");
        let workspace = storage.join("work");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("a.txt"), "original").unwrap();
        let outside = storage.join("outside.txt");
        fs::write(&outside, "outside").unwrap();
        let store = SessionStore::open(&storage).unwrap();
        let log = store
            .create("ses-link", &workspace.to_string_lossy(), "conn", "model")
            .unwrap();
        log.snapshot_workspace(&workspace, 1).unwrap();
        fs::remove_file(workspace.join("a.txt")).unwrap();
        symlink(&outside, workspace.join("a.txt")).unwrap();
        fs::write(workspace.join("new.txt"), "keep").unwrap();
        assert!(store.restore_workspace("ses-link", 1).is_err());
        assert_eq!(fs::read_to_string(outside).unwrap(), "outside");
        assert_eq!(
            fs::read_to_string(workspace.join("new.txt")).unwrap(),
            "keep"
        );
    }

    #[test]
    fn incomplete_snapshot_preserves_binary_files_on_restore() {
        let storage = temp_storage("rewind-binary");
        let workspace = storage.join("work");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("binary"), [0xff, 0x00]).unwrap();
        fs::write(workspace.join("a.txt"), "original").unwrap();
        let store = SessionStore::open(&storage).unwrap();
        let log = store
            .create("ses-binary", &workspace.to_string_lossy(), "conn", "model")
            .unwrap();
        assert!(log.snapshot_workspace(&workspace, 1).unwrap());
        fs::write(workspace.join("a.txt"), "changed").unwrap();
        store.restore_workspace("ses-binary", 1).unwrap();
        assert_eq!(fs::read(workspace.join("binary")).unwrap(), [0xff, 0x00]);
        assert_eq!(
            fs::read_to_string(workspace.join("a.txt")).unwrap(),
            "original"
        );
        // Older snapshots did not mark skipped binary files as incomplete.
        let snapshot = store.snapshot_dir("ses-binary").join("1.json");
        let mut payload: Value = serde_json::from_slice(&fs::read(&snapshot).unwrap()).unwrap();
        payload["truncated"] = Value::Bool(false);
        fs::write(&snapshot, serde_json::to_vec(&payload).unwrap()).unwrap();
        store.restore_workspace("ses-binary", 1).unwrap();
        assert_eq!(fs::read(workspace.join("binary")).unwrap(), [0xff, 0x00]);
    }

    #[test]
    fn workspace_snapshots_restore_code_and_dialog_rewind_truncates_history() {
        let storage = temp_storage("rewind");
        let workspace = storage.join("work");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("a.txt"), "original").unwrap();
        let store = SessionStore::open(&storage).unwrap();
        let log = store
            .create("ses-rewind", &workspace.to_string_lossy(), "conn", "model")
            .unwrap();
        log.snapshot_workspace(&workspace, 1).unwrap();
        let user = SessionEvent::UserMessage {
            turn: 1,
            text: "change a".to_owned(),
            timestamp: 1,
        };
        log.append(&user).unwrap();
        fs::write(workspace.join("a.txt"), "changed").unwrap();
        fs::write(workspace.join("new.txt"), "new file").unwrap();
        log.append(&SessionEvent::AssistantMessage {
            turn: 1,
            message: Message {
                role: MessageRole::Assistant,
                content: vec![ContentBlock::Text {
                    text: "done".to_owned(),
                }],
            },
            reasoning: None,
            interrupted: false,
        })
        .unwrap();
        let restored = store.restore_workspace("ses-rewind", 1).unwrap();
        assert_eq!(restored, 1);
        assert_eq!(
            fs::read_to_string(workspace.join("a.txt")).unwrap(),
            "original"
        );
        assert!(!workspace.join("new.txt").exists());
        let rewind = SessionEvent::Rewind {
            turn: 1,
            code: true,
            dialog: true,
        };
        log.append(&rewind).unwrap();
        let (_, state) = store.load("ses-rewind").unwrap();
        assert!(state.history.is_empty());
        assert!(
            !state
                .transcript
                .iter()
                .any(|entry| matches!(&entry.kind, TranscriptKind::Assistant { .. }))
        );
    }

    #[test]
    fn legacy_council_is_readable_and_exportable_without_execution() {
        let storage = temp_storage("legacy");
        let store = SessionStore::open(&storage).unwrap();
        let log = store.create("legacy", "/offline", "", "").unwrap();
        let event: SessionEvent = serde_json::from_str(r#"{"type":"council_phase","data":{"turn":1,"role":"planner","model":"m","phase":"planner","status":"completed","text":"saved plan","budget_spent":0}}"#).unwrap();
        log.append(&event).unwrap();
        let (_, state) = store.load("legacy").unwrap();
        assert!(store.export_markdown(&state).contains("saved plan"));
        let path = storage.join("legacy.md");
        store.export_transcript("legacy", &path).unwrap();
        assert!(fs::read_to_string(path).unwrap().contains("saved plan"));
        fs::remove_dir_all(storage).unwrap();
    }

    #[test]
    fn legacy_council_events_replay_into_single_clean_phase() {
        let legacy = r#"{"type":"council_phase","data":{"turn":1,"role":"planner","model":"m","phase":"planner","status":"running","text":"","budget_spent":0}}"#;
        let running: SessionEvent = serde_json::from_str(legacy).unwrap();
        let mut state = SessionState::new("ses-council");
        state.apply(&SessionEvent::UserMessage {
            turn: 1,
            text: "[arena] task".to_owned(),
            timestamp: 1,
        });
        state.apply(&running);
        state.apply(&SessionEvent::AssistantMessage {
            turn: 1,
            message: Message {
                role: MessageRole::Assistant,
                content: vec![
                    ContentBlock::Text {
                        text: "draft".to_owned(),
                    },
                    ContentBlock::ToolUse {
                        id: "c1".to_owned(),
                        name: "read_file".to_owned(),
                        input: serde_json::json!({"path": "a.txt"}),
                    },
                ],
            },
            reasoning: Some("thought one".to_owned()),
            interrupted: false,
        });
        state.apply(&SessionEvent::ToolCall {
            turn: 1,
            id: "c1".to_owned(),
            name: "read_file".to_owned(),
            input: serde_json::json!({"path": "a.txt"}),
        });
        state.apply(&SessionEvent::ToolResult {
            turn: 1,
            id: "c1".to_owned(),
            name: "read_file".to_owned(),
            output: "file body".to_owned(),
            is_error: false,
            diff: None,
            duration_ms: None,
        });
        state.apply(&SessionEvent::AssistantMessage {
            turn: 1,
            message: Message {
                role: MessageRole::Assistant,
                content: vec![ContentBlock::Text {
                    text: "final plan".to_owned(),
                }],
            },
            reasoning: Some("thought two".to_owned()),
            interrupted: false,
        });
        state.apply(&SessionEvent::CouncilPhase {
            turn: 1,
            role: "planner".to_owned(),
            model: "m".to_owned(),
            phase: "planner".to_owned(),
            status: "completed".to_owned(),
            text: "draftfinal plan".to_owned(),
            budget_spent: 10,
            reasoning: String::new(),
            tools: Vec::new(),
            metrics: None,
        });
        assert_eq!(state.transcript.len(), 2);
        match &state.transcript[1].kind {
            TranscriptKind::Council {
                text,
                reasoning,
                tools,
                ..
            } => {
                assert_eq!(text, "final plan");
                assert!(reasoning.contains("thought one"));
                assert!(reasoning.contains("thought two"));
                assert_eq!(tools.len(), 1);
                assert_eq!(tools[0].description, "a.txt");
                assert_eq!(tools[0].output, "file body");
            }
            other => panic!("expected council phase, got {other:?}"),
        }
        assert_eq!(state.history.len(), 1);
    }

    #[test]
    fn human_tokens_abbreviates_large_counts() {
        assert_eq!(human_tokens(0), "0");
        assert_eq!(human_tokens(999), "999");
        assert_eq!(human_tokens(1_000), "1k");
        assert_eq!(human_tokens(1_200), "1.2k");
        assert_eq!(human_tokens(12_345), "12.3k");
        assert_eq!(human_tokens(128_000), "128k");
        assert_eq!(human_tokens(1_000_000), "1M");
        assert_eq!(human_tokens(1_250_000), "1.3M");
    }

    #[test]
    fn metrics_text_uses_ttft_and_omits_output_tokens() {
        let mut metrics = ResponseMetrics::new(
            1500,
            400,
            10,
            999,
            42.0,
            "model".to_owned(),
            "assistant".to_owned(),
            None,
            false,
        );
        metrics.measurements_v1 = true;
        metrics.observed_ttft_ms = Some(1500);
        metrics.text_tokens_per_second = Some(42.0);
        assert_eq!(metrics.tps_text(), "42.0 text tok/s · TTFT 1.5s");
    }

    #[test]
    fn usage_cost_computes_from_per_million_prices() {
        let usage = Usage {
            input_tokens: 1_000_000,
            output_tokens: 500_000,
            cached_input_tokens: 0,
            reasoning_tokens: None,
            cache_write_tokens: 0,
        };
        let price = crate::config::Price {
            input_per_million: 2.0,
            output_per_million: 4.0,
            cached_input_per_million: None,
            cache_write_per_million: None,
        };
        let cost = usage_cost(&usage, Some(&price)).unwrap();
        assert!((cost - 4.0).abs() < 1e-9);
        let cached_usage = Usage {
            input_tokens: 1_000_000,
            output_tokens: 0,
            cached_input_tokens: 800_000,
            reasoning_tokens: None,
            cache_write_tokens: 100_000,
        };
        let cached_price = crate::config::Price {
            input_per_million: 2.0,
            output_per_million: 4.0,
            cached_input_per_million: Some(0.5),
            cache_write_per_million: Some(2.5),
        };
        let cached_cost = usage_cost(&cached_usage, Some(&cached_price)).unwrap();
        assert!((cached_cost - (0.1 * 2.0 + 0.8 * 0.5 + 0.1 * 2.5)).abs() < 1e-9);
    }
}
