//! Private provider interface. One request per duplex pipe or in-process run.
//! Native clients own authentication, policy and history. API requests use
//! AccordCode's existing connection lease, never a native login.
mod api;
mod catalog;
mod claude;
mod codex;
mod native;
mod opencode;
mod output;
mod protocol;

use accordcode_connections::FileConnectionStore;
use accordcode_domain::{Cancellation, NormalizedRequest, SecretStore};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::mpsc;

pub use catalog::{ApiConnection, ApiModel, Catalog, Client, NativeClient};
pub use protocol::{Event, Failure, Progress, Status, ToolPhase, UsageScope};

pub const VERSION: u8 = 1;
pub const FRAME_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub version: u8,
    pub request: Request,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Discover,
    Native {
        client: Client,
        prompt: String,
        model: Option<String>,
        resume: Option<String>,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    Api {
        request: NormalizedRequest,
    },
}

fn default_timeout() -> u64 {
    300_000
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    Decide { id: String, allow: bool },
    Cancel,
}

pub type Sink<'a> = &'a mut (dyn FnMut(Event) -> Result<(), Failure> + Send);

pub struct Providers<S: SecretStore> {
    cwd: PathBuf,
    store: Option<Arc<FileConnectionStore<S>>>,
}

impl<S: SecretStore + 'static> Providers<S> {
    pub fn new(cwd: &Path, store: Option<Arc<FileConnectionStore<S>>>) -> Result<Self, Failure> {
        let cwd = cwd.canonicalize().map_err(|_| Failure::InvalidInput)?;
        if !cwd.is_dir() || cwd.to_str().is_none() {
            return Err(Failure::InvalidInput);
        }
        Ok(Self { cwd, store })
    }

    pub fn discover(&self) -> Catalog {
        catalog::discover(&self.cwd, self.store.as_deref())
    }

    /// Emits one terminal event unless the sink itself fails. Closing the control
    /// pipe cancels the request. A reconnect is a *new* explicitly resumed turn.
    pub async fn run(
        &self,
        request: Request,
        mut controls: mpsc::Receiver<Control>,
        cancel: Cancellation,
        emit: Sink<'_>,
    ) -> Result<(), Failure> {
        let mut output = output::Output::new(emit);
        let result = if cancel.is_cancelled() {
            Err(Failure::Cancelled)
        } else {
            match request {
                Request::Discover => output
                    .send(Event::Capabilities {
                        catalog: self.discover(),
                    })
                    .map(|_| None),
                Request::Native {
                    client,
                    prompt,
                    model,
                    resume,
                    timeout_ms,
                } => {
                    let turn = protocol::Turn {
                        cwd: self.cwd.clone(),
                        prompt,
                        model,
                        resume,
                    };
                    native::run(
                        client,
                        turn,
                        timeout_ms,
                        &mut controls,
                        &cancel,
                        &mut output,
                    )
                    .await
                    .map(|_| None)
                }
                Request::Api { request } => match &self.store {
                    None => Err(Failure::Unavailable),
                    Some(store) => {
                        api::run(store.clone(), request, &mut controls, &cancel, &mut output)
                            .await
                            .map(Some)
                    }
                },
            }
        };
        output.finish(result)
    }
}
