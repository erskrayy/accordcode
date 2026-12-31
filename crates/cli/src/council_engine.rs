#![cfg_attr(not(feature = "council"), allow(dead_code, unused_imports))]
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use accordcode_connections::SecretToolStore;
use accordcode_domain::{
    AccordError, Cancellation, ContentBlock, ErrorKind, Message, MessageRole, ModelRef, Result,
};
use accordcode_gateway::HttpModelTransport;
use serde_json::{Value, json};

use crate::{
    agent::{self, AgentEvent, AgentRun, Budget, PermissionPolicy},
    config::{AppConfig, ConfigStore, RoleConfig},
    session::{
        CouncilToolTrace, ResponseMetrics, SessionEvent, SessionLog, human_tokens,
        truncate_trace_output,
    },
    tools::TodoItem,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CouncilMode {
    Auto,
    Write,
    Plan,
}

#[derive(Debug)]
pub enum CouncilEvent {
    PhaseStart {
        role: String,
        phase: String,
        model: String,
        read_only: bool,
    },
    Agent {
        event: AgentEvent,
    },
    PhaseDone {
        role: String,
        phase: String,
        status: String,
        text: String,
        reasoning: String,
        metrics: Option<ResponseMetrics>,
    },
    Diff {
        text: String,
    },
    Finished {
        ok: bool,
        interrupted: bool,
        report: String,
    },
}

#[derive(Clone, Debug, Default)]
pub struct RoleReport {
    pub model: String,
    pub phases: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
    pub last_metrics: Option<ResponseMetrics>,
}

pub struct CouncilRequest {
    pub task: String,
    pub cwd: PathBuf,
    pub main_model: ModelRef,
    pub roles: Vec<RoleConfig>,
    pub config: AppConfig,
    pub config_store: Option<Arc<ConfigStore>>,
    pub session: Option<Arc<SessionLog>>,
    pub turn: u64,
    pub budget: Arc<Mutex<Budget>>,
    pub whole_cancel: Cancellation,
    pub phase_cancel: Arc<Mutex<Option<Cancellation>>>,
    pub no_review: bool,
    pub mode: CouncilMode,
    pub permission_policy: PermissionPolicy,
}

pub struct CouncilSummary {
    pub ok: bool,
    pub interrupted: bool,
    pub report: String,
}

#[cfg(not(feature = "council"))]
pub async fn run_council(
    _: &HttpModelTransport<SecretToolStore>,
    _: CouncilRequest,
    _: &mut (dyn FnMut(CouncilEvent) -> Result<()> + Send),
) -> Result<CouncilSummary> {
    Err(AccordError::invalid("Unsupported mode"))
}

#[cfg(feature = "council")]
#[path = "council_execution.rs"]
mod execution;
#[cfg(feature = "council")]
pub use execution::run_council;
