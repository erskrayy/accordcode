use std::{
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use accordcode_connections::FileConnectionStore;
use accordcode_council::{
    Checkpoint, Council,
    persistence::{HandoffStatus, SessionRecord, SessionStatus, SessionStore},
};
use accordcode_domain::{
    AccordError, Cancellation, ClientAdapter, ConnectionId, ConnectionStore, CouncilEvent,
    CouncilLimits, CouncilPhase, CouncilSpec, ErrorKind, ModelRef, Result, SecretStore,
    StreamEvent,
};
use accordcode_gateway::{ClientAdapters, HttpModelTransport};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

const MAX_DISCUSSIONS: usize = 32;

#[derive(Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
enum Request {
    #[serde(rename = "council_start")]
    Start {
        task: String,
        participants: Vec<ModelRef>,
        leader: usize,
        rounds: u8,
    },
    #[serde(rename = "council_status")]
    Status,
    #[serde(rename = "council_stop")]
    Stop,
    #[serde(rename = "council_resume")]
    Resume,
    #[serde(rename = "council_transcript")]
    Transcript { discussion_id: Option<String> },
    #[serde(rename = "council_restore")]
    Restore { discussion_id: String },
    #[serde(rename = "council_attach")]
    Attach { claude_session_id: String },
    #[serde(rename = "council_handoff_begin")]
    HandoffBegin {
        discussion_id: String,
        #[serde(default)]
        retry_uncertain: bool,
    },
    #[serde(rename = "council_handoff_confirm")]
    HandoffConfirm {
        discussion_id: String,
        handoff_id: String,
    },
}

struct Member {
    model: ModelRef,
    status: &'static str,
    text: String,
    error: Option<String>,
}

struct Discussion {
    id: String,
    task: String,
    checkpoint: Checkpoint,
    status: &'static str,
    phase: CouncilPhase,
    round: u8,
    participants: Vec<Member>,
    summary: Option<String>,
    handoff: HandoffStatus,
    claude_session_id: Option<String>,
    error: Option<String>,
}

impl Discussion {
    fn record(&self) -> SessionRecord {
        SessionRecord {
            id: self.id.clone(),
            checkpoint: self.checkpoint.clone(),
            claude_session_id: self.claude_session_id.clone(),
            summary: (self.status == "completed")
                .then(|| self.summary.clone())
                .flatten(),
            status: match self.status {
                "completed" => SessionStatus::Ready,
                "failed" => SessionStatus::Failed,
                "stopped" => SessionStatus::Stopped,
                _ => SessionStatus::Discussing,
            },
            handoff: self.handoff,
        }
    }

    fn from_record(record: SessionRecord) -> Self {
        let completed = record.status == SessionStatus::Ready;
        let participants = record
            .checkpoint
            .spec()
            .participants
            .iter()
            .cloned()
            .map(|model| Member {
                model,
                status: if completed { "completed" } else { "waiting" },
                text: String::new(),
                error: None,
            })
            .collect();
        let (phase, round) = record.checkpoint.progress_phase();
        Self {
            id: record.id,
            task: record.checkpoint.task().to_owned(),
            checkpoint: record.checkpoint,
            status: match record.status {
                SessionStatus::Ready => "completed",
                SessionStatus::Failed => "failed",
                SessionStatus::Discussing | SessionStatus::Stopped => "stopped",
            },
            phase,
            round,
            participants,
            summary: record.summary,
            handoff: record.handoff,
            claude_session_id: record.claude_session_id,
            error: None,
        }
    }

    fn observe(&mut self, update: CouncilEvent, live: bool) {
        match update {
            CouncilEvent::Member {
                phase,
                round,
                model,
                event,
            } => {
                if self.phase != phase || self.round != round {
                    self.phase = phase;
                    self.round = round;
                    for member in &mut self.participants {
                        member.status = "waiting";
                        member.text.clear();
                        member.error = None;
                    }
                }
                let Some(member) = self
                    .participants
                    .iter_mut()
                    .find(|member| member.model == model)
                else {
                    return;
                };
                match event {
                    StreamEvent::TextDelta { text, .. } if live => {
                        if member.status != "streaming" {
                            member.text.clear();
                            member.error = None;
                        }
                        member.status = "streaming";
                        if member.text.len() + text.len() <= 32 * 1024 {
                            member.text.push_str(&text);
                        }
                    }
                    StreamEvent::TextDelta { text, .. } => member.text = text,
                    StreamEvent::ReasoningDelta { .. } => {}
                    StreamEvent::Finished(_) => member.status = "completed",
                    StreamEvent::Error(error) => {
                        member.status = "failed";
                        member.error = Some(error.message);
                    }
                    _ => {}
                }
            }
            CouncilEvent::PlanReady { plan, .. } => self.summary = Some(plan),
            _ => {}
        }
    }

    fn snapshot(&self) -> Value {
        let participants: Vec<_> = self
            .participants
            .iter()
            .map(|member| {
                json!({
                    "model": member.model,
                    "status": member.status,
                    "text": member.text,
                    "error": member.error,
                })
            })
            .collect();
        json!({
            "id": self.id,
            "task": self.task,
            "status": self.status,
            "phase": self.phase,
            "round": self.round,
            "participants": participants,
            "summary": self.summary,
            "handoff": self.handoff,
            "handoff_id": format!("{}-handoff", self.id),
            "error": self.error,
        })
    }
}

fn lock(state: &Mutex<Discussion>) -> Result<MutexGuard<'_, Discussion>> {
    state
        .lock()
        .map_err(|_| AccordError::invalid("Council session state is unavailable"))
}

