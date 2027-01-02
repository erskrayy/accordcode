//! Agent Client Protocol (ACP) stdio JSON-RPC adapter.
//!
//! Speaks newline-delimited JSON-RPC 2.0 over stdio and reuses the same
//! `Platform` runner as the local HTTP API. No second agent core exists here.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use accordcode_domain::{AccordError, Result};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use tokio::sync::{mpsc, oneshot};

use super::runner::{Platform, PromptOptions, Role, RunMode, RunState};
use crate::tools::{Sandbox, ToolAccess};

const PROTOCOL_VERSION: u64 = 1;

struct AcpState {
    platform: Arc<Platform>,
    writer: mpsc::Sender<String>,
    next_id: AtomicU64,
    pending_responses: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    sessions: Mutex<HashSet<String>>,
}

impl AcpState {
    fn send(&self, value: Value) {
        let line = format!("{value}\n");
        let _ = self.writer.try_send(line);
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn respond(&self, id: Value, result: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn error(&self, id: Value, code: i64, message: &str) {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": code, "message": message}
        }));
    }

    fn next_request_id(&self) -> String {
        format!(
            "accord-acp-{}",
            self.next_id.fetch_add(1, Ordering::Relaxed) + 1
        )
    }
}

fn known_session(state: &AcpState, session_id: &str) -> bool {
    state.sessions.lock().unwrap().contains(session_id)
}

async fn wait_for_response(
    state: &AcpState,
    rpc_id: &str,
    mut rx: oneshot::Receiver<Value>,
    run: Option<&RunState>,
    permission_id: &str,
) -> Option<Value> {
    let deadline = tokio::time::sleep(Duration::from_secs(300));
    tokio::pin!(deadline);
    let result = loop {
        if run.is_none_or(|run| {
            run.cancel.is_cancelled() || !run.pending.lock().unwrap().contains_key(permission_id)
        }) {
            break None;
        }
        tokio::select! {
            biased;
            _ = &mut deadline => break None,
            response = &mut rx => break response.ok(),
            _ = tokio::time::sleep(Duration::from_millis(25)) => {}
        }
    };
    state.pending_responses.lock().unwrap().remove(rpc_id);
    result
}

fn handle_initialize(params: &Value) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_u64)
        .unwrap_or(PROTOCOL_VERSION);
    let version = if requested == PROTOCOL_VERSION {
        requested
    } else {
        PROTOCOL_VERSION
    };
    json!({
        "protocolVersion": version,
        "agentCapabilities": {
            "loadSession": true,
            "promptCapabilities": {
                "image": false,
                "audio": false,
                "embeddedContext": false
            },
            "mcpCapabilities": {
                "http": false,
                "sse": false
            }
        },
        "authMethods": [],
        "agentInfo": {
            "name": "accordcode",
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}

fn prompt_text(params: &Value) -> std::result::Result<String, String> {
    let blocks = params
        .get("prompt")
        .and_then(Value::as_array)
        .ok_or_else(|| "Expected prompt array".to_owned())?;
    let mut parts = Vec::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("text") {
            return Err("Only text prompt blocks are supported".to_owned());
        }
        let text = block
            .get("text")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| "Empty prompt text block".to_owned())?;
        parts.push(text.to_owned());
    }
    if parts.is_empty() {
        return Err("Prompt must not be empty".to_owned());
    }
    let text = parts.join("\n");
    if text.len() > 32 * 1024 {
        return Err("Prompt exceeds 32 KiB".to_owned());
    }
    Ok(text)
}

