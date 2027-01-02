use std::{collections::BTreeMap, future::Future, sync::Arc, time::Duration};

use accordcode_connections::{ConnectionLease, FileConnectionStore};
use accordcode_domain::{
    AccordError, ApiProtocol, Auth, Cancellation, ContentBlock, ErrorKind, EventSink, FinishReason,
    MessageRole, ModelTransport, NormalizedRequest, Result, SecretStore, StreamEvent, Task,
};
use reqwest::{
    Client, StatusCode,
    header::{AUTHORIZATION, HeaderValue},
};
use serde_json::Value;
use url::Url;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    ClientAdapters, DeepSeekTurn, anthropic,
    deepseek_replay::PrivateRequestBody,
    openai_chat, openai_responses,
    private::{Delivery, Guard, TransportUpdate},
    sse::{Frame, SseDecoder},
};

pub(crate) fn failure(message: &'static str) -> AccordError {
    AccordError {
        kind: ErrorKind::Transport,
        message: message.to_owned(),
    }
}

const PLAN_ERROR_BODY_LIMIT: usize = 64 * 1024;

fn plan_non_sse_error(media_type: &str, body: Option<&[u8]>) -> AccordError {
    if media_type.eq_ignore_ascii_case("application/json")
        || media_type.eq_ignore_ascii_case("application/problem+json")
    {
        if let Some(value) = body
            .filter(|bytes| bytes.len() <= PLAN_ERROR_BODY_LIMIT)
            .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
        {
            let code = value
                .pointer("/error/code")
                .or_else(|| value.pointer("/response/error/code"))
                .or_else(|| value.get("code"))
                .and_then(Value::as_str);
            if code.is_some_and(|code| {
                matches!(
                    code,
                    "subscription_sharing_usage_limit_exceeded"
                        | "subscription_sharing_usage_unavailable"
                        | "subscription_sharing_user_unavailable"
                        | "subscription_sharing_invalid_user"
                        | "subscription_sharing_user_not_eligible"
                        | "subscription_sharing_route_not_supported"
                        | "chatpass_v2_scope_not_authorized"
                        | "chatpass_v2_invalid_authorization_context"
                        | "subscription_sharing_unsupported_capability"
                )
            }) {
                return crate::probe::plan_stream_error(code);
            }
        }
        return failure(
            "ChatGPT plan returned JSON instead of its requested event stream (HTTP success). No response or tool call was accepted. No automatic replay or account fallback.",
        );
    }
    if media_type.eq_ignore_ascii_case("text/html") {
        return failure(
            "ChatGPT plan returned an HTML page instead of an event stream. Check the connection or service status. No automatic replay.",
        );
    }
    if media_type.is_empty() {
        return failure(
            "ChatGPT plan response had no Content-Type; the event stream could not be verified. No automatic replay.",
        );
    }
    failure(
        "ChatGPT plan returned an unexpected media type instead of an event stream. No automatic replay.",
    )
}

/// Permit a missing MIME header only on a successful response from the fixed
/// plan endpoint, and only after verifying a genuine Responses opening event.
/// Never treat an empty response, HTML, JSON error, or arbitrary text as SSE.
fn plan_headerless_opening(frame: &Frame) -> Result<()> {
    let value = parse(frame)?;
    let kind = text(&value, "type")?;
    if !frame.event.is_empty() && frame.event != kind {
        return Err(invalid_stream());
    }
    match kind {
        "error" | "response.failed" => Ok(()), // normal decoder classifies error; no execution
        "response.created" | "response.in_progress" | "response.queued"
            if value
                .pointer("/response/id")
                .and_then(Value::as_str)
                .is_some_and(|id| !id.is_empty())
                && value
                    .pointer("/response/status")
                    .and_then(Value::as_str)
                    .is_some_and(|status| matches!(status, "in_progress" | "queued")) =>
        {
            Ok(())
        }
        _ => Err(failure(
            "ChatGPT plan HTTP 200 without Content-Type did not contain a valid opening Responses event. No automatic replay.",
        )),
    }
}

#[cfg(test)]
mod plan_media_tests {
    use super::*;

    #[test]
    fn account_preview_wait_is_bounded_and_distinguishes_header_timeout() {
        let start = tokio::time::Instant::now();
        assert_eq!(first_token_budget(true), Duration::from_secs(90));
        assert_eq!(first_token_budget(false), Duration::from_secs(60));
        assert_eq!(
            response_headers_deadline(
                start + Duration::from_secs(180),
                start + first_token_budget(true)
            ),
            (
                start + Duration::from_secs(90),
                "Provider response headers timed out before streaming"
            )
        );
        assert_eq!(
            response_headers_deadline(
                start + Duration::from_secs(10),
                start + first_token_budget(true)
            ),
            (start + Duration::from_secs(10), "Model request timed out")
        );
    }