struct Worker {
    cancellation: Cancellation,
    task: JoinHandle<()>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancellation.cancel();
        self.task.abort();
    }
}

/// Discussion state belongs to this Claude launch, independently of pane visibility.
pub struct CouncilUi<S: SecretStore> {
    store: Arc<FileConnectionStore<S>>,
    sessions: SessionStore,
    discussion: Option<Arc<Mutex<Discussion>>>,
    claude_session_id: Option<String>,
    worker: Option<Worker>,
}

impl<S: SecretStore + 'static> CouncilUi<S> {
    pub fn new(store: Arc<FileConnectionStore<S>>, storage: &Path) -> Result<Self> {
        Ok(Self {
            store,
            sessions: SessionStore::open(storage)?,
            discussion: None,
            claude_session_id: None,
            worker: None,
        })
    }

    pub fn dispatch(&mut self, frame: &[u8]) -> Result<Value> {
        let request = serde_json::from_slice(frame)
            .map_err(|_| AccordError::invalid("Invalid Council request"))?;
        let is_status = matches!(request, Request::Status);
        let mut transcript = None;
        let message = match request {
            Request::Start {
                task,
                participants,
                leader,
                rounds,
            } => {
                self.start(task, participants, leader, rounds)?;
                "Council started"
            }
            Request::Status => "Council status",
            Request::Stop => {
                let state = self.current()?;
                let mut state = lock(state)?;
                if state.status == "running" {
                    let worker = self
                        .worker
                        .as_ref()
                        .ok_or_else(|| AccordError::invalid("Council worker is unavailable"))?;
                    state.status = "stopping";
                    worker.cancellation.cancel();
                }
                "Council stop requested"
            }
            Request::Resume => {
                if !matches!(lock(self.current()?)?.status, "stopped" | "failed") {
                    return Err(AccordError::invalid(
                        "Only a stopped or failed Council can resume",
                    ));
                }
                self.spawn(Arc::clone(self.current()?))?;
                "Council resumed"
            }
            Request::Transcript { discussion_id } => {
                let checkpoint = match discussion_id {
                    Some(id) => self.sessions.load(&id)?.checkpoint,
                    None => lock(self.current()?)?.checkpoint.clone(),
                };
                transcript =
                    Some(serde_json::to_value(checkpoint).map_err(|_| {
                        AccordError::invalid("Cannot serialize Council transcript")
                    })?);
                "Council transcript loaded"
            }
            Request::Restore { discussion_id } => {
                self.ensure_idle()?;
                let record = self.sessions.load(&discussion_id)?;
                self.discussion = Some(Arc::new(Mutex::new(Discussion::from_record(record))));
                "Council discussion restored"
            }
            Request::Attach { claude_session_id } => {
                ConnectionId::try_from(claude_session_id.clone())?;
                self.claude_session_id = Some(claude_session_id);
                "Claude session linked"
            }
            Request::HandoffBegin {
                discussion_id,
                retry_uncertain,
            } => {
                let mut state = lock(self.current()?)?;
                let mut record = self.sessions.load(&state.id)?;
                state.handoff = record.handoff;
                crate::handoff::begin(
                    &mut record,
                    &discussion_id,
                    retry_uncertain,
                    self.claude_session_id.as_deref(),
                )?;
                self.sessions.save(&record)?;
                state.handoff = record.handoff;
                state.claude_session_id = record.claude_session_id;
                "Council draft handoff started"
            }
            Request::HandoffConfirm {
                discussion_id,
                handoff_id,
            } => {
                let mut state = lock(self.current()?)?;
                let mut record = self.sessions.load(&state.id)?;
                state.handoff = record.handoff;
                crate::handoff::confirm(&mut record, &discussion_id, &handoff_id)?;
                self.sessions.save(&record)?;
                state.handoff = record.handoff;
                "Council draft insertion confirmed"
            }
        };
        let council = self
            .discussion
            .as_ref()
            .map(|state| lock(state).map(|state| state.snapshot()))
            .transpose()?;
        let mut reply = json!({"ok": true, "message": message, "council": council});
        if is_status {
            let ids = self.sessions.list_ids()?;
            reply["discussion_ids"] =
                json!(ids.iter().rev().take(MAX_DISCUSSIONS).collect::<Vec<_>>());
        }
        if let Some(id) = reply["council"]["handoff_id"].as_str() {
            reply["handoff_id"] = json!(id);
        }
        if let Some(transcript) = transcript {
            reply["transcript"] = transcript;
        }
        Ok(reply)
    }

    fn current(&self) -> Result<&Arc<Mutex<Discussion>>> {
        self.discussion
            .as_ref()
            .ok_or_else(|| AccordError::invalid("No Council discussion selected"))
    }

    fn ensure_idle(&self) -> Result<()> {
        if let Some(state) = &self.discussion
            && matches!(lock(state)?.status, "running" | "stopping")
        {
            return Err(AccordError::invalid("Council is already running"));
        }
        Ok(())
    }

    fn start(
        &mut self,
        task: String,
        models: Vec<ModelRef>,
        leader: usize,
        rounds: u8,
    ) -> Result<()> {
        self.ensure_idle()?;
        let leader = models
            .get(leader)
            .cloned()
            .ok_or_else(|| AccordError::invalid("Select a Council leader"))?;
        let spec = CouncilSpec {
            participants: models,
            leader,
            rounds,
            limits: CouncilLimits {
                max_output_tokens_per_call: 1024,
                max_total_tokens: 80_000,
                timeout_ms: 180_000,
            },
        };
        let checkpoint = Checkpoint::new(&spec, &task)?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| AccordError::invalid("Cannot assign Council discussion ID"))?
            .as_nanos();
        let state = Arc::new(Mutex::new(Discussion {
            id: format!("council-{timestamp:032x}-{}", std::process::id()),
            task,
            checkpoint,
            status: "running",
            phase: CouncilPhase::Proposal,
            round: 0,
            participants: spec
                .participants
                .into_iter()
                .map(|model| Member {
                    model,
                    status: "waiting",
                    text: String::new(),
                    error: None,
                })
                .collect(),
            summary: None,
            handoff: HandoffStatus::None,
            claude_session_id: self.claude_session_id.clone(),
            error: None,
        }));
        self.spawn(Arc::clone(&state))?;
        self.discussion = Some(state);
        Ok(())
    }

    fn validate_models(&self, spec: &CouncilSpec) -> Result<()> {
        for model in &spec.participants {
            let profile = self
                .store
                .get(&model.connection_id)?
                .ok_or_else(|| AccordError::invalid("Council connection no longer exists"))?;
            if !profile.model_ids.contains(&model.model_id) {
                return Err(AccordError::invalid(
                    "Council model is no longer configured",
                ));
            }
            if !ClientAdapters.supports(profile.protocol, profile.client_profile) {
                return Err(AccordError::invalid(
                    "Council connection uses an unsupported client profile",
                ));
            }
        }
        Ok(())
    }

    fn spawn(&mut self, state: Arc<Mutex<Discussion>>) -> Result<()> {
        self.validate_models(lock(&state)?.checkpoint.spec())?;
        let sessions = self.sessions.clone();
        let council = Council::new(Arc::new(HttpModelTransport::new(Arc::clone(&self.store))?));
        let mut checkpoint = {
            let mut state = lock(&state)?;
            let mut record = state.record();
            record.status = SessionStatus::Discussing;
            sessions.save(&record)?;
            state.status = "running";
            state.error = None;
            for participant in &mut state.participants {
                if participant.status != "completed" {
                    participant.status = "waiting";
                    participant.error = None;
                    participant.text.clear();
                }
            }
            state.checkpoint.clone()
        };
        let cancellation = Cancellation::default();
        let task_cancellation = cancellation.clone();
        let task = tokio::spawn(async move {
            let result = council
                .resume_with_progress(
                    &mut checkpoint,
                    task_cancellation,
                    &mut |event| {
                        lock(&state)?.observe(event, false);
                        Ok(())
                    },
                    &mut |checkpoint| {
                        let mut state = lock(&state)?;
                        state.checkpoint = checkpoint.clone();
                        sessions.save(&state.record())
                    },
                    &mut |event| {
                        lock(&state)?.observe(event, true);
                        Ok(())
                    },
                )
                .await;
            if let Ok(mut state) = lock(&state) {
                state.checkpoint = checkpoint;
                state.status = match result {
                    Ok(()) => "completed",
                    Err(error) if error.kind == ErrorKind::Cancelled => "stopped",
                    Err(error) => {
                        state.error = Some(error.message);
                        "failed"
                    }
                };
                if let Err(error) = sessions.save(&state.record()) {
                    state.status = "failed";
                    state.error = Some(error.message);
                }
                let status = state.status;
                for member in &mut state.participants {
                    if status == "completed" && member.status != "failed" {
                        member.status = "completed";
                    } else if member.status == "streaming" {
                        member.status = status;
                    }
                }
            }
        });
        self.worker = Some(Worker { cancellation, task });
        Ok(())
    }
}