fn spawn_prompt(state: Arc<AcpState>, id: Value, session_id: String, text: String) {
    tokio::spawn(async move {
        if !known_session(&state, &session_id) {
            state.error(id, -32602, "Unknown sessionId; call session/new first");
            return;
        }
        let hub = state.platform.hub(&session_id);
        let mut events = hub.subscribe();
        let started = state
            .platform
            .start_prompt(
                &session_id,
                text,
                Role::Admin,
                PromptOptions {
                    mode: RunMode::Write,
                    model: None,
                    connection_id: None,
                    budget: crate::agent::Budget::empty(),
                    question_ui: false,
                    reasoning_effort: None,
                },
            )
            .await;
        let started = match started {
            Ok(value) => value,
            Err(error) => {
                state.error(id, -32603, &error.message);
                return;
            }
        };
        let prompt_id = started["prompt_id"].as_str().unwrap_or_default().to_owned();
        let run_state = state.platform.running(&session_id);
        let mut last_id = 0u64;
        let stop_reason = loop {
            let events_batch = match events.recv().await {
                Ok(event) => vec![event],
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => hub.since(last_id),
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    break "cancelled".to_owned();
                }
            };
            let mut done: Option<String> = None;
            for event in events_batch {
                if event.id <= last_id {
                    continue;
                }
                last_id = event.id;
                let value = &event.value;
                if let Some(event_prompt) = value.get("prompt_id").and_then(Value::as_str)
                    && event_prompt != prompt_id.as_str()
                {
                    continue;
                }
                match value
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                {
                    "text_delta" => {
                        let text = value
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        state.notify(
                            "session/update",
                            json!({
                                "sessionId": session_id,
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": text}
                                }
                            }),
                        );
                    }
                    "reasoning_delta" => {
                        if value["vendor_live_only"] == true {
                            continue;
                        }
                        let text = value
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        state.notify(
                            "session/update",
                            json!({
                                "sessionId": session_id,
                                "update": {
                                    "sessionUpdate": "agent_thought_chunk",
                                    "content": {"type": "text", "text": text}
                                }
                            }),
                        );
                    }
                    "tool_start" => {
                        let tool_call_id = acp_tool_id(&prompt_id, value, "id");
                        let name = value.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let description = value
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        state.notify(
                            "session/update",
                            json!({
                                "sessionId": session_id,
                                "update": {
                                    "sessionUpdate": "tool_call",
                                    "toolCallId": tool_call_id,
                                    "title": if description.is_empty() { name.to_owned() } else { format!("{name}: {description}") },
                                    "kind": tool_kind(name),
                                    "status": "in_progress",
                                    "rawInput": value.get("input").cloned().unwrap_or(Value::Null)
                                }
                            }),
                        );
                    }
                    "tool_result" => {
                        let tool_call_id = acp_tool_id(&prompt_id, value, "id");
                        let is_error = value
                            .get("is_error")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let output = value
                            .get("output")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let diff = value.get("diff").cloned().unwrap_or(Value::Null);
                        state.notify(
                            "session/update",
                            json!({
                                "sessionId": session_id,
                                "update": {
                                    "sessionUpdate": "tool_call_update",
                                    "toolCallId": tool_call_id,
                                    "status": if is_error { "failed" } else { "completed" },
                                    "content": [
                                        {"type": "content", "content": {"type": "text", "text": output}}
                                    ],
                                    "rawOutput": {
                                        "isError": is_error,
                                        "diff": diff,
                                        "durationMs": value.get("duration_ms").cloned().unwrap_or(Value::Null)
                                    }
                                }
                            }),
                        );
                    }
                    "permission_request" => {
                        let request_id = value
                            .get("request_id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let tool = value.get("tool").and_then(Value::as_str).unwrap_or("tool");
                        let description = value
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        // Update the original call rather than inventing a
                        // second tool entry for its approval dialog.
                        let tool_call_id = acp_tool_id(&prompt_id, value, "call_id");
                        state.notify(
                            "session/update",
                            json!({
                                "sessionId": session_id,
                                "update": {
                                    "sessionUpdate": "tool_call_update",
                                    "toolCallId": tool_call_id,
                                    "status": "pending"
                                }
                            }),
                        );
                        let rpc_id = state.next_request_id();
                        // Register before publishing; an immediate client reply
                        // must not be lost between send and receiver creation.
                        let (tx, rx) = oneshot::channel();
                        state
                            .pending_responses
                            .lock()
                            .unwrap()
                            .insert(rpc_id.clone(), tx);
                        let mut options = vec![
                            json!({"optionId": "allow", "name": "Allow", "kind": "allow_once"}),
                            json!({"optionId": "deny", "name": "Deny", "kind": "reject_once"}),
                        ];
                        if !crate::tools::is_mcp_tool(tool) {
                            options.insert(1, json!({"optionId": "allow_always", "name": "Always allow", "kind": "allow_always"}));
                            options.push(json!({"optionId": "deny_always", "name": "Always deny", "kind": "reject_always"}));
                        }
                        state.send(json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "method": "session/request_permission",
                            "params": {
                                "sessionId": session_id,
                                "toolCall": {
                                    "toolCallId": tool_call_id,
                                    "title": description,
                                    "kind": tool_kind(tool),
                                    "status": "pending"
                                },
                                "options": options
                            }
                        }));
                        let response = wait_for_response(
                            &state,
                            &rpc_id,
                            rx,
                            run_state.as_deref(),
                            &request_id,
                        )
                        .await;
                        let reply = permission_reply(response.as_ref());
                        let accepted = run_state
                            .as_ref()
                            .is_some_and(|run| run.resolve_permission(&request_id, reply));
                        state.notify(
                            "session/update",
                            json!({
                                "sessionId": session_id,
                                "update": {
                                    "sessionUpdate": "tool_call_update",
                                    "toolCallId": tool_call_id,
                                    "status": if accepted && matches!(reply, crate::agent::PermissionReply::Allow | crate::agent::PermissionReply::AllowAlways) {
                                        "in_progress"
                                    } else { "failed" }
                                }
                            }),
                        );
                    }
                    "finished" => {
                        let interrupted = value
                            .get("interrupted")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        done = Some(if interrupted { "cancelled" } else { "end_turn" }.to_owned());
                    }
                    "error"
                        if value
                            .get("cancelled")
                            .and_then(Value::as_bool)
                            .unwrap_or(false) =>
                    {
                        done = Some("cancelled".to_owned());
                    }
                    _ => {}
                }
            }
            if let Some(reason) = done {
                break reason;
            }
        };
        state.respond(id, json!({"stopReason": stop_reason}));
    });
}

