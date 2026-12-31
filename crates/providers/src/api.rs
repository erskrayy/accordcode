use std::{collections::BTreeMap, sync::Arc};

use accordcode_connections::FileConnectionStore;
use accordcode_domain::{
    AccordError, Cancellation, ErrorKind, FinishReason, NormalizedRequest, SecretStore, StreamEvent,
};
use accordcode_gateway::{HttpModelTransport, TransportUpdate};
use tokio::sync::mpsc;

use crate::{Control, Event, Failure, output::Output, protocol::safe_id};
use crate::{Progress, Status, ToolPhase, UsageScope};

fn classify(error: AccordError) -> Failure {
    match error.kind {
        ErrorKind::Cancelled => Failure::Cancelled,
        ErrorKind::InvalidInput => Failure::InvalidInput,
        ErrorKind::Unsupported => Failure::Unsupported,
        ErrorKind::NotFound | ErrorKind::Storage => Failure::Unavailable,
        ErrorKind::Transport
            if error.message.starts_with("Provider HTTP 401")
                || error.message.starts_with("Provider HTTP 403") =>
        {
            Failure::Authentication
        }
        ErrorKind::Transport
            if error.message.contains("timed out") || error.message.contains("stalled") =>
        {
            Failure::Timeout
        }
        _ => Failure::Provider,
    }
}

pub(crate) async fn run<S: SecretStore + 'static>(
    store: Arc<FileConnectionStore<S>>,
    request: NormalizedRequest,
    controls: &mut mpsc::Receiver<Control>,
    cancel: &Cancellation,
    output: &mut Output<'_>,
) -> Result<FinishReason, Failure> {
    let transport = HttpModelTransport::new(store).map_err(classify)?;
    output.send(Event::Status {
        state: Status::Connecting,
    })?;
    let mut reason = None;
    let mut calls = BTreeMap::new();
    let mut send = |update| {
        let invalid = || AccordError::invalid("Invalid provider stream");
        let event = match update {
            TransportUpdate::Thinking => Event::Progress {
                stage: Progress::Thinking,
            },
            TransportUpdate::Retry => Event::Reconnect { attempt: 1 },
            TransportUpdate::Stream(event) => match event {
                StreamEvent::TextDelta { text, .. } => Event::Message { text },
                StreamEvent::ReasoningDelta { .. } | StreamEvent::VendorReasoningDelta { .. } => {
                    return Err(invalid());
                }
                StreamEvent::ToolStart {
                    block_index,
                    id,
                    name,
                } => {
                    if !safe_id(&id) || !safe_id(&name) {
                        return Err(invalid());
                    }
                    calls.insert(block_index, (id.clone(), name.clone()));
                    Event::Tool {
                        id,
                        name,
                        phase: ToolPhase::Started,
                    }
                }
                // Only report generation. The API provider cannot execute a tool
                // or grant access, and its arguments are not frontend data.
                StreamEvent::ToolInputDelta { .. } => return Ok(()),
                StreamEvent::ToolEnd { block_index } => {
                    let (id, name) = calls.remove(&block_index).ok_or_else(invalid)?;
                    Event::Tool {
                        id,
                        name,
                        phase: ToolPhase::Generated,
                    }
                }
                StreamEvent::Usage(u) => Event::Usage {
                    scope: UsageScope::Turn,
                    total: None,
                    input: Some(u.input_tokens),
                    output: Some(u.output_tokens),
                    cached: Some(u.cached_input_tokens),
                    cache_write: Some(u.cache_write_tokens),
                    reasoning: u.reasoning_tokens,
                    cost_usd: None,
                },
                StreamEvent::Finished(r) => {
                    reason = Some(r);
                    return Ok(());
                }
                StreamEvent::Error(e) => return Err(e),
                StreamEvent::Cancelled => return Err(invalid()),
            },
        };
        output.send(event).map_err(|_| invalid())
    };
    tokio::select! {
        biased;
        command = controls.recv() => {
            cancel.cancel();
            return Err(if matches!(command, Some(Control::Decide { .. })) { Failure::Unsupported } else { Failure::Cancelled });
        }
        result = transport.stream_private(&request, cancel, &mut send) => result.map_err(classify)?,
    }
    reason.ok_or(Failure::Protocol)
}
