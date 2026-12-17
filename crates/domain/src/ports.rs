use std::{collections::BTreeMap, future::Future, path::PathBuf, pin::Pin};

use serde_json::Value;

use crate::{
    ApiProtocol, Cancellation, ClientProfile, ConnectionId, ConnectionProfile, CouncilEvent,
    CouncilSpec, NormalizedRequest, Result, SecretRef, SecretValue, StreamEvent,
};

pub type Task<'task, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'task>>;
pub type EventSink<'sink, T> = &'sink mut (dyn FnMut(T) -> Result<()> + Send);

pub trait ConnectionStore: Send + Sync {
    fn list(&self) -> Result<Vec<ConnectionProfile>>;
    fn get(&self, connection_id: &ConnectionId) -> Result<Option<ConnectionProfile>>;
    fn put(&self, profile: &ConnectionProfile) -> Result<()>;
    fn delete(&self, connection_id: &ConnectionId) -> Result<()>;
}

pub trait SecretStore: Send + Sync {
    fn read(&self, reference: &SecretRef) -> Result<Option<SecretValue>>;
    fn write(&self, reference: &SecretRef, value: &SecretValue) -> Result<()>;
    fn delete(&self, reference: &SecretRef) -> Result<()>;
}

pub trait ModelTransport: Send + Sync {
    fn stream<'task>(
        &'task self,
        request: &'task NormalizedRequest,
        cancellation: Cancellation,
        emit: EventSink<'task, StreamEvent>,
    ) -> Task<'task, ()>;
}

pub struct AdaptedRequest {
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Value,
}

pub trait ClientAdapter: Send + Sync {
    fn supports(&self, protocol: ApiProtocol, profile: ClientProfile) -> bool;
    fn adapt(
        &self,
        connection: &ConnectionProfile,
        request: &NormalizedRequest,
    ) -> Result<AdaptedRequest>;
}

pub trait CouncilDriver: Send + Sync {
    fn run<'task>(
        &'task self,
        spec: &'task CouncilSpec,
        prompt: &'task str,
        cancellation: Cancellation,
        emit: EventSink<'task, CouncilEvent>,
    ) -> Task<'task, ()>;
}

pub struct ClaudeLaunch {
    pub executable: PathBuf,
    pub project_dir: PathBuf,
    pub plugin_dir: PathBuf,
}

pub trait ClaudeBridge: Send + Sync {
    fn run<'task>(
        &'task self,
        launch: &'task ClaudeLaunch,
        cancellation: Cancellation,
    ) -> Task<'task, ()>;
    fn append_plan<'task>(&'task self, plan: &'task str) -> Task<'task, ()>;
}