fn permission_reply(response: Option<&Value>) -> crate::agent::PermissionReply {
    use crate::agent::PermissionReply;
    let outcome = response
        .and_then(|value| value.get("result"))
        .and_then(|result| result.get("outcome"));
    match outcome {
        Some(outcome) if outcome.get("outcome").and_then(Value::as_str) == Some("selected") => {
            match outcome.get("optionId").and_then(Value::as_str) {
                Some("allow") => PermissionReply::Allow,
                Some("allow_always") => PermissionReply::AllowAlways,
                Some("deny_always") => PermissionReply::DenyAlways,
                _ => PermissionReply::Deny,
            }
        }
        _ => PermissionReply::Deny,
    }
}

fn acp_tool_id(prompt_id: &str, value: &Value, field: &str) -> String {
    let response_index = value["response_index"].as_u64().unwrap_or(0);
    let id = value[field].as_str().unwrap_or_default();
    format!("{prompt_id}:{response_index}:{id}")
}

fn tool_kind(name: &str) -> &'static str {
    match name {
        "read_file" | "read_files" | "file_outline" | "file_stat" | "git_inspect" | "glob"
        | "list" | "grep" => "read",
        "edit_file" | "write_file" | "apply_patch" | "delete_file" | "move_file" => "edit",
        "bash" => "execute",
        "web_search" | "web_fetch" => "fetch",
        "todo_write" => "think",
        _ => "other",
    }
}

