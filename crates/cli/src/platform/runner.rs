use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use accordcode_connections::SecretToolStore;
use accordcode_domain::{
    AccordError, Cancellation, ConnectionProfile, ConnectionStore, ContentBlock, ErrorKind,
    ModelRef, ReasoningEffort, Result,
};
use accordcode_gateway::HttpModelTransport;
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast, oneshot};

use crate::{
    agent::{self, AgentEvent, AgentRun, Budget, PermissionPolicy, PermissionReply},
    config::{AppConfig, ConfigStore},
    connections::{self, Store},
    models,
    session::{SessionEvent, SessionLog, SessionMeta, SessionState, SessionStore, unix_seconds},
    terminal::clean_text,
    tools,
};

pub const API_VERSION: &str = "v1";
pub const SERVER_NAME: &str = "accordcode";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunMode {
    Plan,
    #[cfg(feature = "council")]
    Council,
    #[cfg(feature = "council")]
    CouncilWrite,
    Write,
    Auto,
}

pub struct PromptOptions {
    pub mode: RunMode,
    pub model: Option<String>,
    pub connection_id: Option<String>,
    pub budget: Budget,
    pub question_ui: bool,
    pub reasoning_effort: Option<ReasoningEffort>,
}

impl RunMode {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            #[cfg(feature = "council")]
            "council" => Ok(Self::Council),
            #[cfg(feature = "council")]
            "council-write" => Ok(Self::CouncilWrite),
            "plan" => Ok(Self::Plan),
            "write" => Ok(Self::Write),
            "auto" => Ok(Self::Auto),
            other => Err(AccordError::invalid(format!(
                "Unknown mode '{other}'; expected plan, write or auto"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            #[cfg(feature = "council")]
            Self::Council => "council",
            #[cfg(feature = "council")]
            Self::CouncilWrite => "council-write",
            Self::Plan => "plan",
            Self::Write => "write",
            Self::Auto => "auto",
        }
    }
}

/// A retained event with a monotonically increasing per-session sequence id.
#[derive(Clone, Debug)]
pub struct SequencedEvent {
    pub id: u64,
    pub value: Value,
}

struct HubInner {
    next_id: u64,
    buffer: VecDeque<SequencedEvent>,
}

const EVENT_BUFFER_LIMIT: usize = 2000;

#[derive(Clone)]
pub struct EventHub {
    /// Serializes brief changes to this session's preferences, model and run slot.
    /// Never held across an await or while a generation is in flight.
    pub mutation: Arc<Mutex<()>>,
    compacting: Arc<AtomicBool>,
    inner: Arc<Mutex<HubInner>>,
    sender: broadcast::Sender<SequencedEvent>,
    notify: Arc<Notify>,
}

impl Default for EventHub {
    fn default() -> Self {
        let (sender, _) = broadcast::channel(512);
        Self {
            mutation: Arc::default(),
            compacting: Arc::default(),
            inner: Arc::new(Mutex::new(HubInner {
                next_id: 1,
                buffer: VecDeque::new(),
            })),
            sender,
            notify: Arc::new(Notify::new()),
        }
    }
}

impl EventHub {
    pub fn publish(&self, event: Value) {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.next_id;
        inner.next_id += 1;
        inner.buffer.push_back(SequencedEvent {
            id,
            value: event.clone(),
        });
        while inner.buffer.len() > EVENT_BUFFER_LIMIT {
            inner.buffer.pop_front();
        }
        // ACP consumes broadcasts directly; keep sends ordered with the
        // sequence allocation so a concurrent timeout cannot skip an event.
        let _ = self.sender.send(SequencedEvent { id, value: event });
        drop(inner);
        self.notify.notify_waiters();
    }

    /// Keep live DeepSeek previews in the bounded process-only SSE buffer
    /// until the next user prompt, never normal session history.
    fn clear_vendor_previews(&self) {
        self.inner
            .lock()
            .unwrap()
            .buffer
            .retain(|event| event.value["vendor_live_only"] != true);
    }

    pub fn since(&self, since: u64) -> Vec<SequencedEvent> {
        let inner = self.inner.lock().unwrap();
        inner
            .buffer
            .iter()
            .filter(|event| event.id > since)
            .cloned()
            .collect()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SequencedEvent> {
        self.sender.subscribe()
    }

    pub fn notify(&self) -> Arc<Notify> {
        Arc::clone(&self.notify)
    }
}

pub struct PendingPermission {
    pub call_id: String,
    pub response_index: u64,
    pub sender: Option<oneshot::Sender<PermissionReply>>,
}

#[derive(Default)]
pub struct ToolState {
    pub id: String,
    pub response_index: u64,
    pub name: String,
    pub status: String,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    pub is_error: bool,
    pub duration_ms: Option<u64>,
}

pub struct RunState {
    hub: EventHub,
    pub prompt_id: String,
    pub cancel: Cancellation,
    pub done: Arc<AtomicBool>,
    pub pending: Mutex<HashMap<String, PendingPermission>>,
    pub questions: Option<Arc<crate::question::QuestionChannel>>,
    pub tools: Mutex<Vec<ToolState>>,
    pub started_at: u64,
    pub turn: u64,
    pub mode: RunMode,
    // Only the owning local desktop's runs are eligible for native notifications.
    notify_desktop_owner: bool,
}

impl RunState {
    pub fn resolve_permission(&self, request_id: &str, reply: PermissionReply) -> bool {
        let mut pending = self.pending.lock().unwrap();
        // A concurrent cancel must never authorize an untouched pending tool.
        if self.cancel.is_cancelled() || self.done.load(Ordering::Acquire) {
            return false;
        }
        let Some(mut entry) = pending.remove(request_id) else {
            return false;
        };
        let ok = entry
            .sender
            .take()
            .is_some_and(|sender| sender.send(reply).is_ok());
        self.set_tool_status(
            entry.response_index,
            &entry.call_id,
            if ok { "running" } else { "unconfirmed" },
        );
        self.hub.publish(json!({
            "type": "permission_resolved",
            "prompt_id": self.prompt_id,
            "request_id": request_id,
            "call_id": entry.call_id,
            "response_index": entry.response_index,
            "accepted": ok,
        }));
        ok
    }