    #[test]
    fn generic_provider_wait_budget_is_sixty_seconds_for_headers_and_first_token() {
        let start = tokio::time::Instant::now();
        let total = start + Duration::from_secs(180);
        let first = start + first_token_budget(false);
        assert_eq!(
            response_headers_deadline(total, first),
            (
                start + Duration::from_secs(60),
                "Provider response headers timed out before streaming"
            )
        );
        assert_eq!(
            stream_read_deadline(total, first, None),
            (
                start + Duration::from_secs(60),
                "First provider token timed out"
            )
        );
        // A shorter total request budget still wins.
        let shorter = start + Duration::from_secs(20);
        assert_eq!(
            response_headers_deadline(shorter, first),
            (shorter, "Model request timed out")
        );
        assert_eq!(
            stream_read_deadline(shorter, first, None),
            (shorter, "Model request timed out")
        );
        // Once the first token arrives, the separate idle deadline applies.
        let idle = start + Duration::from_secs(95);
        assert_eq!(
            stream_read_deadline(total, first, Some(idle)),
            (idle, "Provider stream stalled")
        );
    }

    #[test]
    fn headerless_stream_requires_genuine_opening_and_rejects_mismatched_event() {
        let event = |name: &str, data: &str| Frame {
            event: name.into(),
            data: data.into(),
        };
        assert!(plan_headerless_opening(&event("response.created",r#"{"type":"response.created","response":{"id":"resp_test","status":"in_progress"}}"#)).is_ok());
        assert!(
            plan_headerless_opening(&event(
                "",
                r#"{"type":"error","code":"subscription_sharing_usage_limit_exceeded"}"#
            ))
            .is_ok()
        );
        assert!(
            plan_headerless_opening(&event("response.created", r#"{"type":"response.created"}"#))
                .is_err()
        );
        assert!(
            plan_headerless_opening(&event(
                "response.created",
                r#"{"type":"response.output_item.added"}"#
            ))
            .is_err()
        );
        assert!(
            plan_headerless_opening(&event("", r#"{"type":"response.output_item.added"}"#))
                .is_err()
        );
        assert!(plan_headerless_opening(&event("", "<html>not an event</html>")).is_err());
    }

    #[test]
    fn known_json_error_codes_are_classified_without_echoing_body() {
        let error = plan_non_sse_error("application/json", Some(br#"{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"private secret"}}"#));
        assert!(error.message.contains("429"));
        assert!(!error.message.contains("private secret"));
        let error = plan_non_sse_error(
            "application/json",
            Some(br#"{"error":{"code":"subscription_sharing_unsupported_capability"}}"#),
        );
        assert!(error.message.contains("400"));
    }

    #[test]
    fn unknown_json_codes_and_mime_values_are_not_returned() {
        let error = plan_non_sse_error(
            "application/json",
            Some(br#"{"error":{"code":"private-secret"}}"#),
        );
        assert!(error.message.contains("JSON instead"));
        assert!(!error.message.contains("private-secret"));
        assert!(
            plan_non_sse_error("text/html", None)
                .message
                .contains("HTML")
        );
        assert!(
            plan_non_sse_error("", None)
                .message
                .contains("no Content-Type")
        );
        assert!(
            !plan_non_sse_error("private-secret", None)
                .message
                .contains("private-secret")
        );
        assert!(
            plan_non_sse_error(
                "application/json",
                Some(&vec![0; PLAN_ERROR_BODY_LIMIT + 1])
            )
            .message
            .contains("JSON instead")
        );
    }
}

/// Classify connection failures without returning reqwest's raw URL or source text.
pub(crate) fn network_failure_detail(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        return "timeout";
    }
    let mut current = std::error::Error::source(error);
    let mut depth = 0;
    while let Some(source) = current {
        if depth >= 16 {
            break;
        }
        let text = source.to_string().to_ascii_lowercase();
        if text.contains("dns error")
            || text.contains("failed to lookup address")
            || text.contains("name or service not known")
            || text.contains("temporary failure in name resolution")
        {
            return "dns";
        }
        if text.contains("certificate")
            || text.contains("unknownissuer")
            || text.contains("tls handshake")
            || text.contains("invalidcertificate")
        {
            return "tls";
        }
        current = source.source();
        depth += 1;
    }
    "unreachable"
}

fn model_connection_failure(error: &reqwest::Error) -> AccordError {
    match network_failure_detail(error) {
        "dns" => failure(
            "Model connection failed before response: guest DNS could not resolve the provider. Check Linux network or VPN.",
        ),
        "tls" => failure(
            "Model connection failed before response: TLS certificate or handshake failed. Check device date, guest trust store and network.",
        ),
        "timeout" => failure(
            "Model connection failed before response: provider connection timed out. Check network or try again.",
        ),
        _ => failure(
            "Model connection failed before response: provider is unreachable from Linux. Check Internet, VPN or firewall.",
        ),
    }
}

/// Accept a conventional base URL or an explicitly pasted full request URL
/// for the selected protocol, without appending the route a second time.
pub(crate) fn provider_base_path(url: &Url, protocol: ApiProtocol) -> Result<(String, bool)> {
    let path = url.path().trim_end_matches('/');
    for (suffix, expected) in [
        ("/chat/completions", ApiProtocol::OpenAiChatCompletions),
        ("/responses", ApiProtocol::OpenAiResponses),
        ("/messages", ApiProtocol::AnthropicMessages),
    ] {
        if let Some(prefix) = path.strip_suffix(suffix) {
            if protocol != expected {
                return Err(AccordError::invalid(
                    "Provider endpoint path does not match the selected API protocol",
                ));
            }
            return Ok((prefix.to_owned(), true));
        }
    }
    Ok((path.to_owned(), false))
}

fn generation_url(base: &str, protocol: ApiProtocol, route: &str) -> Result<Url> {
    let mut url = Url::parse(base).map_err(|_| AccordError::invalid("Invalid connection URL"))?;
    let (prefix, explicit) = provider_base_path(&url, protocol)?;
    let prefix = if !explicit && prefix.is_empty() {
        "/v1"
    } else {
        prefix.as_str()
    };
    url.set_path(&format!("{prefix}/{route}"));
    Ok(url)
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

struct UniqueObject;
impl<'de> serde::Deserialize<'de> for UniqueObject {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        d.deserialize_map(UniqueVisitor)?;
        Ok(Self)
    }
}
struct UniqueValue;
impl<'de> serde::Deserialize<'de> for UniqueValue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        d.deserialize_any(UniqueVisitor)?;
        Ok(Self)
    }
}
struct UniqueVisitor;
impl<'de> serde::de::Visitor<'de> for UniqueVisitor {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JSON with unique keys")
    }
    fn visit_map<M: serde::de::MapAccess<'de>>(
        self,
        mut map: M,
    ) -> std::result::Result<(), M::Error> {
        let mut keys = std::collections::HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(serde::de::Error::custom("Duplicate tool argument"));
            }
            map.next_value::<UniqueValue>()?;
        }
        Ok(())
    }
    fn visit_seq<S: serde::de::SeqAccess<'de>>(
        self,
        mut seq: S,
    ) -> std::result::Result<(), S::Error> {
        while seq.next_element::<UniqueValue>()?.is_some() {}
        Ok(())
    }
    fn visit_unit<E>(self) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_bool<E>(self, _: bool) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_i64<E>(self, _: i64) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_u64<E>(self, _: u64) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_f64<E>(self, _: f64) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_str<E>(self, _: &str) -> std::result::Result<(), E> {
        Ok(())
    }
}

impl ToolCall {
    pub fn start(&self, block_index: u32) -> Result<StreamEvent> {
        if self.id.trim().is_empty()
            || self.name.trim().is_empty()
            || self
                .id
                .chars()
                .chain(self.name.chars())
                .any(char::is_control)
        {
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
        // serde_json::Value normally accepts duplicate keys (last wins).
        // Never allow an ambiguous path, command or nested patch edit.
        serde_json::from_str::<UniqueObject>(&self.arguments).map_err(|_| invalid_stream())?;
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

    #[cfg(test)]
    fn push(&mut self, frame: &Frame) -> Result<Vec<StreamEvent>> {
        self.push_with_replay(frame, None)
    }
    fn push_with_replay(
        &mut self,
        frame: &Frame,
        replay: Option<&mut DeepSeekTurn>,
    ) -> Result<Vec<StreamEvent>> {
        match self {
            Self::Anthropic(decoder) => decoder.push(frame),
            Self::Chat(decoder) => match replay {
                Some(turn) if turn.suppress_raw() => decoder.push_with_replay(frame, Some(turn)),
                _ => decoder.push(frame),
            },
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

fn first_token_budget(plan: bool) -> Duration {
    // Reasoning and queueing in the account-backed preview can take longer
    // than generic API providers. The absolute request deadline still wins.
    Duration::from_secs(if plan { 90 } else { 60 })
}

fn response_headers_deadline(
    request_deadline: tokio::time::Instant,
    response_deadline: tokio::time::Instant,
) -> (tokio::time::Instant, &'static str) {
    if request_deadline <= response_deadline {
        (request_deadline, "Model request timed out")
    } else {
        (
            response_deadline,
            "Provider response headers timed out before streaming",
        )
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
                None,
            )
            .await;
        (result, rejected)
    }

    /// A private, live agent-turn continuation. The caller must create the
    /// turn locally and commit only assistant messages actually appended to
    /// history. Other stream entry points retain non-thinking compatibility.
    pub async fn stream_attempt_with_reasoning(
        &self,
        request: &NormalizedRequest,
        cancellation: &Cancellation,
        turn: &mut DeepSeekTurn,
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
                Some(turn),
            )
            .await;
        if result.is_err() || cancellation.is_cancelled() {
            turn.discard();
        }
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
            None,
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
        mut replay: Option<&mut DeepSeekTurn>,
    ) -> Result<()> {
        request.validate()?;
        cancellation.check()?;
        let deadline = tokio::time::Instant::now()
            .checked_add(Duration::from_millis(request.limits.timeout_ms))
            .ok_or_else(|| AccordError::invalid("Request timeout is too large"))?;
        let lease: ConnectionLease<S> = controlled(
            crate::plan_lease::acquire_checked(
                &self.connections,
                &request.model.connection_id,
                cancellation.clone(),
                deadline,
            ),
            cancellation,
            deadline,
        )
        .await?;
        let profile = lease.profile();
        let plan = matches!(profile.auth, Auth::ChatGptPlan(_));
        if plan {
            crate::probe::validate_plan_profile(profile)?;
            let (catalog, _) = controlled(
                crate::probe::fetch_plan_catalog(crate::probe::lease_access_token(&lease)?),
                cancellation,
                deadline,
            )
            .await?;
            if !catalog
                .models
                .iter()
                .any(|model| model.id == request.model.model_id)
            {
                return Err(AccordError::invalid(
                    "Selected model is not visible to the selected ChatGPT account; refresh its model catalog.",
                ));
            }
        }
        let settings = lease.model_override(&request.model.model_id);
        let mut adapted = ClientAdapters.adapt_with_override(profile, request, settings)?;
        if let Some(turn) = replay.as_deref_mut() {
            turn.prepare(
                profile,
                lease.secret().expose(),
                request,
                &mut adapted.body,
                !settings.is_some_and(|metadata| metadata.reasoning == Some(false)),
            );
        }
        // This guard zeroizes any transient provider-private reasoning strings
        // inserted into the wire JSON on every exit.
        let wire_body = PrivateRequestBody(adapted.body);
        crate::headers::record_request(profile, lease.secret().expose());
        let url = if plan {
            Url::parse("https://api.openai.com/v1/responses").expect("fixed official endpoint")
        } else {
            generation_url(&profile.base_url, profile.protocol, &adapted.path)?
        };
        let plan_client = if plan {
            Some(crate::probe::plan_http_client()?)
        } else {
            None
        };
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
        let first_token_deadline = tokio::time::Instant::now() + first_token_budget(plan);
        let initial_limit = response_headers_deadline(deadline, first_token_deadline);
        let mut response = loop {
            cancellation.check()?;
            if attempt > 0 {
                delivery.retry()?;
            }
            let mut builder = plan_client
                .as_ref()
                .unwrap_or(&self.client)
                .post(url.clone())
                .header("accept", "text/event-stream")
                .json(&wire_body.0);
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
                            model_connection_failure(&error)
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
                    if !plan
                        && attempt == 0
                        && error
                            .message
                            .starts_with("Model connection failed before response") =>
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
            if plan {
                // OAuth quota and auth errors must never trigger replay, model
                // switching, account switching or an alternate billing path.
                return Err(crate::probe::plan_status_error(status));
            }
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
        let media_type = content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        let status = response.status();
        let mut headerless_plan =
            plan && status == StatusCode::OK && !response.headers().contains_key("content-type");
        if plan && status == StatusCode::NO_CONTENT {
            return Err(failure(
                "ChatGPT plan returned HTTP 204 No Content; no model response was provided. No automatic replay or account fallback.",
            ));
        }
        if !media_type.eq_ignore_ascii_case("text/event-stream") && !headerless_plan {
            if plan {
                let mut bytes = Zeroizing::new(Vec::new());
                if media_type.eq_ignore_ascii_case("application/json")
                    || media_type.eq_ignore_ascii_case("application/problem+json")
                {
                    loop {
                        let chunk = controlled_until(
                            async {
                                response.chunk().await.map_err(|_| failure("Could not read ChatGPT plan diagnostic response; no automatic replay"))
                            },
                            cancellation,
                            stream_read_deadline(deadline, first_token_deadline, None),
                        ).await?;
                        let Some(chunk) = chunk else {
                            break;
                        };
                        if chunk.len() > PLAN_ERROR_BODY_LIMIT.saturating_sub(bytes.len()) {
                            bytes.zeroize();
                            break;
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                }
                let mut error = plan_non_sse_error(&media_type, Some(&bytes));
                error
                    .message
                    .push_str(&format!(" Actual HTTP status: {}.", status.as_u16()));
                return Err(error);
            }
            return Err(failure("Expected a provider SSE response"));
        }
        let mut guard = Guard::default();
        let mut sse = SseDecoder::default();
        let mut decoder = if plan {
            Decoder::Responses(openai_responses::Decoder::plan())
        } else {
            Decoder::new(profile.protocol)
        };
        let mut idle_deadline = None;
        let mut opening_bytes = 0usize;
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
                if headerless_plan {
                    return Err(failure(
                        "ChatGPT plan HTTP 200 without Content-Type ended before a valid opening event; no model response was provided. No automatic replay.",
                    ));
                }
                sse.eof()?;
                return Err(invalid_stream());
            };
            if headerless_plan {
                opening_bytes = opening_bytes.saturating_add(chunk.len());
                if opening_bytes > PLAN_ERROR_BODY_LIMIT {
                    return Err(failure(
                        "ChatGPT plan HTTP 200 without Content-Type exceeded the opening event verification limit. No automatic replay.",
                    ));
                }
            }
            for frame in sse.push(&chunk) {
                let mut frame = frame?;
                if headerless_plan {
                    plan_headerless_opening(&frame)?;
                    headerless_plan = false;
                }
                let decoded = decoder.push_with_replay(&frame, replay.as_deref_mut());
                // Best-effort wipe of the joined raw SSE frame in the private
                // replay path, including malformed frames. HTTP/parser buffers
                // are transient and never persisted; this is not an OS RAM
                // zeroization guarantee.
                if replay.as_deref().is_some_and(DeepSeekTurn::suppress_raw) {
                    frame.data.zeroize();
                }
                let decoded = decoded?;
                let terminal = decoded.iter().any(|event| {
                    matches!(
                        event,
                        StreamEvent::Finished(FinishReason::Stop | FinishReason::ToolUse)
                    )
                });
                if let Some(turn) = replay.as_deref_mut()
                    && let Some(text) = turn.live_preview(lease.secret().expose(), terminal)
                {
                    cancellation.check()?;
                    if let Err(error) = guard.deliver(
                        &mut delivery,
                        lease.secret().expose(),
                        StreamEvent::VendorReasoningDelta { text },
                    ) {
                        *sink_failed = true;
                        return Err(error);
                    }
                }
                for event in decoded {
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
                    let eligible = matches!(
                        &event,
                        StreamEvent::Finished(FinishReason::Stop | FinishReason::ToolUse)
                    );
                    if let Err(error) = guard.deliver(&mut delivery, lease.secret().expose(), event)
                    {
                        *sink_failed = true;
                        return Err(error);
                    }
                    if done {
                        if let Some(turn) = replay.as_deref_mut() {
                            turn.finish(lease.secret().expose(), eligible);
                        }
                        return Ok(());
                    }
                }
            }
        }
    }
}

fn http_error(status: StatusCode) -> AccordError {
    let detail = match status.as_u16() {
        400 | 422 => {
            "provider rejected request; check selected model ID, protocol and supported parameters"
        }
        401 => "API key rejected; update the saved provider credential",
        402 => "provider requires payment or available balance",
        403 => "provider denied access; check account permissions or network restrictions",
        404 | 405 => "endpoint or model not found; check base URL, protocol and model ID",
        429 => "provider rate or quota limit reached",
        500..=599 => "provider unavailable; retry later",
        _ => "provider rejected the request",
    };
    AccordError {
        kind: ErrorKind::Transport,
        message: format!(
            "Provider HTTP {}: {}; response body and headers withheld",
            status.as_u16(),
            detail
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
                    None,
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