fn replay_history(state: &AcpState, session_id: &str) {
    let Ok(detail) = state.platform.session_detail(session_id) else {
        return;
    };
    if let Some(messages) = detail.get("messages").and_then(Value::as_array) {
        for message in messages {
            let role = message
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let content = message
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if content.is_empty() {
                continue;
            }
            let update = match role {
                "user" => "user_message_chunk",
                "assistant" => "agent_message_chunk",
                _ => continue,
            };
            state.notify(
                "session/update",
                json!({
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": update,
                        "content": {"type": "text", "text": content}
                    }
                }),
            );
        }
    }
}

async fn dispatch_request(state: Arc<AcpState>, id: Value, method: String, params: Value) {
    match method.as_str() {
        "initialize" => {
            state.respond(id, handle_initialize(&params));
        }
        "authenticate" => {
            state.respond(id, json!({}));
        }
        "session/new" => {
            let cwd = params
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let canonical = std::fs::canonicalize(cwd).ok();
            if canonical.as_ref() != Some(&state.platform.cwd) {
                state.error(
                    id,
                    -32602,
                    "cwd must match the AccordCode process working directory",
                );
                return;
            }
            match state.platform.create_session(None, None, None) {
                Ok((session_id, _meta)) => {
                    state.sessions.lock().unwrap().insert(session_id.clone());
                    state.respond(id, json!({"sessionId": session_id}));
                }
                Err(error) => state.error(id, -32603, &error.message),
            }
        }
        "session/load" => {
            let session_id = params
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let cwd = params
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let canonical = std::fs::canonicalize(cwd).ok();
            if canonical.as_ref() != Some(&state.platform.cwd) {
                state.error(
                    id,
                    -32602,
                    "cwd must match the AccordCode process working directory",
                );
                return;
            }
            match state.platform.session_detail(&session_id) {
                Ok(_) => {
                    state.sessions.lock().unwrap().insert(session_id.clone());
                    replay_history(&state, &session_id);
                    state.respond(id, json!({}));
                }
                Err(error) => state.error(id, -32602, &error.message),
            }
        }
        "session/prompt" => {
            let session_id = params
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            match prompt_text(&params) {
                Ok(text) => spawn_prompt(state, id, session_id, text),
                Err(message) => state.error(id, -32602, &message),
            }
        }
        "session/cancel" => {
            let session_id = params
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(run) = state.platform.running(session_id) {
                run.cancel_and_deny();
            }
            state.respond(id, json!({}));
        }
        "session/close" => {
            let session_id = params
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            state.sessions.lock().unwrap().remove(session_id);
            if let Some(run) = state.platform.running(session_id) {
                run.cancel_and_deny();
            }
            state.respond(id, json!({}));
        }
        _ => state.error(id, -32601, "Method not found"),
    }
}

fn handle_message(state: &Arc<AcpState>, line: &str) {
    let message: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => {
            state.error(Value::Null, -32700, "Parse error");
            return;
        }
    };
    let Some(object) = message.as_object() else {
        state.error(Value::Null, -32600, "Invalid Request");
        return;
    };
    let id = object.get("id").cloned();
    if let Some(method) = object.get("method").and_then(Value::as_str) {
        let params = object.get("params").cloned().unwrap_or_else(|| json!({}));
        match id {
            Some(id) => {
                let state = Arc::clone(state);
                let method = method.to_owned();
                tokio::spawn(async move {
                    dispatch_request(state, id, method, params).await;
                });
            }
            None => {
                // Notification: only session/cancel has an effect and needs no response.
                if method == "session/cancel" {
                    let session_id = params
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if let Some(run) = state.platform.running(session_id) {
                        run.cancel_and_deny();
                    }
                } else if method == "initialized" || method == "session/set_mode" {
                    // accepted no-op notifications
                }
            }
        }
    } else if let Some(id) = id {
        // Response to a server-initiated request (session/request_permission).
        let key = id_key(&id);
        let sender = state.pending_responses.lock().unwrap().remove(&key);
        if let Some(sender) = sender {
            let _ = sender.send(message);
        }
    }
}