    pub fn cancel_and_deny(&self) {
        let mut pending = self.pending.lock().unwrap();
        self.cancel.cancel();
        self.dismiss_pending(&mut pending);
        if let Some(questions) = &self.questions {
            questions.dismiss("cancelled");
        }
    }

    fn set_tool_status(&self, response_index: u64, id: &str, status: &str) {
        if let Some(tool) = self.tools.lock().unwrap().iter_mut().rev().find(|tool| {
            tool.id == id
                && tool.response_index == response_index
                && matches!(tool.status.as_str(), "running" | "pending")
        }) {
            tool.status = status.to_owned();
        }
    }

    fn dismiss_pending(&self, pending: &mut HashMap<String, PendingPermission>) {
        for (request_id, mut entry) in pending.drain() {
            if let Some(sender) = entry.sender.take() {
                let _ = sender.send(PermissionReply::Deny);
            }
            self.set_tool_status(
                entry.response_index,
                &entry.call_id,
                if self.cancel.is_cancelled() {
                    "cancelled"
                } else {
                    "unconfirmed"
                },
            );
            self.hub.publish(json!({
                "type": "permission_resolved",
                "prompt_id": self.prompt_id,
                "request_id": request_id,
                "call_id": entry.call_id,
                "response_index": entry.response_index,
                "accepted": false,
            }));
        }
    }
}

pub struct Platform {
    pub storage: PathBuf,
    pub cwd: PathBuf,
    pub config: Arc<ConfigStore>,
    pub store: Arc<Store>,
    pub sessions: SessionStore,
    pub transport: Arc<HttpModelTransport<SecretToolStore>>,
    hubs: Mutex<HashMap<String, EventHub>>,
    runs: Mutex<HashMap<String, Arc<RunState>>>,
    notification_completions: Mutex<VecDeque<String>>,
    started: Instant,
}

/// Information about the authenticated caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    Admin,
    Device {
        id: String,
        name: String,
        file_access: bool,
    },
}

pub fn validate_session_name(value: &str) -> Result<&str> {
    let name = value.trim();
    if name.is_empty() || name.chars().count() > 120 || name.chars().any(char::is_control) {
        return Err(AccordError::invalid(
            "Session name must contain 1–120 printable characters",
        ));
    }
    Ok(name)
}

impl Platform {
    pub async fn open(storage: PathBuf, cwd: PathBuf, access: tools::ToolAccess) -> Result<Self> {
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&storage)
                .map_err(|_| AccordError::invalid("Cannot create storage directory"))?;
        }
        let storage = std::fs::canonicalize(&storage)
            .map_err(|_| AccordError::invalid("Cannot resolve storage directory"))?;
        let cwd = std::fs::canonicalize(&cwd)
            .map_err(|_| AccordError::invalid("Workspace directory does not exist"))?;
        if !cwd.is_dir() {
            return Err(AccordError::invalid("Workspace must be a directory"));
        }
        std::env::set_current_dir(&cwd)
            .map_err(|_| AccordError::invalid("Cannot enter workspace directory"))?;
        let mut config = ConfigStore::open(&storage)?;
        config.access = access;
        config.access.prepare()?;
        let store = Arc::new(connections::Store::open(
            &storage,
            SecretToolStore::default(),
        )?);
        let transport = Arc::new(HttpModelTransport::new(Arc::clone(&store))?);
        // Full-access tool results may contain outside-project data. They
        // must not become visible to paired clients after a restricted restart.
        let session_storage = if config.access.full_access {
            storage.join("owner-full-access")
        } else {
            storage.clone()
        };
        let sessions = SessionStore::open(&session_storage)?;
        Ok(Self {
            storage,
            cwd,
            config: Arc::new(config),
            store,
            sessions,
            transport,
            hubs: Mutex::new(HashMap::new()),
            runs: Mutex::new(HashMap::new()),
            notification_completions: Mutex::new(VecDeque::new()),
            started: Instant::now(),
        })
    }

    pub fn uptime_seconds(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    pub fn load_config(&self) -> Result<AppConfig> {
        self.config.load_for(&self.cwd)
    }

    pub fn hub(&self, session_id: &str) -> EventHub {
        let mut hubs = self.hubs.lock().unwrap();
        hubs.entry(session_id.to_owned()).or_default().clone()
    }

    pub fn running(&self, session_id: &str) -> Option<Arc<RunState>> {
        self.runs.lock().unwrap().get(session_id).cloned()
    }

    pub(super) fn active_run_modes(&self) -> Vec<&'static str> {
        self.runs
            .lock()
            .unwrap()
            .values()
            .map(|run| run.mode.as_str())
            .collect()
    }

    pub(super) fn with_idle_runs<T>(&self, action: impl FnOnce() -> Result<T>) -> Result<T> {
        let active = self.runs.lock().unwrap();
        if !active.is_empty() {
            return Err(AccordError::invalid(
                "Finish or stop active tasks before changing permission rules",
            ));
        }
        action()
    }

    /// Metadata-only, bounded native desktop notification snapshot. Never
    /// return transcript text, tool names, requests, questions or credentials.
    pub fn notification_status(&self) -> Value {
        let current: Vec<_> = self
            .runs
            .lock()
            .unwrap()
            .values()
            .filter(|run| run.notify_desktop_owner)
            .take(128)
            .cloned()
            .collect();
        let attention: Vec<_> = current
            .iter()
            .filter(|run| {
                !run.done.load(Ordering::Acquire)
                    && !run.cancel.is_cancelled()
                    && (!run.pending.lock().unwrap().is_empty()
                        || run
                            .questions
                            .as_ref()
                            .is_some_and(|q| q.snapshot().is_some()))
            })
            .map(|run| &run.prompt_id)
            .collect();
        let completed = self.notification_completions.lock().unwrap();
        json!({"attention": attention, "completed": &*completed})
    }

    fn note_notification_completion(&self, run: &RunState, interrupted: bool, ok: bool) {
        if !run.notify_desktop_owner || interrupted || !ok {
            return;
        }
        let mut completed = self.notification_completions.lock().unwrap();
        if !completed.contains(&run.prompt_id) {
            if completed.len() >= 128 {
                completed.pop_front();
            }
            completed.push_back(run.prompt_id.clone());
        }
    }

    pub async fn shutdown(&self) {
        let runs: Vec<_> = self.runs.lock().unwrap().values().cloned().collect();
        for run in runs {
            run.cancel_and_deny();
        }
        for _ in 0..200 {
            if self.runs.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    fn selected_profile(&self) -> Result<ConnectionProfile> {
        let id = self
            .store
            .selected_connection()?
            .ok_or_else(|| AccordError {
                kind: ErrorKind::NotFound,
                message: "Select a connection first".to_owned(),
            })?;
        self.store
            .get(&id)?
            .ok_or_else(|| AccordError::invalid("The selected connection no longer exists"))
    }

    pub fn connections_snapshot(&self) -> Result<Value> {
        let active = self.store.selected_connection()?;
        let list = self.store.list()?;
        let mut connections = Vec::new();
        let reasoning_default = self.load_config()?.reasoning_effort;
        for profile in list {
            let overrides = self.store.model_overrides(&profile.id)?;
            let mut models = Vec::new();
            for model in models::cache_models(&profile) {
                models.push(json!({
                    "id": model.id,
                    "display_name": model.display_name,
                    "context_window": model.context_window,
                    "free": model.free,
                    "reasoning_efforts": if overrides.get(&model.id).and_then(|m| m.reasoning)==Some(false) {
                        &[ReasoningEffort::Auto][..]
                    } else { accordcode_gateway::reasoning_efforts(&profile,&model.id) },
                }));
            }
            connections.push(json!({
                "id": profile.id.as_str(),
                "name": profile.name,
                "protocol": profile.protocol,
                "auth_kind": accordcode_gateway::plan_lease::kind(&profile.auth),
                "signed_in": accordcode_gateway::plan_lease::signed_in(&profile.auth),
                "active": active.as_ref() == Some(&profile.id),
                "default_model": profile.model_ids.first(),
                "model_ids": profile.model_ids,
                "models": models,
            }));
        }
        Ok(
            json!({"connections": connections, "active_connection": active.map(|id| id.as_str().to_owned()), "reasoning_default": reasoning_default}),
        )
    }

    fn is_current_workspace(&self, cwd: &str) -> bool {
        let recorded = Path::new(cwd);
        recorded == self.cwd
            || (recorded.is_absolute()
                && std::fs::canonicalize(recorded).is_ok_and(|path| path == self.cwd))
    }

    pub fn list_sessions(
        &self,
        archived: bool,
        current_workspace_only: bool,
    ) -> Result<Vec<SessionMeta>> {
        let mut sessions = self.sessions.list_by_archive(archived)?;
        if current_workspace_only {
            sessions.retain(|meta| self.is_current_workspace(&meta.cwd));
        }
        sessions.sort_by_key(|meta| (!meta.pinned, std::cmp::Reverse(meta.updated_at)));
        Ok(sessions)
    }

    pub fn create_session(
        &self,
        name: Option<&str>,
        connection_id: Option<&str>,
        model: Option<&str>,
    ) -> Result<(String, SessionMeta)> {
        let name = name.map(validate_session_name).transpose()?;
        let profile = match connection_id {
            Some(id) => {
                let id = accordcode_domain::ConnectionId::try_from(id.to_owned())?;
                self.store
                    .get(&id)?
                    .ok_or_else(|| AccordError::invalid("Unknown connection ID"))?
            }
            None => self.selected_profile()?,
        };
        let model_id = match model {
            Some(model) => {
                if profile.model_ids.contains(&model.to_owned())
                    || profile
                        .model_cache
                        .as_ref()
                        .is_some_and(|cache| cache.models.iter().any(|entry| entry.id == model))
                {
                    model.to_owned()
                } else {
                    return Err(AccordError::invalid("Unknown model for connection"));
                }
            }
            None => profile
                .model_ids
                .first()
                .cloned()
                .ok_or_else(|| AccordError::invalid("The connection has no models"))?,
        };
        let id = crate::session::new_session_id();
        let log = self.sessions.create(
            &id,
            &self.cwd.to_string_lossy(),
            profile.id.as_str(),
            &model_id,
        )?;
        drop(log);
        if let Some(name) = name {
            self.sessions
                .update_preferences(&id, Some(Some(name.to_owned())), None)?;
        }
        let (_, state) = self.sessions.load(&id)?;
        let meta = self.sessions.metadata(&state)?;
        Ok((id, meta))
    }

    pub fn session_detail(&self, id: &str) -> Result<Value> {
        // Match the transcript and run slot across prompt acceptance and completion.
        let hub = self.hub(id);
        let _mutation = hub.mutation.lock().unwrap();
        let (_, state) = self.sessions.load(id)?;
        let meta = self.sessions.metadata(&state)?;
        let running = self.running(id);
        let messages = transcript_messages(&state);
        let cost = super::extensions::public_usage(&state.metrics);
        let context = self.context_info(&state);
        Ok(json!({
            "session": meta.public_json(),
            "id": state.id,
            "cwd": state.cwd,
            "connection_id": state.connection_id,
            "model": state.model,
            "turn": state.turn,
            "messages": messages,
            "todos": state.todos,
            "cost": {
                "input_tokens": cost["input_tokens"],
                "output_tokens": cost["output_tokens"],
                "cached_input_tokens": cost["cached_input_tokens"],
                "total_usd": null,
                "known": false,
                "calculated_total_usd": cost["calculated_cost_usd"],
                "local_input_bytes": cost["local_input_bytes"],
                "local_output_chars": cost["local_output_chars"],
            },
            "context": context,
            "compacting": hub.compacting.load(Ordering::Acquire),
            "running": running.as_ref().map(|run| json!({
                "prompt_id": run.prompt_id,
                "mode": run.mode.as_str(),
                "started_at": run.started_at,
                "turn": run.turn,
                "pending_permissions": run.pending.lock().unwrap().keys().cloned().collect::<Vec<_>>(),
                "pending_question": run.questions.as_ref().and_then(|q| q.snapshot()),
            })),
        }))
    }

    fn context_info(&self, state: &SessionState) -> Value {
        let connection =
            accordcode_domain::ConnectionId::try_from(state.connection_id.clone()).ok();
        let profile = connection.and_then(|id| self.store.get(&id).ok().flatten());
        let metric = profile
            .as_ref()
            .and_then(|profile| state.reported_context_metric(profile.id.as_str(), &state.model));
        let usage = state.reported_context_usage(&state.connection_id, &state.model);
        let fallback = self
            .load_config()
            .map(|config| config.context_window)
            .unwrap_or_else(|_| AppConfig::default().context_window);
        let (limit, verified) = profile
            .as_ref()
            .map(|profile| models::context_window(profile, &state.model, fallback))
            .unwrap_or((fallback, false));
        json!({
            "used_tokens": usage,
            "input_tokens": metric.and_then(|m| m.exact_input_tokens()),
            "output_tokens": metric.and_then(|m| m.exact_output_tokens()),
            "cached_input_tokens": metric.and_then(|m|m.exact_cached_input_tokens()),
            "limit_tokens": verified.then_some(limit),
            "configured_limit_tokens": fallback,
            "local_history_bytes": serde_json::to_vec(&state.history).ok().map(|bytes| bytes.len()),
            "estimated": false,
            "limit_estimated": false,
            "message_count": state.history.len(),
            "tool_count": state.history.iter().flat_map(|m| &m.content)
                .filter(|block| matches!(block, ContentBlock::ToolUse { .. })).count(),
        })
    }

    /// Compact the active context, not the transcript. Optimistic validation
    /// protects against concurrent model changes, archive/delete and other
    /// sessions modifying history while the provider call is awaiting.
    pub async fn compact_session(&self, id: &str) -> Result<Value> {
        let hub = self.hub(id);
        struct ClearBusy(Arc<AtomicBool>);
        impl Drop for ClearBusy {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let (state, profile, _busy) = {
            let _mutation = hub.mutation.lock().unwrap();
            if self.running(id).is_some() || hub.compacting.load(Ordering::Acquire) {
                return Err(AccordError::invalid(
                    "Stop the active generation or compaction first",
                ));
            }
            let (_, state) = self.sessions.load(id)?;
            if !self.is_current_workspace(&state.cwd) || self.sessions.is_archived(id)? {
                return Err(AccordError::invalid(
                    "Open this active session's workspace before compacting",
                ));
            }
            if self.sessions.metadata(&state)?.has_council {
                return Err(AccordError::invalid(
                    "Historical Council sessions cannot be modified",
                ));
            }
            let profile = self
                .store
                .get(&accordcode_domain::ConnectionId::try_from(
                    state.connection_id.clone(),
                )?)?
                .ok_or_else(|| AccordError::invalid("Session connection unavailable"))?;
            hub.compacting.store(true, Ordering::Release);
            (state, profile, ClearBusy(hub.compacting.clone()))
        };
        let model = ModelRef {
            connection_id: profile.id,
            model_id: state.model.clone(),
        };
        let todos = Arc::new(Mutex::new(state.todos.clone()));
        let (summary, kept) = agent::compact_messages(
            &self.transport,
            &model,
            &state.history,
            &todos,
            (),
            Cancellation::default(),
        )
        .await?;
        let compacted = state.history.len().saturating_sub(kept.len());
        {
            let _mutation = hub.mutation.lock().unwrap();
            let (log, refreshed) = self.sessions.load(id)?;
            if refreshed.events.len() != state.events.len()
                || refreshed.model != state.model
                || refreshed.connection_id != state.connection_id
                || self.sessions.is_archived(id)?
                || self.running(id).is_some()
            {
                return Err(AccordError::invalid(
                    "Session changed during compaction; retry",
                ));
            }
            if kept != state.history {
                log.append(&SessionEvent::Compaction {
                    turn: state.turn,
                    summary,
                    messages: kept,
                    todos: state.todos,
                })?;
            }
        }
        // The transcript stays intact and can be exported after compaction.
        Ok(json!({"session_id": id, "compacted_messages": compacted}))
    }

    pub fn messages(&self, id: &str) -> Result<Value> {
        let (_, state) = self.sessions.load(id)?;
        Ok(json!({"session_id": id, "messages": transcript_messages(&state)}))
    }

    pub fn tools_status(&self, id: &str) -> Result<Value> {
        let config = self.load_config()?;
        let run = self.running(id);
        let (running, tools) = match &run {
            Some(run) => {
                let tools: Vec<Value> = run
                    .tools
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|tool| {
                        json!({
                            "id": tool.id,
                            "response_index": tool.response_index,
                            "name": tool.name,
                            "status": tool.status,
                            "started_at": tool.started_at,
                            "finished_at": tool.finished_at,
                            "is_error": tool.is_error,
                            "duration_ms": tool.duration_ms,
                        })
                    })
                    .collect();
                (
                    json!({
                        "prompt_id": run.prompt_id,
                        "mode": run.mode.as_str(),
                        "started_at": run.started_at,
                    }),
                    tools,
                )
            }
            None => (Value::Null, Vec::new()),
        };
        Ok(json!({
            "session_id": id,
            "running": running,
            "tools": tools,
            "permissions": {
                "allow": config.permissions.allow,
                "deny": config.permissions.deny,
            },
            "available_tools": tools::TOOL_NAMES,
            "access": {
                "sandbox": self.config.access.sandbox.map(|sandbox| match sandbox {
                    tools::Sandbox::ReadOnly => "read-only",
                    tools::Sandbox::WorkspaceWrite => "workspace-write",
                }),
                "no_network": self.config.access.no_network,
                "host_environment": self.config.access.host_environment,
                "desktop_environment": self.config.access.desktop_environment,
                "full_access": self.config.access.full_access,
            },
        }))
    }

    pub fn set_session_model(
        &self,
        id: &str,
        connection_id: Option<&str>,
        model: &str,
    ) -> Result<Value> {
        let (log, state) = self.sessions.load(id)?;
        let connection_id = connection_id.unwrap_or(&state.connection_id);
        let cid = accordcode_domain::ConnectionId::try_from(connection_id.to_owned())?;
        let profile = self
            .store
            .get(&cid)?
            .ok_or_else(|| AccordError::invalid("Unknown connection ID"))?;
        if !(profile.model_ids.iter().any(|entry| entry == model)
            || profile
                .model_cache
                .as_ref()
                .is_some_and(|cache| cache.models.iter().any(|entry| entry.id == model)))
        {
            return Err(AccordError::invalid("Unknown model for connection"));
        }
        log.append(&SessionEvent::SessionStart {
            cwd: state.cwd.clone(),
            connection_id: connection_id.to_owned(),
            model: model.to_owned(),
            timestamp: state.created_at,
        })?;
        Ok(json!({"session_id": id, "connection_id": connection_id, "model": model}))
    }

    pub async fn start_prompt(
        self: &Arc<Self>,
        session_id: &str,
        prompt: String,
        role: Role,
        options: PromptOptions,
    ) -> Result<Value> {
        let PromptOptions {
            mode,
            model,
            connection_id,
            budget,
            question_ui,
            reasoning_effort,
        } = options;
        if prompt.trim().is_empty() {
            return Err(AccordError::invalid("Prompt must not be empty"));
        }
        if prompt.len() > 32 * 1024 {
            return Err(AccordError::invalid("Prompt exceeds 32 KiB"));
        }
        if mode != RunMode::Plan
            && matches!(
                role,
                Role::Device {
                    file_access: false,
                    ..
                }
            )
        {
            return Err(AccordError {
                kind: ErrorKind::Unsupported,
                message: "This device has no file access consent; only plan mode is allowed"
                    .to_owned(),
            });
        }
        let _existing = self.sessions.open_existing(session_id)?;
        let session_hub = self.hub(session_id);
        let _mutation = session_hub.mutation.lock().unwrap();
        if self.running(session_id).is_some() || session_hub.compacting.load(Ordering::Acquire) {
            return Err(AccordError::invalid(
                "A generation or compaction is already running for this session",
            ));
        }
        if self.sessions.is_archived(session_id)? {
            return Err(AccordError::invalid(
                "Restore this archived session before sending a prompt",
            ));
        }
        let (log, state) = self.sessions.load(session_id)?;
        // The agent always executes in this server's workspace, never the path
        // in an old transcript. Let users read that transcript but never write
        // to a different checkout under its name.
        if !self.is_current_workspace(&state.cwd) {
            return Err(AccordError::invalid(
                "Open this session's original workspace before sending a prompt",
            ));
        }
        #[cfg(feature = "council")]
        if matches!(mode, RunMode::Council | RunMode::CouncilWrite)
            && !state.checkpoints.is_empty()
            && !state
                .transcript
                .iter()
                .any(|entry| matches!(entry.kind, crate::session::TranscriptKind::Council { .. }))
        {
            return Err(AccordError::invalid("Start Council in a new session"));
        }
        let mut state = state;
        if let Some(model) = model {
            let connection = connection_id.as_deref().unwrap_or(&state.connection_id);
            self.set_session_model(session_id, Some(connection), &model)?;
            let (_, refreshed) = self.sessions.load(session_id)?;
            state = refreshed;
        } else if let Some(connection) = connection_id {
            self.set_session_model(session_id, Some(&connection), &state.model)?;
            let (_, refreshed) = self.sessions.load(session_id)?;
            state = refreshed;
        }
        let profile = self
            .store
            .get(&accordcode_domain::ConnectionId::try_from(
                state.connection_id.clone(),
            )?)?
            .ok_or_else(|| AccordError::invalid("The session connection no longer exists"))?;
        if !(profile.model_ids.iter().any(|entry| entry == &state.model)
            || profile
                .model_cache
                .as_ref()
                .is_some_and(|cache| cache.models.iter().any(|entry| entry.id == state.model)))
        {
            return Err(AccordError::invalid(
                "The session model is not configured for its connection",
            ));
        }
        if let Some(effort) = reasoning_effort {
            let overrides = self.store.model_overrides(&profile.id)?;
            if !accordcode_gateway::reasoning_efforts(&profile, &state.model).contains(&effort)
                || (effort != ReasoningEffort::Auto
                    && overrides.get(&state.model).and_then(|m| m.reasoning) == Some(false))
            {
                return Err(AccordError::invalid(
                    "Selected model does not support this reasoning effort",
                ));
            }
        }
        // Persist acceptance before publishing a run slot or returning HTTP 202.
        // SessionState::apply already appends this user message to history.
        let turn = state.turn + 1;
        let event = SessionEvent::UserMessage {
            turn,
            text: prompt.clone(),
            timestamp: unix_seconds(),
        };
        log.append(&event)?;
        state.apply(&event);
        let log = Arc::new(log);
        let hub = self.hub(session_id);
        hub.clear_vendor_previews();
        let prompt_id = format!("prompt-{}", random_hex());
        let cancel = Cancellation::default();
        let done = Arc::new(AtomicBool::new(false));
        // Explicit web capability plus the authenticated owner. ACP, remote
        // CLI, and paired devices never receive a tool they cannot answer.
        let questions = (question_ui
            && matches!(&role, Role::Admin)
            && matches!(mode, RunMode::Write | RunMode::Auto | RunMode::Plan))
        .then(|| {
            Arc::new(crate::question::QuestionChannel::new(
                session_id.to_owned(),
                prompt_id.clone(),
                cancel.clone(),
                done.clone(),
                hub.clone(),
                std::time::Duration::from_secs(self.question_timeout_seconds()),
            ))
        });
        let run_state = Arc::new(RunState {
            hub: hub.clone(),
            prompt_id,
            cancel,
            done,
            pending: Mutex::new(HashMap::new()),
            questions,
            tools: Mutex::new(Vec::new()),
            started_at: unix_seconds(),
            turn,
            mode,
            notify_desktop_owner: matches!(&role, Role::Admin)
                && self.config.access.desktop_environment,
        });
        self.runs
            .lock()
            .unwrap()
            .insert(session_id.to_owned(), Arc::clone(&run_state));
        let prompt_id = run_state.prompt_id.clone();
        let platform = Arc::clone(self);
        let owner_client = matches!(&role, Role::Admin);
        let session_key = session_id.to_owned();
        tokio::spawn(async move {
            let result = platform
                .run_prompt(
                    &session_key,
                    &prompt,
                    mode,
                    Arc::clone(&run_state),
                    hub.clone(),
                    state,
                    profile,
                    budget,
                    log,
                    owner_client,
                    reasoning_effort,
                )
                .await;
            // An observer of the terminal event must be able to start the next
            // prompt immediately; retire this run before publishing "finished".
            // The mutation guard prevents a new run interleaving this cleanup.
            let _mutation = hub.mutation.lock().unwrap();
            run_state.done.store(true, Ordering::Release);
            run_state.dismiss_pending(&mut run_state.pending.lock().unwrap());
            if let Some(questions) = &run_state.questions {
                questions.dismiss("closed");
            }
            platform.runs.lock().unwrap().remove(&session_key);
            match result {
                Ok((interrupted, ok, text)) => {
                    platform.note_notification_completion(&run_state, interrupted, ok);
                    hub.publish(json!({
                        "type": "finished",
                        "prompt_id": run_state.prompt_id,
                        "session_id": &session_key,
                        "interrupted": interrupted,
                        "ok": ok,
                        "text": text,
                    }));
                }
                Err(error) => {
                    let cancelled = error.kind == ErrorKind::Cancelled;
                    hub.publish(json!({
                        "type": "error",
                        "prompt_id": run_state.prompt_id,
                        "session_id": &session_key,
                        "kind": error.kind,
                        "message": clean_text(&error.message),
                        "cancelled": cancelled,
                    }));
                    hub.publish(json!({
                        "type": "finished",
                        "prompt_id": run_state.prompt_id,
                        "session_id": &session_key,
                        "interrupted": cancelled,
                        "ok": false,
                        "text": "",
                    }));
                }
            }
        });
        Ok(json!({
            "session_id": session_id,
            "prompt_id": prompt_id,
            "events_url": format!("/api/v1/sessions/{session_id}/events"),
            "mode": mode.as_str(),
            "turn": turn,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_prompt(
        &self,
        session_id: &str,
        _prompt: &str,
        mode: RunMode,
        run_state: Arc<RunState>,
        hub: EventHub,
        state: SessionState,
        profile: ConnectionProfile,
        budget: Budget,
        log: Arc<SessionLog>,
        owner_client: bool,
        reasoning_effort: Option<ReasoningEffort>,
    ) -> Result<(bool, bool, String)> {
        // Native desktop process flags express local owner consent, not
        // authorization for any paired device to use the same SSH agent.
        let plan = mode == RunMode::Plan;
        let prompt_store = if owner_client && !(plan && self.config.access.full_access) {
            Arc::clone(&self.config)
        } else {
            let mut restricted = ConfigStore::open(&self.storage)?;
            restricted.tool_limit = self.config.tool_limit.clone();
            restricted.access = self.config.access.restricted_for_remote_or_plan(plan);
            Arc::new(restricted)
        };
        let turn = state.turn;
        let messages = state.history.clone();
        let mut config = self.config.load_for(&self.cwd)?;
        if let Some(effort) = reasoning_effort {
            config.reasoning_effort = effort;
        }
        // Existing hooks are launched outside the tool PID/privilege boundary.
        // Full access requires an explicit grant for nonroutine shell operations;
        // automatic hook launch would violate that. Preserve their saved config.
        if self.config.access.full_access {
            config.hooks.clear();
        }
        let (window, _) = models::context_window(&profile, &state.model, config.context_window);
        config.context_window = window;
        let extra = (mode == RunMode::Plan).then(|| {
            "Plan mode: read-only. Inspect files with read_file/glob/grep, produce a concrete ordered plan and do not modify files or run shell commands.".to_owned()
        });
        let permission_policy = match mode {
            RunMode::Write => PermissionPolicy::ConfirmWrites,
            #[cfg(feature = "council")]
            RunMode::Council | RunMode::CouncilWrite => PermissionPolicy::ConfirmWrites,
            RunMode::Auto => PermissionPolicy::SafeAuto,
            RunMode::Plan => PermissionPolicy::AllowAll,
        };
        let read_only = mode == RunMode::Plan;
        let model = ModelRef {
            connection_id: profile.id.clone(),
            model_id: state.model.clone(),
        };
        let todos = Arc::new(Mutex::new(state.todos.clone()));
        let budget = Arc::new(Mutex::new(budget));
        let cancellation = run_state.cancel.clone();
        let permission_timeout = std::time::Duration::from_secs(self.permission_timeout_seconds());
        let prompt_id = run_state.prompt_id.clone();
        let session_owned = session_id.to_owned();
        let hub_for_cb = hub.clone();
        let run_for_cb = Arc::clone(&run_state);
        let mut reasoning_rate = crate::session::StreamRate::default();
        let mut response_index = 0u64;
        let mut callback = move |event: AgentEvent| -> Result<()> {
            match event {
                AgentEvent::TextDelta(text) => {
                    hub_for_cb.publish(json!({
                        "type": "text_delta",
                        "prompt_id": prompt_id,
                        "response_index": response_index,
                        "text": text,
                    }));
                }
                AgentEvent::VendorReasoningDelta(text) => {
                    if owner_client {
                        reasoning_rate.observe(&text, std::time::Instant::now());
                        hub_for_cb.publish(json!({
                            "type": "reasoning_delta",
                            "prompt_id": prompt_id,
                            "response_index": response_index,
                            "text": text,
                            "vendor_live_only": true,
                            "reasoning_chars_per_second": reasoning_rate.chars_per_second(),
                        }));
                    }
                }
                AgentEvent::ReasoningDelta(text) => {
                    reasoning_rate.observe(&text, std::time::Instant::now());
                    hub_for_cb.publish(json!({
                        "type": "reasoning_delta",
                        "prompt_id": prompt_id,
                        "response_index": response_index,
                        "text": text,
                        "reasoning_chars_per_second": reasoning_rate.chars_per_second(),
                    }));
                }
                AgentEvent::ToolStart {
                    id,
                    name,
                    description,
                    input,
                } => {
                    run_for_cb.tools.lock().unwrap().push(ToolState {
                        id: id.clone(),
                        response_index: response_index.saturating_sub(1),
                        name: name.clone(),
                        status: "running".to_owned(),
                        started_at: unix_seconds(),
                        finished_at: None,
                        is_error: false,
                        duration_ms: None,
                    });
                    hub_for_cb.publish(json!({
                        "type": "tool_start",
                        "prompt_id": prompt_id,
                        "response_index": response_index.saturating_sub(1),
                        "id": id,
                        "name": name,
                        "description": description,
                        "input": input,
                    }));
                }
                AgentEvent::ToolOutput { id, stream, text } => {
                    hub_for_cb.publish(json!({"type":"tool_output","prompt_id":prompt_id,"response_index":response_index.saturating_sub(1),"id":id,"name":"bash","stream":stream,"text":text}));
                }
                AgentEvent::ToolResult {
                    id,
                    name,
                    output,
                    is_error,
                    diff,
                    duration_ms,
                } => {
                    {
                        let mut tools = run_for_cb.tools.lock().unwrap();
                        if let Some(tool) = tools.iter_mut().rev().find(|tool| {
                            tool.id == id && tool.response_index == response_index.saturating_sub(1)
                        }) {
                            tool.status = if is_error { "error" } else { "done" }.to_owned();
                            tool.finished_at = Some(unix_seconds());
                            tool.is_error = is_error;
                            tool.duration_ms = duration_ms;
                        }
                    }
                    hub_for_cb.publish(json!({
                        "type": "tool_result",
                        "prompt_id": prompt_id,
                        "response_index": response_index.saturating_sub(1),
                        "id": id,
                        "name": name,
                        "output": output,
                        "is_error": is_error,
                        "diff": diff,
                        "duration_ms": duration_ms,
                    }));
                }
                AgentEvent::PermissionRequest {
                    call_id,
                    tool,
                    description,
                    pattern,
                    one_time,
                    reply,
                } => {
                    let request_id = format!("perm-{}", random_hex());
                    let mut pending = run_for_cb.pending.lock().unwrap();
                    if run_for_cb.cancel.is_cancelled() || run_for_cb.done.load(Ordering::Acquire) {
                        let _ = reply.send(PermissionReply::Deny);
                        return Ok(());
                    }
                    pending.insert(
                        request_id.clone(),
                        PendingPermission {
                            call_id: call_id.clone(),
                            response_index: response_index.saturating_sub(1),
                            sender: Some(reply),
                        },
                    );
                    run_for_cb.set_tool_status(
                        response_index.saturating_sub(1),
                        &call_id,
                        "pending",
                    );
                    hub_for_cb.publish(json!({
                        "type": "permission_request",
                        "prompt_id": prompt_id,
                        "session_id": session_owned,
                        "request_id": request_id,
                        "call_id": call_id,
                        "response_index": response_index.saturating_sub(1),
                        "tool": tool,
                        "description": description,
                        "pattern": pattern,
                        "one_time": one_time,
                    }));
                    drop(pending);
                    let pending = Arc::downgrade(&run_for_cb);
                    let request_id_for_timeout = request_id.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(permission_timeout).await;
                        if let Some(run) = pending.upgrade() {
                            run.resolve_permission(&request_id_for_timeout, PermissionReply::Deny);
                        }
                    });
                }
                AgentEvent::Metrics(metrics) => {
                    reasoning_rate = crate::session::StreamRate::default();
                    let value = metrics.public_json();
                    hub_for_cb.publish(json!({
                        "type": "metrics",
                        "prompt_id": prompt_id,
                        "response_index": response_index,
                        "metrics": value,
                    }));
                }
                AgentEvent::MessageComplete {
                    message,
                    reasoning,
                    interrupted,
                } => {
                    let mut text = String::new();
                    let mut tool_calls = Vec::new();
                    for block in &message.content {
                        match block {
                            ContentBlock::Text { text: part } => text.push_str(part),
                            ContentBlock::ToolUse { id, name, input } => {
                                tool_calls.push(json!({"id": id, "name": name, "input": input}))
                            }
                            _ => {}
                        }
                    }
                    hub_for_cb.publish(json!({
                        "type": "message_complete",
                        "prompt_id": prompt_id,
                        "response_index": response_index,
                        "text": text,
                        "reasoning": reasoning,
                        "tool_calls": tool_calls,
                        "interrupted": interrupted,
                    }));
                    response_index += 1;
                }
                AgentEvent::Notice { text, .. } => {
                    hub_for_cb.publish(json!({
                        "type": "notice",
                        "prompt_id": prompt_id,
                        "text": text,
                    }));
                }
                AgentEvent::Finished { interrupted, ok } => {
                    hub_for_cb.publish(json!({
                        "type": "agent_finished",
                        "prompt_id": prompt_id,
                        "interrupted": interrupted,
                        "ok": ok,
                    }));
                }
            }
            Ok(())
        };
        #[cfg(feature = "council")]
        if matches!(mode, RunMode::Council | RunMode::CouncilWrite) {
            use crate::council_engine::{CouncilEvent, CouncilMode, CouncilRequest, run_council};
            let request = CouncilRequest {
                task: _prompt.to_owned(),
                cwd: self.cwd.clone(),
                main_model: model,
                roles: config.roles.clone(),
                config,
                config_store: Some(Arc::clone(&prompt_store)),
                session: Some(log),
                turn,
                budget,
                whole_cancel: cancellation,
                phase_cancel: Arc::new(Mutex::new(None)),
                no_review: false,
                mode: if mode == RunMode::Council {
                    CouncilMode::Plan
                } else {
                    CouncilMode::Write
                },
                permission_policy,
            };
            let mut phase_started = None::<std::time::Instant>;
            let summary = run_council(&self.transport, request, &mut |event| {
                let mut value = match event {
                    CouncilEvent::Agent {event} => return callback(event),
                    CouncilEvent::PhaseStart {role,phase,model,read_only} => {
                        phase_started = Some(std::time::Instant::now());
                        json!({"type":"council_start","role":role,"phase":phase,"model":model,"read_only":read_only})
                    }
                    CouncilEvent::PhaseDone {role,phase,status,text,reasoning,metrics} => {
                        let elapsed_ms = phase_started.take().map(|start| start.elapsed().as_millis() as u64);
                        json!({"type":"council_done","role":role,"phase":phase,"status":status,"text":text,"reasoning":reasoning,"metrics":metrics.as_ref().map(|m|m.public_json()),"elapsed_ms":elapsed_ms})
                    }
                    CouncilEvent::Diff {text} => json!({"type":"diff","text":text}),
                    CouncilEvent::Finished {..} => return Ok(()),
                };
                value["prompt_id"] = json!(run_state.prompt_id);
                hub.publish(value);
                Ok(())
            }).await?;
            return Ok((summary.interrupted, summary.ok, summary.report));
        }
        let request = AgentRun {
            fallback_model: None,
            model,
            connection_id: profile.id.as_str().to_owned(),
            system: agent::system_prompt(
                &self.cwd.to_string_lossy(),
                extra.as_deref(),
                config.is_directory_trusted(&self.cwd),
            ),
            messages,
            cwd: self.cwd.clone(),
            role: "assistant".to_owned(),
            turn,
            read_only,
            allowed_tools: None,
            permission_policy,
            session: Some(Arc::clone(&log)),
            config,
            config_store: Some(Arc::clone(&prompt_store)),
            todos: Arc::clone(&todos),
            budget,
            max_output_tokens: 8192,
            timeout_ms: 180_000,
            max_iterations: 50,
            temperature: None,
        };
        let result = crate::question::with_channel(
            run_state.questions.clone(),
            agent::run_chat(
                &self.transport,
                request,
                None,
                cancellation.clone(),
                &mut callback,
            ),
        )
        .await;
        match result {
            Ok(result) => {
                if result.interrupted || cancellation.is_cancelled() {
                    Err(AccordError {
                        kind: ErrorKind::Cancelled,
                        message: "Response stopped.".to_owned(),
                    })
                } else {
                    Ok((false, true, result.text))
                }
            }
            Err(error) => Err(error),
        }
    }

    fn question_timeout_seconds(&self) -> u64 {
        std::env::var("ACCORDCODE_QUESTION_TIMEOUT_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| (1..=3600).contains(value))
            .unwrap_or(600)
    }

    fn permission_timeout_seconds(&self) -> u64 {
        std::env::var("ACCORDCODE_PERMISSION_TIMEOUT_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| (1..=3600).contains(value))
            .unwrap_or(300)
    }
}

pub fn random_hex() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    if let Ok(mut file) = std::fs::File::open("/dev/urandom")
        && file.read_exact(&mut bytes).is_ok()
    {
        return bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    format!("{now:032x}")
}

pub fn transcript_messages(state: &SessionState) -> Vec<Value> {
    let mut messages = Vec::new();
    for entry in &state.transcript {
        let value = match &entry.kind {
            crate::session::TranscriptKind::User(text) => json!({
                "turn": entry.turn,
                "role": "user",
                "content": text,
            }),
            crate::session::TranscriptKind::Assistant {
                text,
                reasoning,
                tool_calls,
                interrupted,
                metrics,
            } => {
                let mut value = json!({
                    "turn": entry.turn,
                    "role": "assistant",
                    "content": text,
                    "reasoning": reasoning,
                    "interrupted": interrupted,
                    "metrics": metrics.as_ref().map(|metric|metric.public_json()),
                    "tool_calls": tool_calls.iter().map(|(id, name, input)| json!({
                        "id": id,
                        "name": name,
                        "input": input,
                    })).collect::<Vec<_>>(),
                });
                if let Some(object) = value.as_object_mut() {
                    object.insert("type".into(), json!("assistant"));
                }
                value
            }
            crate::session::TranscriptKind::ToolResult {
                id,
                name,
                output,
                is_error,
                diff,
                duration_ms,
            } => json!({
                "turn": entry.turn,
                "role": "tool",
                "id": id,
                "name": name,
                "content": output,
                "is_error": is_error,
                "diff": diff,
                "duration_ms": duration_ms,
            }),
            crate::session::TranscriptKind::Council {
                role,
                phase,
                status,
                text,
                reasoning,
                tools,
                metrics,
            } => json!({
                "turn": entry.turn,
                "role": "council",
                "council_role": role,
                "phase": phase,
                "status": status,
                "content": text,
                "reasoning": reasoning,
                "tools": tools,
                "metrics": metrics.as_ref().map(|metric|metric.public_json()),
            }),
            crate::session::TranscriptKind::Notice(text) => json!({
                "turn": entry.turn,
                "role": "notice",
                "content": text,
            }),
        };
        messages.push(value);
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(hub: EventHub) -> RunState {
        RunState {
            hub,
            prompt_id: "prompt-test".into(),
            cancel: Cancellation::default(),
            done: Arc::new(AtomicBool::new(false)),
            pending: Mutex::new(HashMap::new()),
            questions: None,
            tools: Mutex::new(Vec::new()),
            started_at: 0,
            turn: 1,
            mode: RunMode::Write,
            notify_desktop_owner: true,
        }
    }

    fn pending(run: &RunState, id: &str) -> oneshot::Receiver<PermissionReply> {
        let (sender, receiver) = oneshot::channel();
        run.pending.lock().unwrap().insert(
            id.into(),
            PendingPermission {
                call_id: "call-a".into(),
                response_index: 2,
                sender: Some(sender),
            },
        );
        receiver
    }

    #[tokio::test]
    async fn approval_is_exact_once_and_cancellation_rejects_late_reply() {
        let hub = EventHub::default();
        let run = run(hub.clone());
        let allow = pending(&run, "first");
        assert!(run.resolve_permission("first", PermissionReply::Allow));
        assert!(!run.resolve_permission("first", PermissionReply::DenyAlways));
        assert_eq!(allow.await.unwrap(), PermissionReply::Allow);

        let cancelled = pending(&run, "second");
        run.cancel_and_deny();
        assert!(run.cancel.is_cancelled());
        assert!(run.pending.lock().unwrap().is_empty());
        assert!(!run.resolve_permission("second", PermissionReply::AllowAlways));
        assert_eq!(cancelled.await.unwrap(), PermissionReply::Deny);
        let events = hub.since(0);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].value["request_id"], "first");
        assert_eq!(events[0].value["accepted"], true);
        assert_eq!(events[1].value["request_id"], "second");
        assert_eq!(events[1].value["accepted"], false);
        assert_eq!(events[1].value["response_index"], 2);
    }

    #[test]
    fn concurrent_broadcasts_follow_replay_sequence() {
        let hub = EventHub::default();
        let mut rx = hub.subscribe();
        std::thread::scope(|scope| {
            for publisher in 0..8 {
                let hub = hub.clone();
                scope.spawn(move || {
                    for n in 0..32 {
                        hub.publish(json!({"publisher":publisher,"n":n}));
                    }
                });
            }
        });
        for replay in hub.since(0) {
            let live = rx.try_recv().unwrap();
            assert_eq!(live.id, replay.id);
            assert_eq!(live.value, replay.value);
        }
    }
}
