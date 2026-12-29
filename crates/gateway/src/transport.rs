use std::{collections::BTreeMap, future::Future, sync::Arc, time::Duration};

use accordcode_connections::{ConnectionLease, FileConnectionStore};
use accordcode_domain::{
    AccordError, ApiProtocol, Cancellation, ContentBlock, ErrorKind, EventSink, FinishReason,
    MessageRole, ModelTransport, NormalizedRequest, Result, SecretStore, StreamEvent, Task,
};
use reqwest::{
    Client, StatusCode,
    header::{AUTHORIZATION, HeaderValue},
};
use serde_json::Value;
use url::Url;
use zeroize::Zeroizing;

use crate::{
    ClientAdapters, anthropic, openai_chat, openai_responses,
    private::{Delivery, Guard, TransportUpdate},
    sse::{Frame, SseDecoder},
};

pub(crate) fn failure(message: &'static str) -> AccordError {
    AccordError {
        kind: ErrorKind::Transport,
        message: message.to_owned(),
    }
}

pub(crate) fn invalid_stream() -> AccordError {
    failure("Malformed, oversized or incomplete provider stream")
}

pub(crate) fn unsupported() -> AccordError {
    AccordError {
        kind: ErrorKind::Unsupported,
        message: "Provider capability cannot be represented by the normalized contract".to_owned(),
    }
}

pub(crate) fn text<'value>(value: &'value Value, field: &str) -> Result<&'value str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(invalid_stream)
}

pub(crate) fn index(value: &Value, field: &str) -> Result<u32> {
    value
        .get(field)
        .and_then(Value::as_u64)
        .and_then(|value| value.try_into().ok())
        .ok_or_else(invalid_stream)
}

pub(crate) fn counter(value: &Value, field: &str) -> Result<u64> {
    value
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(invalid_stream)
}

pub(crate) fn reasoning_tokens(details: &Value, output: u64) -> Result<Option<u64>> {
    match details.get("reasoning_tokens") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .filter(|n| *n <= output)
            .map(Some)
            .ok_or_else(invalid_stream),
    }
}

pub(crate) fn parse(frame: &Frame) -> Result<Value> {
    let value: Value = serde_json::from_str(&frame.data).map_err(|_| invalid_stream())?;
    if !value.is_object() {
        return Err(invalid_stream());
    }
    Ok(value)
}

pub(crate) fn finish_reason(value: &str) -> Result<FinishReason> {
    match value {
        "stop" | "end_turn" | "stop_sequence" | "completed" => Ok(FinishReason::Stop),
        "length" | "max_tokens" | "max_output_tokens" | "model_context_window_exceeded" => {
            Ok(FinishReason::Length)
        }
        "tool_calls" | "tool_use" => Ok(FinishReason::ToolUse),
        "content_filter" | "refusal" => Ok(FinishReason::Other("refusal".to_owned())),
        _ => Err(unsupported()),
    }
}

#[derive(Default)]
pub(crate) struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
    pub ended: bool,
}

impl ToolCall {
    pub fn start(&self, block_index: u32) -> Result<StreamEvent> {
        if self.id.is_empty() || self.name.is_empty() {
            return Err(invalid_stream());
        }
        Ok(StreamEvent::ToolStart {
            block_index,
            id: self.id.clone(),
            name: self.name.clone(),
        })
    }

    pub fn delta(&mut self, block_index: u32, delta: &str) -> Result<StreamEvent> {
        if self.ended || self.arguments.len() + delta.len() > 1024 * 1024 {
            return Err(invalid_stream());
        }
        self.arguments.push_str(delta);
        Ok(StreamEvent::ToolInputDelta {
            block_index,
            partial_json: delta.to_owned(),
        })
    }

    pub fn end(&mut self, block_index: u32) -> Result<Vec<StreamEvent>> {
        if self.ended {
            return Err(invalid_stream());
        }
        let mut events = Vec::new();
        if self.arguments.is_empty() {
            events.push(self.delta(block_index, "{}")?);
        }
        if !serde_json::from_str::<Value>(&self.arguments)
            .map_err(|_| invalid_stream())?
            .is_object()
        {
            return Err(invalid_stream());
        }
        self.ended = true;
        events.push(StreamEvent::ToolEnd { block_index });
        Ok(events)
    }
}

