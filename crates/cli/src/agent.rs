use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};

use accordcode_connections::SecretToolStore;
use accordcode_domain::{
    AccordError, Cancellation, ContentBlock, ErrorKind, FinishReason, Message, MessageRole,
    ModelRef, ModelTransport, NormalizedRequest, RequestLimits, Result, StreamEvent,
    ToolDefinition, Usage,
};
use accordcode_gateway::HttpModelTransport;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::{
    config::{AppConfig, ConfigStore, HookConfig, Price, estimate_tokens},
    session::{ResponseMetrics, SessionEvent, SessionLog, usage_cost},
    terminal::clean_text,
    tools::{self, TodoItem, ToolRuntime, permission_pattern, rule_matches},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionReply {
    Allow,
    Deny,
    AllowAlways,
    DenyAlways,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionPolicy {
    Auto,
    AllowAll,
}

impl PermissionPolicy {
    fn needs_prompt(self, name: &str, input: &Value) -> bool {
        if !matches!(name, "edit_file" | "bash") {
            return false;
        }
        match self {
            Self::AllowAll => false,
            Self::Auto => {
                name == "bash"
                    && tools::is_destructive_command(
                        input.get("command").and_then(Value::as_str).unwrap_or(""),
                    )
            }
        }
    }
}

#[derive(Debug)]
pub enum AgentEvent {
    TextDelta(String),
    ReasoningDelta(String),
    ToolStart {
        id: String,
        name: String,
        description: String,
        input: Value,
    },
    ToolResult {
        id: String,
        name: String,
        output: String,
        is_error: bool,
        diff: Option<String>,
    },
    PermissionRequest {
        tool: String,
        description: String,
        pattern: String,
        reply: oneshot::Sender<PermissionReply>,
    },
    Metrics(ResponseMetrics),
    MessageComplete {
        message: Message,
        reasoning: Option<String>,
        interrupted: bool,
    },
    Notice {
        text: String,
        tone: crate::tui_theme::Tone,
    },
    Finished {
        interrupted: bool,
        ok: bool,
    },
}

#[derive(Clone, Debug)]
pub struct Budget {
    pub max_tokens: Option<u64>,
    pub max_usd: Option<f64>,
    pub spent_tokens: u64,
    pub spent_usd: f64,
}

impl Budget {
    pub fn parse(value: &str) -> Result<Self> {
        let value = value.trim();
        if let Some(dollars) = value.strip_prefix('$') {
            let limit: f64 = dollars
                .parse()
                .map_err(|_| AccordError::invalid("Budget must be token count or $amount"))?;
            if limit <= 0.0 {
                return Err(AccordError::invalid("Budget must be positive"));
            }
            Ok(Self {
                max_tokens: None,
                max_usd: Some(limit),
                spent_tokens: 0,
                spent_usd: 0.0,
            })
        } else {
            let limit: u64 = value
                .parse()
                .map_err(|_| AccordError::invalid("Budget must be token count or $amount"))?;
            if limit == 0 {
                return Err(AccordError::invalid("Budget must be positive"));
            }
            Ok(Self {
                max_tokens: Some(limit),
                max_usd: None,
                spent_tokens: 0,
                spent_usd: 0.0,
            })
        }
    }

    pub fn empty() -> Self {
        Self {
            max_tokens: None,
            max_usd: None,
            spent_tokens: 0,
            spent_usd: 0.0,
        }
    }

    pub fn exceeded(&self) -> bool {
        self.max_tokens
            .is_some_and(|limit| self.spent_tokens >= limit)
            || self.max_usd.is_some_and(|limit| self.spent_usd >= limit)
    }

    pub fn add(&mut self, tokens: u64, cost: Option<f64>) {
        self.spent_tokens = self.spent_tokens.saturating_add(tokens);
        if let Some(cost) = cost {
            self.spent_usd += cost;
        }
    }
}

pub struct AgentRun {
    pub model: ModelRef,
    pub connection_id: String,
    pub system: String,
    pub messages: Vec<Message>,
    pub cwd: PathBuf,
    pub role: String,
    pub turn: u64,
    pub read_only: bool,
    pub allowed_tools: Option<Vec<String>>,
    pub permission_policy: PermissionPolicy,
    pub session: Option<Arc<SessionLog>>,
    pub config: AppConfig,
    pub config_store: Option<Arc<ConfigStore>>,
    pub todos: Arc<Mutex<Vec<TodoItem>>>,
    pub budget: Arc<Mutex<Budget>>,
    pub max_output_tokens: u32,
    pub timeout_ms: u64,
    pub max_iterations: usize,
    pub temperature: Option<f32>,
}

pub struct AgentResult {
    pub messages: Vec<Message>,
    pub text: String,
    pub reasoning: String,
    pub interrupted: bool,
    pub total_metrics: Vec<ResponseMetrics>,
}

pub fn base_system_prompt(cwd: &str, extra: Option<&str>) -> String {
    let memory = std::fs::read_to_string(PathBuf::from(cwd).join(".agent.md"))
        .ok()
        .map(|text| truncate_text(&text, 16 * 1024))
        .unwrap_or_default();
    let mut system = format!(
        "You are AccordCode, a terminal coding agent working in {cwd}.\n\
         Use the available tools to inspect and modify files. Prefer read_file with line ranges over dumping whole files.\n\
         Use edit_file for targeted search-replace changes; do not rewrite whole files when a small edit suffices.\n\
         Use todo_write to keep a concise task list.\n\
         Tool calls must follow the provided JSON schemas. Continue working until the task is complete, then answer clearly."
    );
    if !memory.trim().is_empty() {
        system.push_str("\n\nProject memory (.agent.md):\n");
        system.push_str(&memory);
    }
    if let Some(extra) = extra.filter(|value| !value.trim().is_empty()) {
        system.push_str("\n\n");
        system.push_str(extra);
    }
    system
}

fn truncate_text(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let end = text
        .char_indices()
        .take_while(|(index, _)| *index <= limit)
        .last()
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    format!("{}…\n[truncated]", &text[..end])
}

/// Runs the shared agent loop (streaming -> tool calls -> tool results -> repeat).
pub async fn run(
    transport: &HttpModelTransport<SecretToolStore>,
    mut run: AgentRun,
    cancellation: Cancellation,
    events: &mut (dyn FnMut(AgentEvent) -> Result<()> + Send),
) -> Result<AgentResult> {
    let runtime = ToolRuntime {
        root: run.cwd.clone(),
        todos: Arc::clone(&run.todos),
        read_only: run.read_only,
    };
    let all_tools = tools::definitions();
    let tools_for_model: Vec<ToolDefinition> = all_tools
        .into_iter()
        .filter(|tool| tool_enabled(&run, &tool.name))
        .collect();

    let mut messages = std::mem::take(&mut run.messages);
    let mut full_text = String::new();
    let mut final_text = String::new();
    let mut full_reasoning = String::new();
    let mut total_metrics = Vec::new();
    let mut interrupted = false;
    let mut warned_80 = false;
    let context_window = run.config.context_window.max(1000);

    let mut iteration = 0;
    loop {
        iteration += 1;
        if iteration > run.max_iterations {
            events(AgentEvent::Notice {
                text: format!(
                    "Stopped after {} tool iterations without a final answer.",
                    run.max_iterations
                ),
                tone: crate::tui_theme::Tone::Warning,
            })?;
            break;
        }
        if cancellation.is_cancelled() {
            interrupted = true;
            break;
        }
        {
            let budget = run.budget.lock().unwrap();
            if budget.exceeded() {
                events(AgentEvent::Notice {
                    text: "Budget exhausted; stopping.".to_owned(),
                    tone: crate::tui_theme::Tone::Warning,
                })?;
                break;
            }
        }
        let estimated_context = estimate_tokens(&messages, Some(&run.system));
        let ratio = estimated_context as f64 / context_window as f64;
        if ratio >= 0.8 && !warned_80 {
            warned_80 = true;
            events(AgentEvent::Notice {
                text: format!(
                    "Context is at {:.0}% ({}/{} estimated tokens). Use /compact or /clear soon.",
                    ratio * 100.0,
                    estimated_context,
                    context_window
                ),
                tone: crate::tui_theme::Tone::Warning,
            })?;
        }
        if ratio >= 0.95 {
            match compact_messages(
                transport,
                &run.model,
                &messages,
                &run.todos,
                (),
                cancellation.clone(),
            )
            .await
            {
                Ok((summary, keep)) => {
                    events(AgentEvent::Notice {
                        text: format!(
                            "Context above 95%: compacted history to {} messages.",
                            keep.len()
                        ),
                        tone: crate::tui_theme::Tone::Warning,
                    })?;
                    messages = keep.clone();
                    if let Some(session) = &run.session {
                        let todos = run.todos.lock().unwrap().clone();
                        let _ = session.append(&SessionEvent::Compaction {
                            turn: run.turn,
                            summary: summary.clone(),
                            messages: keep,
                            todos,
                        });
                    }
                }
                Err(error) => {
                    events(AgentEvent::Notice {
                        text: format!(
                            "Automatic compaction failed: {}",
                            clean_text(&error.message)
                        ),
                        tone: crate::tui_theme::Tone::Warning,
                    })?;
                    let keep = deterministic_compact(&messages);
                    messages = keep;
                }
            }
        }
        let request = NormalizedRequest {
            model: run.model.clone(),
            system: Some(run.system.clone()),
            messages: messages.clone(),
            tools: tools_for_model.clone(),
            limits: RequestLimits {
                max_output_tokens: run.max_output_tokens,
                timeout_ms: run.timeout_ms,
            },
            temperature: run.temperature,
        };
        let started = Instant::now();
        let mut first_token: Option<Instant> = None;
        let mut last_token: Option<Instant> = None;
        let mut output_chars = 0u64;
        let mut usage_from_gateway: Option<Usage> = None;
        let mut finish_reason = FinishReason::Stop;
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut tool_calls: std::collections::BTreeMap<u32, (String, String, String)> =
            std::collections::BTreeMap::new();
        let mut stream_error: Option<AccordError> = None;

        let stream_result = transport
            .stream(&request, cancellation.clone(), &mut |event| {
                match event {
                    StreamEvent::TextDelta { text: delta, .. } => {
                        let now = Instant::now();
                        if first_token.is_none() {
                            first_token = Some(now);
                        }
                        last_token = Some(now);
                        output_chars = output_chars.saturating_add(delta.chars().count() as u64);
                        text.push_str(&delta);
                        events(AgentEvent::TextDelta(delta))?;
                    }
                    StreamEvent::ReasoningDelta { text: delta, .. } => {
                        let now = Instant::now();
                        if first_token.is_none() {
                            first_token = Some(now);
                        }
                        last_token = Some(now);
                        output_chars = output_chars.saturating_add(delta.chars().count() as u64);
                        reasoning.push_str(&delta);
                        events(AgentEvent::ReasoningDelta(delta))?;
                    }
                    StreamEvent::ToolStart {
                        block_index,
                        id,
                        name,
                    } => {
                        let now = Instant::now();
                        if first_token.is_none() {
                            first_token = Some(now);
                        }
                        last_token = Some(now);
                        let entry = tool_calls
                            .entry(block_index)
                            .or_insert_with(|| (String::new(), String::new(), String::new()));
                        entry.0 = id;
                        entry.1 = name;
                    }
                    StreamEvent::ToolInputDelta {
                        block_index,
                        partial_json,
                    } => {
                        let entry = tool_calls
                            .entry(block_index)
                            .or_insert_with(|| (String::new(), String::new(), String::new()));
                        output_chars =
                            output_chars.saturating_add(partial_json.chars().count() as u64);
                        entry.2.push_str(&partial_json);
                    }
                    StreamEvent::ToolEnd { .. } => {}
                    StreamEvent::Usage(usage) => usage_from_gateway = Some(usage),
                    StreamEvent::Finished(reason) => finish_reason = reason,
                    StreamEvent::Error(error) => {
                        stream_error = Some(error.clone());
                        return Err(error);
                    }
                    StreamEvent::Cancelled => {
                        return Err(AccordError {
                            kind: ErrorKind::Cancelled,
                            message: "Operation cancelled".to_owned(),
                        });
                    }
                }
                Ok(())
            })
            .await;

        let cancelled = cancellation.is_cancelled()
            || stream_result
                .as_ref()
                .is_err_and(|error| error.kind == ErrorKind::Cancelled);
        if cancelled {
            interrupted = true;
        }
        if let Some(error) = stream_error
            && error.kind != ErrorKind::Cancelled
        {
            return Err(error);
        }
        if let Err(error) = &stream_result
            && error.kind != ErrorKind::Cancelled
        {
            return Err(error.clone());
        }

        let mut estimated = usage_from_gateway.is_none();
        let mut usage = usage_from_gateway.unwrap_or_else(|| Usage {
            input_tokens: estimate_tokens(&messages, Some(&run.system)),
            output_tokens: output_chars.div_ceil(4),
            cached_input_tokens: 0,
            cache_write_tokens: 0,
        });
        if usage.input_tokens == 0 {
            usage.input_tokens = estimate_tokens(&messages, Some(&run.system));
            estimated = true;
        }
        if usage.output_tokens == 0 && output_chars > 0 {
            usage.output_tokens = output_chars.div_ceil(4);
            estimated = true;
        }
        let ttft_ms = first_token
            .map(|time| time.saturating_duration_since(started).as_millis() as u64)
            .unwrap_or_else(|| started.elapsed().as_millis() as u64);
        let decode_ms = match (first_token, last_token) {
            (Some(first), Some(last)) if last > first => {
                last.duration_since(first).as_millis() as u64
            }
            (Some(_), Some(_)) if usage.output_tokens > 0 => 1,
            _ => 0,
        };
        let tps = if decode_ms > 0 {
            usage.output_tokens as f64 / (decode_ms as f64 / 1000.0)
        } else {
            0.0
        };
        let price = price_for(&run, &run.model.model_id);
        let cost = usage_cost(&usage, price.as_ref());
        let mut metrics = ResponseMetrics::new(
            ttft_ms,
            decode_ms,
            usage.input_tokens,
            usage.output_tokens,
            tps,
            run.model.model_id.clone(),
            run.role.clone(),
            cost,
            estimated,
        );
        metrics.cached_input_tokens = usage.cached_input_tokens;
        metrics.cache_write_tokens = usage.cache_write_tokens;
        {
            let mut budget = run.budget.lock().unwrap();
            budget.add(usage.input_tokens.saturating_add(usage.output_tokens), cost);
        }
        total_metrics.push(metrics.clone());
        if let Some(session) = &run.session {
            let _ = session.append(&SessionEvent::UsageRecord {
                turn: run.turn,
                metrics: metrics.clone(),
            });
        }
        events(AgentEvent::Metrics(metrics))?;
        full_text.push_str(&text);
        if !text.trim().is_empty() {
            final_text = text.clone();
        }
        if !reasoning.is_empty() {
            if !full_reasoning.is_empty() {
                full_reasoning.push_str("\n\n");
            }
            full_reasoning.push_str(&reasoning);
        }

        let calls: Vec<(u32, String, String, Value)> = tool_calls
            .into_iter()
            .filter(|(_, (id, name, _))| !id.is_empty() && !name.is_empty())
            .map(|(index, (id, name, arguments))| {
                let input = if arguments.trim().is_empty() {
                    json!({})
                } else {
                    serde_json::from_str(&arguments).unwrap_or_else(|_| json!({"_raw": arguments}))
                };
                (index, id, name, input)
            })
            .collect();

        let mut assistant_blocks = Vec::new();
        let mut assistant_text = text.clone();
        if cancelled && assistant_text.is_empty() && calls.is_empty() && !reasoning.is_empty() {
            assistant_text = String::new();
        }
        if !assistant_text.is_empty() {
            assistant_blocks.push(ContentBlock::Text {
                text: assistant_text.clone(),
            });
        }
        for (_, id, name, input) in &calls {
            assistant_blocks.push(ContentBlock::ToolUse {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            });
        }
        if !assistant_blocks.is_empty() {
            let message = Message {
                role: MessageRole::Assistant,
                content: assistant_blocks,
            };
            messages.push(message.clone());
            if let Some(session) = &run.session {
                let _ = session.append(&SessionEvent::AssistantMessage {
                    turn: run.turn,
                    message: message.clone(),
                    reasoning: (!reasoning.is_empty()).then(|| reasoning.clone()),
                    interrupted: cancelled,
                });
            }
            events(AgentEvent::MessageComplete {
                message,
                reasoning: (!reasoning.is_empty()).then_some(reasoning.clone()),
                interrupted: cancelled,
            })?;
        }
        if cancelled {
            if let Some(session) = &run.session {
                let _ = session.append(&SessionEvent::Interrupted {
                    turn: run.turn,
                    partial: full_text.clone(),
                });
            }
            break;
        }
        if calls.is_empty() {
            let _ = finish_reason;
            break;
        } else {
            let mut needs_followup = false;
            for (_, id, name, input) in calls {
                if cancellation.is_cancelled() {
                    interrupted = true;
                    break;
                }
                needs_followup = true;
                let description = tools::description_for(&name, &input);
                events(AgentEvent::ToolStart {
                    id: id.clone(),
                    name: name.clone(),
                    description: description.clone(),
                    input: input.clone(),
                })?;
                if let Some(session) = &run.session {
                    let _ = session.append(&SessionEvent::ToolCall {
                        turn: run.turn,
                        id: id.clone(),
                        name: name.clone(),
                        input: input.clone(),
                    });
                }
                let outcome = if !tools::TOOL_NAMES.contains(&name.as_str()) {
                    tools::ToolOutcome {
                        output: format!(
                            "Unknown tool: {name}. Available tools: {}",
                            tools::TOOL_NAMES.join(", ")
                        ),
                        is_error: true,
                        diff: None,
                        files_changed: Vec::new(),
                    }
                } else if !tool_enabled(&run, &name) {
                    tools::ToolOutcome {
                        output: format!("Tool {name} is not available in the current mode"),
                        is_error: true,
                        diff: None,
                        files_changed: Vec::new(),
                    }
                } else {
                    let permitted = check_permission(
                        &mut run,
                        &name,
                        &description,
                        &input,
                        &cancellation,
                        events,
                    )
                    .await?;
                    if !permitted {
                        tools::ToolOutcome {
                            output: format!("Permission denied for tool {name}"),
                            is_error: true,
                            diff: None,
                            files_changed: Vec::new(),
                        }
                    } else {
                        let hook_block = run_hooks(
                            &run.config.hooks,
                            "pre_tool",
                            &name,
                            &input,
                            &run.cwd,
                            cancellation.clone(),
                        )
                        .await;
                        match hook_block {
                            Err(error) => tools::ToolOutcome {
                                output: format!(
                                    "Blocked by pre_tool hook: {}",
                                    clean_text(&error.message)
                                ),
                                is_error: true,
                                diff: None,
                                files_changed: Vec::new(),
                            },
                            Ok(()) => {
                                let outcome = tools::execute(
                                    &runtime,
                                    &name,
                                    &input,
                                    &cancellation,
                                    &run.config,
                                )
                                .await;
                                let _ = run_hooks(
                                    &run.config.hooks,
                                    "post_tool",
                                    &name,
                                    &input,
                                    &run.cwd,
                                    Cancellation::default(),
                                )
                                .await;
                                outcome
                            }
                        }
                    }
                };
                if let Some(session) = &run.session {
                    let _ = session.append(&SessionEvent::ToolResult {
                        turn: run.turn,
                        id: id.clone(),
                        name: name.clone(),
                        output: outcome.output.clone(),
                        is_error: outcome.is_error,
                        diff: outcome.diff.clone(),
                    });
                }
                let todos = run.todos.lock().unwrap().clone();
                if name == "todo_write"
                    && let Some(session) = &run.session
                {
                    let _ = session.append(&SessionEvent::Todo {
                        turn: run.turn,
                        todos: todos.clone(),
                    });
                }
                events(AgentEvent::ToolResult {
                    id: id.clone(),
                    name: name.clone(),
                    output: outcome.output.clone(),
                    is_error: outcome.is_error,
                    diff: outcome.diff.clone(),
                })?;
                messages.push(Message {
                    role: MessageRole::User,
                    content: vec![ContentBlock::ToolResult {
                        tool_use_id: id.clone(),
                        content: outcome.output,
                        is_error: outcome.is_error,
                    }],
                });
                if cancellation.is_cancelled() {
                    interrupted = true;
                    break;
                }
            }
            if interrupted {
                if let Some(session) = &run.session {
                    let _ = session.append(&SessionEvent::Interrupted {
                        turn: run.turn,
                        partial: full_text.clone(),
                    });
                }
                break;
            }
            if !needs_followup {
                break;
            }
        }
    }

    events(AgentEvent::Finished {
        interrupted,
        ok: !interrupted,
    })?;
    Ok(AgentResult {
        messages,
        text: if final_text.is_empty() {
            full_text
        } else {
            final_text
        },
        reasoning: full_reasoning,
        interrupted,
        total_metrics,
    })
}

fn price_for(run: &AgentRun, model_id: &str) -> Option<Price> {
    crate::pricing::resolve_price(&run.config.prices, &run.connection_id, model_id)
}

fn tool_enabled(run: &AgentRun, name: &str) -> bool {
    tools::TOOL_NAMES.contains(&name)
        && run
            .allowed_tools
            .as_ref()
            .is_none_or(|allowed| allowed.iter().any(|allowed| allowed == name))
        && (!run.read_only || !matches!(name, "edit_file" | "bash"))
}

async fn check_permission(
    run: &mut AgentRun,
    name: &str,
    description: &str,
    input: &Value,
    cancellation: &Cancellation,
    events: &mut (dyn FnMut(AgentEvent) -> Result<()> + Send),
) -> Result<bool> {
    if run
        .config
        .permissions
        .deny
        .iter()
        .any(|rule| rule_matches(rule, name, input))
    {
        return Ok(false);
    }
    if run
        .config
        .permissions
        .allow
        .iter()
        .any(|rule| rule_matches(rule, name, input))
    {
        return Ok(true);
    }
    if !run.permission_policy.needs_prompt(name, input) {
        return Ok(true);
    }
    let pattern = permission_pattern(name, input);
    let (sender, receiver) = oneshot::channel();
    events(AgentEvent::PermissionRequest {
        tool: name.to_owned(),
        description: description.to_owned(),
        pattern: pattern.clone(),
        reply: sender,
    })?;
    let reply = tokio::select! {
        biased;
        _ = wait_cancel(cancellation) => return Ok(false),
        reply = receiver => reply.map_err(|_| AccordError::invalid("Permission prompt closed"))?,
    };
    match reply {
        PermissionReply::Allow => Ok(true),
        PermissionReply::Deny => Ok(false),
        PermissionReply::AllowAlways => {
            run.config.permissions.allow.push(pattern);
            if let Some(store) = &run.config_store {
                let _ = store.save(&run.config);
            }
            Ok(true)
        }
        PermissionReply::DenyAlways => {
            run.config.permissions.deny.push(pattern);
            if let Some(store) = &run.config_store {
                let _ = store.save(&run.config);
            }
            Ok(false)
        }
    }
}

async fn wait_cancel(cancellation: &Cancellation) {
    while !cancellation.is_cancelled() {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

async fn run_hooks(
    hooks: &[HookConfig],
    event: &str,
    tool: &str,
    input: &Value,
    cwd: &std::path::Path,
    cancellation: Cancellation,
) -> Result<()> {
    for hook in hooks.iter().filter(|hook| hook.event == event) {
        if !hooks_match(&hook.matcher, tool) {
            continue;
        }
        let timeout = std::time::Duration::from_millis(hook.timeout_ms.clamp(100, 600_000));
        let child = tokio::process::Command::new("bash")
            .arg("-lc")
            .arg(&hook.command)
            .current_dir(cwd)
            .env("ACCORDCODE_HOOK_EVENT", event)
            .env("ACCORDCODE_TOOL", tool)
            .env("ACCORDCODE_TOOL_INPUT", input.to_string())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|error| AccordError::invalid(format!("Hook spawn failed: {error}")))?;
        let pid = child.id();
        let mut child = child;
        let status = tokio::select! {
            biased;
            _ = wait_cancel(&cancellation) => {
                if let Some(pid) = pid {
                    let _ = nix::sys::signal::killpg(
                        nix::unistd::Pid::from_raw(pid as i32),
                        nix::sys::signal::Signal::SIGKILL,
                    );
                }
                let _ = child.kill().await;
                return Err(AccordError {
                    kind: ErrorKind::Cancelled,
                    message: "Hook cancelled".to_owned(),
                });
            }
            status = tokio::time::timeout(timeout, child.wait()) => {
                match status {
                    Ok(Ok(status)) => status,
                    Ok(Err(_)) => return Err(AccordError::invalid("Hook wait failed")),
                    Err(_) => {
                        let _ = child.kill().await;
                        return Err(AccordError::invalid("Hook timed out"));
                    }
                }
            }
        };
        if event == "pre_tool" && !status.success() {
            return Err(AccordError::invalid(format!(
                "hook exited with status {}",
                status.code().unwrap_or(-1)
            )));
        }
    }
    Ok(())
}

fn hooks_match(matcher: &str, tool: &str) -> bool {
    matcher == "*" || matcher == tool || matcher.split(',').any(|part| part.trim() == tool)
}

pub async fn compact_messages(
    transport: &HttpModelTransport<SecretToolStore>,
    model: &ModelRef,
    messages: &[Message],
    todos: &Arc<Mutex<Vec<TodoItem>>>,
    _context: (),
    cancellation: Cancellation,
) -> Result<(String, Vec<Message>)> {
    let keep_count = messages.len().min(6);
    let split = messages.len().saturating_sub(keep_count);
    if split == 0 {
        return Ok((
            "History is already short; nothing to compact.".to_owned(),
            messages.to_vec(),
        ));
    }
    let older = &messages[..split];
    let mut transcript = String::new();
    for message in older {
        for block in &message.content {
            match block {
                ContentBlock::Text { text } => {
                    transcript.push_str(match message.role {
                        MessageRole::User => "USER: ",
                        MessageRole::Assistant => "ASSISTANT: ",
                    });
                    transcript.push_str(text);
                    transcript.push('\n');
                }
                ContentBlock::ToolUse { name, input, .. } => {
                    transcript.push_str(&format!(
                        "TOOL_CALL {name}: {}\n",
                        truncate_text(&input.to_string(), 800)
                    ));
                }
                ContentBlock::ToolResult { content, .. } => {
                    transcript.push_str(&format!("TOOL_RESULT: {}\n", truncate_text(content, 800)));
                }
            }
        }
    }
    let transcript = truncate_text(&transcript, 80_000);
    let todo_text = todos
        .lock()
        .unwrap()
        .iter()
        .map(|todo| format!("[{}] {}", todo.status, todo.content))
        .collect::<Vec<_>>()
        .join("\n");
    let prompt = format!(
        "Summarize the earlier conversation for continuation. Keep decisions, file paths, commands, open issues and user preferences. Be concise but concrete.\n\nTODO LIST:\n{todo_text}\n\nCONVERSATION:\n{transcript}"
    );
    let request = NormalizedRequest {
        model: model.clone(),
        system: Some(
            "You summarize coding-agent conversation history. Return plain text only.".to_owned(),
        ),
        messages: vec![Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text { text: prompt }],
        }],
        tools: Vec::new(),
        limits: RequestLimits {
            max_output_tokens: 1200,
            timeout_ms: 120_000,
        },
        temperature: None,
    };
    let mut summary = String::new();
    let result = transport
        .stream(&request, cancellation, &mut |event| {
            if let StreamEvent::TextDelta { text, .. } = event {
                summary.push_str(&text);
            }
            Ok(())
        })
        .await;
    if result.is_err() || summary.trim().is_empty() {
        let summary = deterministic_summary(older, todos);
        let mut kept = Vec::new();
        kept.push(Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: format!("[Earlier conversation summary]\n{summary}"),
            }],
        });
        kept.extend_from_slice(&messages[split..]);
        return Ok((summary, kept));
    }
    let mut kept = Vec::new();
    kept.push(Message {
        role: MessageRole::User,
        content: vec![ContentBlock::Text {
            text: format!("[Earlier conversation summary]\n{}", summary.trim()),
        }],
    });
    kept.extend_from_slice(&messages[split..]);
    Ok((summary, kept))
}