fn id_key(id: &Value) -> String {
    match id {
        Value::String(value) => value.clone(),
        other => other.to_string(),
    }
}

/// Runs the ACP stdio adapter until stdin closes.
pub async fn run(platform: Arc<Platform>) -> Result<()> {
    let (writer_tx, mut writer_rx) = mpsc::channel::<String>(256);
    std::thread::spawn(move || {
        let mut stdout = std::io::stdout();
        while let Some(line) = writer_rx.blocking_recv() {
            if stdout.write_all(line.as_bytes()).is_err() || stdout.flush().is_err() {
                break;
            }
        }
    });
    let state = Arc::new(AcpState {
        platform,
        writer: writer_tx,
        next_id: AtomicU64::new(0),
        pending_responses: Mutex::new(HashMap::new()),
        sessions: Mutex::new(HashSet::new()),
    });
    let (line_tx, mut line_rx) = mpsc::channel::<String>(128);
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(line) => {
                    if line_tx.blocking_send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    while let Some(line) = line_rx.recv().await {
        if line.trim().is_empty() {
            continue;
        }
        handle_message(&state, line.trim());
    }
    state.platform.shutdown().await;
    Ok(())
}

struct AcpOptions {
    storage: PathBuf,
    cwd: PathBuf,
    access: ToolAccess,
}

fn parse_platform_options(args: &[String]) -> Result<Option<AcpOptions>> {
    let mut storage = None;
    let mut cwd = None;
    let mut access = ToolAccess::default();
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        let (key, inline) = match arg.split_once('=') {
            Some((key, value)) => (key, Some(value.to_owned())),
            None => (arg, None),
        };
        let mut index_ref = index;
        let mut value = || -> Result<String> {
            if let Some(value) = inline.clone() {
                return Ok(value);
            }
            index_ref += 1;
            args.get(index_ref)
                .cloned()
                .ok_or_else(|| AccordError::invalid(format!("{key} requires a value")))
        };
        match key {
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(None);
            }
            "--storage" => storage = Some(PathBuf::from(value()?)),
            "--cwd" => cwd = Some(PathBuf::from(value()?)),
            "--sandbox" => {
                access.sandbox = Some(match value()?.as_str() {
                    "read-only" => Sandbox::ReadOnly,
                    "workspace-write" => Sandbox::WorkspaceWrite,
                    _ => {
                        return Err(AccordError::invalid(
                            "--sandbox expects read-only or workspace-write",
                        ));
                    }
                });
            }
            "--no-network" => access.no_network = true,
            "--add-dir" => access.extra_dirs.push(PathBuf::from(value()?)),
            other => {
                return Err(AccordError::invalid(format!(
                    "Unknown acp option: {other}. Use --help"
                )));
            }
        }
        index = index_ref + 1;
    }
    let storage = match storage {
        Some(storage) => storage,
        None => crate::terminal::default_storage()?,
    };
    let cwd = match cwd {
        Some(cwd) => cwd,
        None => std::env::current_dir()
            .map_err(|_| AccordError::invalid("Cannot resolve current directory"))?,
    };
    Ok(Some(AcpOptions {
        storage,
        cwd,
        access,
    }))
}

pub fn usage() -> &'static str {
    "Usage: accordcode acp [--storage DIR] [--cwd DIR] [--sandbox read-only|workspace-write] [--no-network]
Runs the Agent Client Protocol (ACP) JSON-RPC adapter over stdin/stdout.
Methods: initialize, session/new, session/load, session/prompt, session/cancel, session/close.
This command is intended to be launched by an ACP-compatible editor integration."
}

/// CLI entrypoint for `accordcode acp`.
pub async fn command(args: &[String]) -> Result<()> {
    let Some(options) = parse_platform_options(args)? else {
        return Ok(());
    };
    let platform = Arc::new(Platform::open(options.storage, options.cwd, options.access).await?);
    run(platform).await
}