pub(crate) fn validate(request: &NormalizedRequest, _protocol: ApiProtocol) -> Result<()> {
    request.validate()?;
    let mut tool_names = std::collections::HashSet::new();
    for tool in &request.tools {
        if tool.name.trim().is_empty()
            || !tool.input_schema.is_object()
            || !tool_names.insert(&tool.name)
        {
            return Err(AccordError::invalid(
                "Tools require unique nonblank names and object schemas",
            ));
        }
    }
    for message in &request.messages {
        for block in &message.content {
            match block {
                ContentBlock::Text { .. } => {}
                ContentBlock::Image { media_type, data }
                    if message.role == MessageRole::User
                        && matches!(
                            media_type.as_str(),
                            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                        )
                        && !data.is_empty() => {}
                ContentBlock::ToolUse { id, name, input }
                    if message.role == MessageRole::Assistant
                        && !id.trim().is_empty()
                        && !name.trim().is_empty()
                        && input.is_object() => {}
                ContentBlock::ToolResult { tool_use_id, .. }
                    if message.role == MessageRole::User && !tool_use_id.trim().is_empty() => {}
                _ => {
                    return Err(AccordError::invalid(
                        "Invalid tool message role, identifier or arguments",
                    ));
                }
            }
        }
    }
    Ok(())
}

enum Decoder {
    Anthropic(anthropic::Decoder),
    Chat(openai_chat::Decoder),
    Responses(openai_responses::Decoder),
}

impl Decoder {
    fn new(protocol: ApiProtocol) -> Self {
        match protocol {
            ApiProtocol::AnthropicMessages => Self::Anthropic(anthropic::Decoder::default()),
            ApiProtocol::OpenAiChatCompletions => Self::Chat(openai_chat::Decoder::default()),
            ApiProtocol::OpenAiResponses => Self::Responses(openai_responses::Decoder::default()),
        }
    }

    fn push(&mut self, frame: &Frame) -> Result<Vec<StreamEvent>> {
        match self {
            Self::Anthropic(decoder) => decoder.push(frame),
            Self::Chat(decoder) => decoder.push(frame),
            Self::Responses(decoder) => decoder.push(frame),
        }
    }
}

pub struct HttpModelTransport<S: SecretStore> {
    connections: Arc<FileConnectionStore<S>>,
    client: Client,
}