fn deterministic_summary(messages: &[Message], todos: &Arc<Mutex<Vec<TodoItem>>>) -> String {
    let mut summary = String::from("Deterministic history summary:\n");
    let mut users = 0usize;
    for message in messages {
        for block in &message.content {
            if let ContentBlock::Text { text } = block
                && message.role == MessageRole::User
            {
                users += 1;
                if users <= 5 {
                    summary.push_str(&format!("- User: {}\n", truncate_text(text, 300)));
                }
            }
        }
    }
    let todos = todos.lock().unwrap();
    if !todos.is_empty() {
        summary.push_str("Todos:\n");
        for todo in todos.iter() {
            summary.push_str(&format!("- [{}] {}\n", todo.status, todo.content));
        }
    }
    summary
}

fn deterministic_compact(messages: &[Message]) -> Vec<Message> {
    let keep = messages.len().min(6);
    let split = messages.len().saturating_sub(keep);
    let mut result = Vec::new();
    let mut note = String::from("[Earlier conversation truncated due to context limit]\n");
    for message in &messages[..split] {
        for block in &message.content {
            if let ContentBlock::Text { text } = block {
                note.push_str(&format!(
                    "{:?}: {}\n",
                    message.role,
                    truncate_text(text, 200)
                ));
            }
        }
    }
    result.push(Message {
        role: MessageRole::User,
        content: vec![ContentBlock::Text { text: note }],
    });
    result.extend_from_slice(&messages[split..]);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn permission_policy_prompts_only_for_destructive_auto_commands() {
        assert!(!PermissionPolicy::Auto.needs_prompt("read_file", &json!({"path": "a"})));
        assert!(!PermissionPolicy::Auto.needs_prompt("edit_file", &json!({"path": "a"})));
        assert!(!PermissionPolicy::Auto.needs_prompt("bash", &json!({"command": "cargo test"})));
        assert!(PermissionPolicy::Auto.needs_prompt("bash", &json!({"command": "rm -rf build"})));
        assert!(
            !PermissionPolicy::AllowAll.needs_prompt("bash", &json!({"command": "rm -rf build"}))
        );
    }
}