pub(crate) async fn until_cancelled(cancellation: &Cancellation) {
    while !cancellation.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

pub(crate) async fn controlled<T>(
    operation: impl Future<Output = Result<T>>,
    cancellation: &Cancellation,
    deadline: tokio::time::Instant,
) -> Result<T> {
    controlled_until(
        operation,
        cancellation,
        (deadline, "Model request timed out"),
    )
    .await
}

async fn controlled_until<T>(
    operation: impl Future<Output = Result<T>>,
    cancellation: &Cancellation,
    (deadline, message): (tokio::time::Instant, &'static str),
) -> Result<T> {
    tokio::select! {
        biased;
        _ = until_cancelled(cancellation) => { cancellation.check()?; unreachable!() },
        _ = tokio::time::sleep_until(deadline) => Err(failure(message)),
        result = operation => result,
    }
}

fn stream_read_deadline(
    request_deadline: tokio::time::Instant,
    first_token_deadline: tokio::time::Instant,
    idle_deadline: Option<tokio::time::Instant>,
) -> (tokio::time::Instant, &'static str) {
    let (stream_deadline, stream_message) = idle_deadline
        .map(|deadline| (deadline, "Provider stream stalled"))
        .unwrap_or((first_token_deadline, "First provider token timed out"));
    if request_deadline <= stream_deadline {
        (request_deadline, "Model request timed out")
    } else {
        (stream_deadline, stream_message)
    }
}

impl<S: SecretStore + 'static> HttpModelTransport<S> {
    pub fn new(connections: Arc<FileConnectionStore<S>>) -> Result<Self> {
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| failure("Cannot initialize HTTP transport"))?;
        Ok(Self {
            connections,
            client,
        })
    }

    /// Only a rejected HTTP request can switch models. Stream and sink errors never replay.
    pub async fn stream_attempt(
        &self,
        request: &NormalizedRequest,
        cancellation: &Cancellation,
        emit: EventSink<'_, StreamEvent>,
    ) -> (Result<()>, bool) {
        let mut rejected = false;
        let result = self
            .run(
                request,
                cancellation,
                Delivery::Normal(emit),
                &mut false,
                &mut rejected,
            )
            .await;
        (result, rejected)
    }

    /// Private provider stream. Like stream_attempt, the return value carries
    /// errors. Report retries explicitly and reject credential echoes.
    pub async fn stream_private(
        &self,
        request: &NormalizedRequest,
        cancellation: &Cancellation,
        emit: EventSink<'_, TransportUpdate>,
    ) -> Result<()> {
        self.run(
            request,
            cancellation,
            Delivery::Private(emit),
            &mut false,
            &mut false,
        )
        .await
    }

    async fn run(
        &self,
        request: &NormalizedRequest,
        cancellation: &Cancellation,
        mut delivery: Delivery<'_>,
        sink_failed: &mut bool,
        rejected: &mut bool,
    ) -> Result<()> {
        request.validate()?;
        cancellation.check()?;
        let deadline = tokio::time::Instant::now()
            .checked_add(Duration::from_millis(request.limits.timeout_ms))
            .ok_or_else(|| AccordError::invalid("Request timeout is too large"))?;
        let connections = self.connections.clone();
        let connection_id = request.model.connection_id.clone();
        let acquisition_cancellation = cancellation.clone();
        let acquisition = tokio::task::spawn_blocking(move || {
            acquisition_cancellation.check()?;
            if tokio::time::Instant::now() >= deadline {
                return Err(failure("Model request timed out"));
            }
            let lease = connections.acquire(&connection_id)?;
            acquisition_cancellation.check()?;
            if tokio::time::Instant::now() >= deadline {
                return Err(failure("Model request timed out"));
            }
            Ok(lease)
        });
        let lease: ConnectionLease<S> = controlled(
            async {
                acquisition
                    .await
                    .map_err(|_| failure("Secure secret acquisition failed"))?
            },
            cancellation,
            deadline,
        )
        .await?;
        let profile = lease.profile();
        let adapted = ClientAdapters.adapt_with_override(
            profile,
            request,
            lease.model_override(&request.model.model_id),
        )?;
        crate::headers::record_request(profile, lease.secret().expose());
        let mut url = Url::parse(&profile.base_url)
            .map_err(|_| AccordError::invalid("Invalid connection URL"))?;
        let prefix = if url.path().trim_end_matches('/').is_empty() {
            "/v1"
        } else {
            url.path().trim_end_matches('/')
        };
        let endpoint = format!("{prefix}/{}", adapted.path);
        url.set_path(&endpoint);
        let credential = Zeroizing::new(if profile.protocol == ApiProtocol::AnthropicMessages {
            lease.secret().expose().to_vec()
        } else {
            let mut bytes = b"Bearer ".to_vec();
            bytes.extend_from_slice(lease.secret().expose());
            bytes
        });
        let mut authorization = HeaderValue::from_bytes(&credential)
            .map_err(|_| AccordError::invalid("Invalid API credential"))?;
        authorization.set_sensitive(true);
        let mut attempt = 0;
        let first_token_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let initial_limit = stream_read_deadline(deadline, first_token_deadline, None);
        let mut response = loop {
            cancellation.check()?;
            if attempt > 0 {
                delivery.retry()?;
            }
            let mut builder = self
                .client
                .post(url.clone())
                .header("accept", "text/event-stream")
                .json(&adapted.body);
            for (name, value) in &adapted.headers {
                if name.eq_ignore_ascii_case("authorization")
                    || name.eq_ignore_ascii_case("x-api-key")
                {
                    continue;
                }
                builder = builder.header(name.as_str(), value.as_str());
            }
            if profile.protocol == ApiProtocol::AnthropicMessages {
                builder = builder.header("x-api-key", authorization.clone());
            } else {
                builder = builder.header(AUTHORIZATION, authorization.clone());
            }
            let result = controlled_until(
                async {
                    builder.send().await.map_err(|error| {
                        if error.is_connect() {
                            failure("Model connection failed before response")
                        } else {
                            failure("HTTP request failed; automatic replay disabled")
                        }
                    })
                },
                cancellation,
                initial_limit,
            )
            .await;
            let response = match result {
                Ok(response) => response,
                Err(error)
                    if attempt == 0
                        && error.message == "Model connection failed before response" =>
                {
                    attempt += 1;
                    controlled_until(
                        async {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            Ok(())
                        },
                        cancellation,
                        initial_limit,
                    )
                    .await?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            if response.status().is_success() {
                break response;
            }
            let status = response.status();
            let transient = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            if attempt == 0 && transient {
                let delay = response
                    .headers()
                    .get("retry-after")
                    .and_then(|header| header.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok());
                if delay.is_some_and(|seconds| seconds > 2) {
                    *rejected = transient;
                    return Err(http_error(status));
                }
                attempt += 1;
                drop(response);
                controlled_until(
                    async {
                        tokio::time::sleep(
                            delay
                                .map(Duration::from_secs)
                                .unwrap_or(Duration::from_millis(100)),
                        )
                        .await;
                        Ok(())
                    },
                    cancellation,
                    initial_limit,
                )
                .await?;
                continue;
            }
            *rejected = transient;
            return Err(http_error(status));
        };
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        if !content_type
            .split(';')
            .next()
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("text/event-stream"))
        {
            return Err(failure("Expected a provider SSE response"));
        }
        let mut guard = Guard::default();
        let mut sse = SseDecoder::default();
        let mut decoder = Decoder::new(profile.protocol);
        let mut idle_deadline = None;
        loop {
            let read_limit = stream_read_deadline(deadline, first_token_deadline, idle_deadline);
            let chunk = controlled_until(
                async {
                    response.chunk().await.map_err(|_| {
                        failure("Provider stream interrupted; automatic replay disabled")
                    })
                },
                cancellation,
                read_limit,
            )
            .await?;
            let Some(chunk) = chunk else {
                sse.eof()?;
                return Err(invalid_stream());
            };
            for frame in sse.push(&chunk) {
                for event in decoder.push(&frame?)? {
                    cancellation.check()?;
                    if matches!(
                        event,
                        StreamEvent::TextDelta { .. }
                            | StreamEvent::ReasoningDelta { .. }
                            | StreamEvent::ToolStart { .. }
                            | StreamEvent::ToolInputDelta { .. }
                    ) {
                        idle_deadline = Some(tokio::time::Instant::now() + Duration::from_secs(60));
                    }
                    let done = matches!(event, StreamEvent::Finished(_));
                    if let Err(error) = guard.deliver(&mut delivery, lease.secret().expose(), event)
                    {
                        *sink_failed = true;
                        return Err(error);
                    }
                    if done {
                        return Ok(());
                    }
                }
            }
        }
    }
}

fn http_error(status: StatusCode) -> AccordError {
    AccordError {
        kind: ErrorKind::Transport,
        message: format!(
            "Provider HTTP {}; response body and headers withheld",
            status.as_u16()
        ),
    }
}

impl<S: SecretStore + 'static> ModelTransport for HttpModelTransport<S> {
    fn stream<'task>(
        &'task self,
        request: &'task NormalizedRequest,
        cancellation: Cancellation,
        emit: EventSink<'task, StreamEvent>,
    ) -> Task<'task, ()> {
        Box::pin(async move {
            let mut sink_failed = false;
            let result = self
                .run(
                    request,
                    &cancellation,
                    Delivery::Normal(emit),
                    &mut sink_failed,
                    &mut false,
                )
                .await;
            if let Err(error) = &result
                && !sink_failed
            {
                emit(if error.kind == ErrorKind::Cancelled {
                    StreamEvent::Cancelled
                } else {
                    StreamEvent::Error(error.clone())
                })?;
            }
            result
        })
    }
}

pub(crate) type Tools = BTreeMap<u32, ToolCall>;

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod tests;
