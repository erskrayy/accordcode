//! Provider-private, process/turn-scoped DeepSeek reasoning continuation.
//! No serde implementation, raw-trace getter, global cache, or disk storage.
use std::io::{self, Write};

use accordcode_domain::{ConnectionProfile, ContentBlock, Message, MessageRole, NormalizedRequest};
use aws_lc_rs::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::Serialize;
use serde_json::{Value, json};
use zeroize::{Zeroize, Zeroizing};

use crate::profiles::is_official_deepseek_chat;

const MAX_TRACE_BYTES: usize = 256 * 1024;
const MAX_TURN_TRACE_BYTES: usize = 1024 * 1024;
const MAX_ASSISTANTS: usize = 32;
const MAX_HASH_BYTES: usize = 4 * 1024 * 1024;
const MAX_HISTORY_HASH_BYTES: usize = 8 * 1024 * 1024;
const MAX_MESSAGES: usize = 1024;
type Digest = [u8; 32];

struct Receipt {
    message: Digest,
    trace: Zeroizing<Box<str>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DeepSeekReplayMode {
    Inactive,
    Thinking,
    Compatibility,
}

/// Create once per *agent run*, never share or retain across user turns.
/// The only public operations expose mode and commit an already-generated
/// assistant message. Raw reasoning stays inside the gateway.
pub struct DeepSeekTurn {
    nonce: Zeroizing<[u8; 32]>,
    disabled: bool,
    mode: DeepSeekReplayMode,
    scope: Option<Digest>,
    receipts: Vec<Receipt>,
    used: usize,
    prefix: Option<(usize, Digest)>,
    request_prefix: Option<(usize, Digest)>,
    pending: Zeroizing<String>,
    saw_exact_field: bool,
    completed: bool,
    preview_enabled: bool,
    preview_offset: usize,
    preview_blocked: bool,
}

impl Default for DeepSeekTurn {
    fn default() -> Self {
        Self::new()
    }
}

impl DeepSeekTurn {
    pub fn new() -> Self {
        let mut nonce = Zeroizing::new([0; 32]);
        let disabled = SystemRandom::new().fill(nonce.as_mut()).is_err();
        Self {
            nonce,
            disabled,
            mode: DeepSeekReplayMode::Inactive,
            scope: None,
            receipts: Vec::new(),
            used: 0,
            prefix: None,
            request_prefix: None,
            pending: Zeroizing::new(String::new()),
            saw_exact_field: false,
            completed: false,
            preview_enabled: false,
            preview_offset: 0,
            preview_blocked: false,
        }
    }

    pub fn mode(&self) -> DeepSeekReplayMode {
        self.mode
    }

    /// Opt in to a live-only, credential-checked preview of the documented
    /// reasoning_content. Exact receipts stay private and unmodified.
    pub fn enable_live_preview(&mut self) {
        self.preview_enabled = true;
    }

    fn clear_pending(&mut self) {
        self.pending.zeroize();
        self.pending.clear();
        self.request_prefix = None;
        self.saw_exact_field = false;
        self.completed = false;
        self.preview_offset = 0;
        self.preview_blocked = false;
    }

    /// Cancellation, compaction, credential/model switch or an incomplete
    /// response must not leave reusable receipts for a later request.
    pub fn discard(&mut self) {
        self.disabled = true;
        self.clear_pending();
        self.receipts.clear();
        self.used = 0;
        self.prefix = None;
        self.scope = None;
    }

    fn key(&self) -> hmac::Key {
        hmac::Key::new(hmac::HMAC_SHA256, self.nonce.as_ref())
    }

    fn digest(ctx: hmac::Context) -> Digest {
        let tag = ctx.sign();
        let mut digest = [0; 32];
        digest.copy_from_slice(tag.as_ref());
        digest
    }

    fn serialized_bounded<T: Serialize>(
        &self,
        domain: &[u8],
        value: &T,
        limit: usize,
    ) -> Option<(Digest, usize)> {
        let mut ctx = hmac::Context::with_key(&self.key());
        ctx.update(domain);
        let mut writer = HashWriter {
            ctx: &mut ctx,
            remaining: limit.min(MAX_HASH_BYTES),
        };
        let before = writer.remaining;
        serde_json::to_writer(&mut writer, value).ok()?;
        let written = before - writer.remaining;
        Some((Self::digest(ctx), written))
    }
    fn serialized<T: Serialize>(&self, domain: &[u8], value: &T) -> Option<Digest> {
        self.serialized_bounded(domain, value, MAX_HASH_BYTES)
            .map(|(hash, _)| hash)
    }

    fn scope(
        &self,
        profile: &ConnectionProfile,
        key: &[u8],
        request: &NormalizedRequest,
    ) -> Option<Digest> {
        // Bind the credential bytes as well as the secret ref: an externally
        // rotated key under the same ref must also invalidate replay.
        let profile_hash = self.serialized(b"profile", profile)?;
        let request_hash = self.serialized(
            b"request-scope",
            &(&request.model, &request.system, &request.tools),
        )?;
        let mut ctx = hmac::Context::with_key(&self.key());
        ctx.update(b"deepseek-turn-scope-v1");
        ctx.update(&profile_hash);
        ctx.update(&request_hash);
        ctx.update(&(key.len() as u64).to_le_bytes());
        ctx.update(key);
        Some(Self::digest(ctx))
    }

    fn message_digest(&self, message: &Message) -> Option<Digest> {
        self.serialized(b"assistant-message", message)
    }
    fn step_bounded(
        &self,
        previous: &Digest,
        message: &Message,
        remaining: usize,
    ) -> Option<(Digest, usize)> {
        let (message, written) = self.serialized_bounded(b"history-message", message, remaining)?;
        let mut ctx = hmac::Context::with_key(&self.key());
        ctx.update(b"history-chain-v1");
        ctx.update(previous);
        ctx.update(&message);
        Some((Self::digest(ctx), written))
    }
    fn step(&self, previous: &Digest, message: &Message) -> Option<Digest> {
        self.step_bounded(previous, message, MAX_HASH_BYTES)
            .map(|(hash, _)| hash)
    }
    fn chain(&self, messages: &[Message]) -> Option<Digest> {
        if messages.len() > MAX_MESSAGES {
            return None;
        }
        let mut current = [0; 32];
        let mut remaining = MAX_HISTORY_HASH_BYTES;
        for message in messages {
            let (next, written) = self.step_bounded(&current, message, remaining)?;
            current = next;
            remaining -= written;
        }
        Some(current)
    }

    /// Only a complete history produced by this live turn may enable thinking.
    /// Existing saved history, a modified prefix, or any missing receipt falls
    /// back to the existing non-thinking dialect. No partial replay is sent.
    pub(crate) fn prepare(
        &mut self,
        profile: &ConnectionProfile,
        key: &[u8],
        request: &NormalizedRequest,
        body: &mut Value,
        reasoning_allowed: bool,
    ) -> bool {
        let tools = !request.tools.is_empty()
            || request
                .messages
                .iter()
                .flat_map(|m| &m.content)
                .any(|block| {
                    matches!(
                        block,
                        ContentBlock::ToolUse { .. } | ContentBlock::ToolResult { .. }
                    )
                });
        if !is_official_deepseek_chat(profile) || !tools {
            if self.scope.is_some() {
                self.discard();
            }
            self.mode = DeepSeekReplayMode::Inactive;
            return false; // other providers/text-only: normal behavior
        }
        self.mode = DeepSeekReplayMode::Compatibility;
        // A successful response not committed to actual agent history cannot
        // be reused, even if the next request appears to match.
        if self.completed {
            self.discard();
        }
        self.clear_pending();
        if self.disabled
            || !reasoning_allowed
            || self.receipts.len() >= MAX_ASSISTANTS
            || request.messages.len() > MAX_MESSAGES
        {
            self.discard();
            return false;
        }
        let Some(scope) = self.scope(profile, key, request) else {
            self.discard();
            return false;
        };
        if self.scope.is_some_and(|old| old != scope) {
            self.discard();
            return false;
        }
        let Some(chain) = self.chain(&request.messages) else {
            self.discard();
            return false;
        };
        let assistants = request
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .collect::<Vec<_>>();
        if assistants.len() != self.receipts.len()
            || assistants
                .iter()
                .zip(&self.receipts)
                .any(|(m, r)| self.message_digest(m) != Some(r.message))
        {
            self.discard();
            return false;
        }
        if let Some((count, expected)) = self.prefix
            && (count > request.messages.len()
                || self.chain(&request.messages[..count]) != Some(expected))
        {
            self.discard();
            return false;
        }
        let Some(wire) = body.get_mut("messages").and_then(Value::as_array_mut) else {
            self.discard();
            return false;
        };
        let wire_count = wire
            .iter()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
            .count();
        if wire_count != self.receipts.len() {
            self.discard();
            return false;
        }
        // All checks happen before the first raw trace is copied into the
        // private wire body. Values are erased by PrivateRequestBody::drop.
        for (message, receipt) in wire
            .iter_mut()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
            .zip(&self.receipts)
        {
            message["reasoning_content"] = Value::String((**receipt.trace).to_owned());
        }
        body["thinking"] = json!({"type":"enabled"});
        // Reserve once while empty: the private pending buffer never reallocates
        // with reasoning bytes inside it. Successful receipts use exact-size
        // boxed strings so the total memory bound reflects the trace bytes.
        if self.pending.capacity() < MAX_TRACE_BYTES {
            self.pending.reserve_exact(MAX_TRACE_BYTES);
        }
        self.scope = Some(scope);
        self.request_prefix = Some((request.messages.len(), chain));
        self.mode = DeepSeekReplayMode::Thinking;
        true
    }

    pub(crate) fn suppress_raw(&self) -> bool {
        self.mode != DeepSeekReplayMode::Inactive
    }

    /// Called with the upstream string directly (no trim, normalization or
    /// alternate reasoning fields). Oversize or non-exact captures invalidate
    /// the entire turn and continue with explicit compatibility next request.
    pub(crate) fn capture(&mut self, exact: Option<&str>) {
        if self.mode != DeepSeekReplayMode::Thinking || self.disabled {
            return;
        }
        let Some(text) = exact else {
            self.discard();
            return;
        };
        if self.pending.len().saturating_add(text.len()) > MAX_TRACE_BYTES
            || self
                .used
                .saturating_add(self.pending.len())
                .saturating_add(text.len())
                > MAX_TURN_TRACE_BYTES
        {
            self.discard();
            return;
        }
        self.saw_exact_field = true;
        self.pending.push_str(text);
    }

    /// Read only the new safe portion, withholding any suffix that might
    /// become the credential across SSE chunks. Never alter exact replay.
    pub(crate) fn live_preview(&mut self, key: &[u8], terminal: bool) -> Option<String> {
        if !self.preview_enabled
            || self.preview_blocked
            || self.disabled
            || self.mode != DeepSeekReplayMode::Thinking
        {
            return None;
        }
        let key = std::str::from_utf8(key)
            .ok()
            .filter(|key| !key.is_empty() && key.is_ascii())?;
        let text = self.pending.get(self.preview_offset..)?;
        if text.contains(key) {
            self.preview_blocked = true;
            return None;
        }
        let held = if terminal {
            0
        } else {
            (1..=text.len().min(key.len() - 1))
                .rev()
                .find(|n| text.ends_with(&key[..*n]))
                .unwrap_or(0)
        };
        let safe = &text[..text.len() - held];
        self.preview_offset += safe.len();
        (!safe.is_empty()).then(|| safe.to_owned())
    }

    pub(crate) fn finish(&mut self, key: &[u8], eligible: bool) {
        if self.mode != DeepSeekReplayMode::Thinking || self.disabled {
            return;
        }
        let echoes_key =
            std::str::from_utf8(key).map_or(true, |k| k.is_empty() || self.pending.contains(k));
        if !eligible || !self.saw_exact_field || echoes_key {
            self.discard();
            return;
        }
        self.completed = true;
    }

    /// Commit only an actual assistant message accepted by the agent after
    /// terminal upstream success. The trace itself is never returned.
    pub fn record_assistant(&mut self, message: &Message) {
        if self.mode != DeepSeekReplayMode::Thinking || self.disabled {
            return;
        }
        if !self.completed || message.role != MessageRole::Assistant {
            self.discard();
            return;
        }
        let Some((count, prefix)) = self.request_prefix else {
            self.discard();
            return;
        };
        let Some(message_hash) = self.message_digest(message) else {
            self.discard();
            return;
        };
        let Some(next) = self.step(&prefix, message) else {
            self.discard();
            return;
        };
        let trace = Zeroizing::new(Box::<str>::from(self.pending.as_str()));
        self.used += trace.len();
        self.receipts.push(Receipt {
            message: message_hash,
            trace,
        });
        self.prefix = Some((count + 1, next));
        self.clear_pending();
    }
}

/// Hash directly into a bounded HMAC without retaining serialized messages,
/// tool arguments or credentials in a temporary JSON buffer.
struct HashWriter<'a> {
    ctx: &'a mut hmac::Context,
    remaining: usize,
}
impl Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::Error::other("private fingerprint bound exceeded"));
        }
        self.ctx.update(bytes);
        self.remaining -= bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Own the temporary wire JSON and wipe injected reasoning strings on every
/// exit. TLS/HTTP serialization necessarily copies the request for delivery.
pub(crate) struct PrivateRequestBody(pub Value);
impl Drop for PrivateRequestBody {
    fn drop(&mut self) {
        if let Some(messages) = self.0.get_mut("messages").and_then(Value::as_array_mut) {
            for message in messages {
                if let Some(Value::String(text)) = message.get_mut("reasoning_content") {
                    text.zeroize();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClientAdapters, openai_chat::Decoder, sse::Frame};
    use accordcode_domain::{
        ApiProtocol, Auth, ClientAdapter, ClientProfile, FinishReason, ModelRef, RequestLimits,
        StreamEvent, ToolDefinition,
    };
    use std::collections::BTreeMap;

    const KEY: &[u8] = b"fixture-private-key";
    const TRACE_1: &str = "  first\nstep 中文 ";
    const TRACE_2: &str = "\tsecond\r\n untouched ";
    fn setup() -> (ConnectionProfile, NormalizedRequest, Message, Message) {
        let profile = ConnectionProfile {
            id: "fixture".to_owned().try_into().unwrap(),
            name: "DeepSeek".into(),
            base_url: "https://api.deepseek.com".into(),
            protocol: ApiProtocol::OpenAiChatCompletions,
            client_profile: ClientProfile::Default,
            auth: Auth::ApiKey("lease-key".to_owned().try_into().unwrap()),
            model_ids: vec!["deepseek-flash".into(), "deepseek-v4-pro".into()],
            headers: BTreeMap::new(),
            model_cache: None,
        };
        let request = NormalizedRequest {
            model: ModelRef {
                connection_id: profile.id.clone(),
                model_id: "deepseek-flash".into(),
            },
            system: Some("Do not expose private reasoning".into()),
            messages: vec![Message {
                role: MessageRole::User,
                content: vec![ContentBlock::Text {
                    text: "read the fixture".into(),
                }],
            }],
            tools: vec![ToolDefinition {
                name: "read_file".into(),
                description: "fixture".into(),
                input_schema: json!({"type":"object"}),
            }],
            limits: RequestLimits {
                max_output_tokens: 1024,
                timeout_ms: 10000,
            },
            temperature: None,
            reasoning_effort: Default::default(),
        };
        let assistant = Message {
            role: MessageRole::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "call_1".into(),
                name: "read_file".into(),
                input: json!({"path":"example.txt"}),
            }],
        };
        let result = Message {
            role: MessageRole::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: "call_1".into(),
                content: "same fixture".into(),
                is_error: false,
            }],
        };
        (profile, request, assistant, result)
    }
    fn body(profile: &ConnectionProfile, request: &NormalizedRequest) -> Value {
        ClientAdapters.adapt(profile, request).unwrap().body
    }
    fn wire_frame(delta: Value, finish: Option<&str>) -> Frame {
        Frame {
            event: String::new(),
            data: json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]}).to_string(),
        }
    }
    fn first_completed() -> (
        DeepSeekTurn,
        ConnectionProfile,
        NormalizedRequest,
        Message,
        Message,
    ) {
        let (profile, request, assistant, result) = setup();
        let mut turn = DeepSeekTurn::new();
        let mut json = body(&profile, &request);
        assert!(turn.prepare(&profile, KEY, &request, &mut json, true));
        assert_eq!(json["thinking"]["type"], "enabled");
        let mut decoder = Decoder::default();
        let mut all = Vec::new();
        for trace in [TRACE_1, TRACE_2] {
            all.extend(
                decoder
                    .push_with_replay(
                        &wire_frame(json!({"reasoning_content":trace}), None),
                        Some(&mut turn),
                    )
                    .unwrap(),
            );
        }
        all.extend(decoder.push_with_replay(&wire_frame(json!({"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"example.txt\"}"}}]}),None),Some(&mut turn)).unwrap());
        all.extend(
            decoder
                .push_with_replay(&wire_frame(json!({}), Some("tool_calls")), Some(&mut turn))
                .unwrap(),
        );
        all.extend(
            decoder
                .push_with_replay(
                    &Frame {
                        event: String::new(),
                        data: "[DONE]".into(),
                    },
                    Some(&mut turn),
                )
                .unwrap(),
        );
        assert!(
            all.iter()
                .any(|e| matches!(e, StreamEvent::Finished(FinishReason::ToolUse)))
        );
        assert_eq!(
            all.iter()
                .filter(|e| matches!(e,StreamEvent::ReasoningDelta{text,..} if text.is_empty()))
                .count(),
            2
        );
        let public = serde_json::to_string(&all).unwrap();
        assert!(
            !public.contains("first") && !public.contains("second") && !public.contains("中文")
        );
        turn.finish(KEY, true);
        turn.record_assistant(&assistant);
        (turn, profile, request, assistant, result)
    }
    fn followup(
        mut request: NormalizedRequest,
        assistant: Message,
        result: Message,
    ) -> NormalizedRequest {
        request.messages.push(assistant);
        request.messages.push(result);
        request
    }
    fn assert_compatibility(
        turn: &mut DeepSeekTurn,
        profile: &ConnectionProfile,
        key: &[u8],
        request: &NormalizedRequest,
    ) {
        let mut json = body(profile, request);
        assert!(!turn.prepare(profile, key, request, &mut json, true));
        assert_eq!(json["thinking"]["type"], "disabled");
        assert!(
            json["messages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m.get("reasoning_content").is_none())
        );
    }

    #[test]
    fn exact_live_reasoning_replayed_only_in_assistant_wire_body() {
        let (mut turn, profile, request, assistant, result) = first_completed();
        let next = followup(request, assistant, result);
        let mut json = body(&profile, &next);
        assert!(turn.prepare(&profile, KEY, &next, &mut json, true));
        assert_eq!(json["thinking"]["type"], "enabled");
        let messages = json["messages"].as_array().unwrap();
        let assistant = messages.iter().find(|m| m["role"] == "assistant").unwrap();
        assert_eq!(
            assistant["reasoning_content"],
            format!("{TRACE_1}{TRACE_2}")
        );
        assert_eq!(
            assistant["tool_calls"][0]["function"]["arguments"],
            "{\"path\":\"example.txt\"}"
        );
        assert!(
            messages
                .iter()
                .filter(|m| m["role"] != "assistant")
                .all(|m| m.get("reasoning_content").is_none())
        );
        assert!(
            serde_json::to_string(&next)
                .unwrap()
                .find(TRACE_1)
                .is_none()
        );
        // Simulate a second completed upstream response with exact empty
        // reasoning field and a subsequent tool result. It may be committed.
        turn.capture(Some(""));
        turn.finish(KEY, true);
        let second = Message {
            role: MessageRole::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "call_2".into(),
                name: "read_file".into(),
                input: json!({"path":"other.txt"}),
            }],
        };
        turn.record_assistant(&second);
        let third = followup(
            next,
            second,
            Message {
                role: MessageRole::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: "call_2".into(),
                    content: "next".into(),
                    is_error: false,
                }],
            },
        );
        let mut json = body(&profile, &third);
        assert!(turn.prepare(&profile, KEY, &third, &mut json, true));
        let traces = json["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "assistant")
            .map(|m| m["reasoning_content"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(traces, vec![format!("{TRACE_1}{TRACE_2}").as_str(), ""]);
    }

    #[test]
    fn missing_or_modified_history_falls_back_without_any_replay() {
        let (turn, profile, request, assistant, result) = first_completed();
        let next = followup(request, assistant, result);
        drop(turn); // Restart/new user turn: no prior reasoning is persisted.
        assert_compatibility(&mut DeepSeekTurn::new(), &profile, KEY, &next);
        let (mut turn, profile, request, assistant, result) = first_completed();
        let mut next = followup(request, assistant, result);
        next.messages[0].content = vec![ContentBlock::Text {
            text: "modified earlier user message".into(),
        }];
        assert_compatibility(&mut turn, &profile, KEY, &next);
        let (mut turn, profile, request, mut assistant, result) = first_completed();
        assistant.content = vec![ContentBlock::ToolUse {
            id: "call_1".into(),
            name: "read_file".into(),
            input: json!({"path":"changed.txt"}),
        }];
        assert_compatibility(
            &mut turn,
            &profile,
            KEY,
            &followup(request, assistant, result),
        );
    }

    #[test]
    fn provider_model_account_and_scope_changes_never_receive_old_reasoning() {
        let (mut turn, profile, request, assistant, result) = first_completed();
        let next = followup(request, assistant, result);
        assert_compatibility(&mut turn, &profile, b"rotated-key-with-same-ref", &next);

        let (mut turn, mut profile, request, assistant, result) = first_completed();
        profile.auth = Auth::ApiKey("different-secret-ref".to_owned().try_into().unwrap());
        assert_compatibility(
            &mut turn,
            &profile,
            KEY,
            &followup(request, assistant, result),
        );

        let (mut turn, profile, request, assistant, result) = first_completed();
        let mut next = followup(request, assistant, result);
        next.model.model_id = "deepseek-v4-pro".into();
        assert_compatibility(&mut turn, &profile, KEY, &next);

        let (mut turn, mut profile, request, assistant, result) = first_completed();
        let next = followup(request, assistant, result);
        profile.base_url = "https://other-provider.invalid/v1".into();
        let mut wire = body(&profile, &next);
        assert!(!turn.prepare(&profile, KEY, &next, &mut wire, true));
        assert!(
            wire["messages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m.get("reasoning_content").is_none())
        );

        let (mut turn, profile, request, assistant, result) = first_completed();
        let mut next = followup(request, assistant, result);
        next.system = Some("changed system instructions".into());
        assert_compatibility(&mut turn, &profile, KEY, &next);
    }

    #[test]
    fn invalid_partial_oversized_or_credential_echo_traces_fail_closed() {
        for case in [
            "missing",
            "oversize",
            "cancel",
            "alternative",
            "uncommitted",
            "echo",
            "ineligible",
        ] {
            let (profile, request, assistant, result) = setup();
            let mut turn = DeepSeekTurn::new();
            let mut initial = body(&profile, &request);
            assert!(turn.prepare(&profile, KEY, &request, &mut initial, true));
            match case {
                "missing" => turn.finish(KEY, true),
                "oversize" => turn.capture(Some(&"x".repeat(MAX_TRACE_BYTES + 1))),
                "cancel" => {
                    turn.capture(Some("partial"));
                    turn.discard();
                }
                "alternative" => turn.capture(None),
                "uncommitted" => {
                    turn.capture(Some("complete"));
                    turn.finish(KEY, true);
                }
                "echo" => {
                    turn.capture(Some("fixture-"));
                    turn.capture(Some("private-key"));
                    turn.finish(KEY, true);
                }
                "ineligible" => {
                    turn.capture(Some("partial"));
                    turn.finish(KEY, false);
                }
                _ => unreachable!(),
            }
            if case != "uncommitted" {
                turn.record_assistant(&assistant);
            }
            assert_compatibility(
                &mut turn,
                &profile,
                KEY,
                &followup(request, assistant, result),
            );
            assert!(turn.receipts.is_empty() && turn.pending.is_empty());
        }
        let (profile, request, _, _) = setup();
        let mut turn = DeepSeekTurn::new();
        let mut json = body(&profile, &request);
        assert!(!turn.prepare(&profile, KEY, &request, &mut json, false));
        assert_eq!(json["thinking"]["type"], "disabled");
    }
    #[test]
    fn reasoning_replay_budget_is_bounded_across_many_successful_calls() {
        let (profile, mut request, _, _) = setup();
        let mut turn = DeepSeekTurn::new();
        // 4 x 256 KiB fills the exact per-turn cap; the next trace must
        // invalidate every previous receipt, not partially replay history.
        let trace = "x".repeat(MAX_TRACE_BYTES);
        for index in 0..5 {
            let mut wire = body(&profile, &request);
            assert!(turn.prepare(&profile, KEY, &request, &mut wire, true));
            assert!(turn.pending.capacity() >= MAX_TRACE_BYTES);
            turn.capture(Some(&trace));
            turn.finish(KEY, true);
            let assistant = Message {
                role: MessageRole::Assistant,
                content: vec![ContentBlock::ToolUse {
                    id: format!("call_{index}"),
                    name: "read_file".into(),
                    input: json!({"path":format!("file{index}")}),
                }],
            };
            let result = Message {
                role: MessageRole::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: format!("call_{index}"),
                    content: "fixture".into(),
                    is_error: false,
                }],
            };
            turn.record_assistant(&assistant);
            if index < 4 {
                assert_eq!(turn.used, (index + 1) * MAX_TRACE_BYTES);
            }
            request = followup(request, assistant, result);
        }
        assert!(turn.receipts.is_empty() && turn.pending.is_empty());
        assert_compatibility(&mut turn, &profile, KEY, &request);
    }

    #[test]
    fn owner_preview_is_opt_in_exact_and_blocks_split_credentials() {
        let (profile, request, _, _) = setup();
        let mut turn = DeepSeekTurn::new();
        let mut wire = body(&profile, &request);
        assert!(turn.prepare(&profile, KEY, &request, &mut wire, true));
        turn.capture(Some("first 中文 "));
        assert!(turn.live_preview(KEY, false).is_none());
        turn.enable_live_preview();
        assert_eq!(
            turn.live_preview(KEY, false).as_deref(),
            Some("first 中文 ")
        );
        let key = std::str::from_utf8(KEY).unwrap();
        let (prefix, suffix) = key.split_at(key.len() / 2);
        turn.capture(Some(prefix));
        assert!(turn.live_preview(KEY, false).is_none());
        turn.capture(Some(suffix));
        assert!(turn.live_preview(KEY, false).is_none());
        turn.capture(Some("not shown after credential echo"));
        assert!(turn.live_preview(KEY, true).is_none());
        turn.finish(KEY, true);
        assert!(turn.disabled);
    }

    #[test]
    fn preview_does_not_change_exact_same_turn_replay() {
        let (profile, request, assistant, result) = setup();
        let mut turn = DeepSeekTurn::new();
        turn.enable_live_preview();
        let mut wire = body(&profile, &request);
        assert!(turn.prepare(&profile, KEY, &request, &mut wire, true));
        let exact = [" first\n", "中文  🤝"];
        for text in exact {
            turn.capture(Some(text));
            assert_eq!(turn.live_preview(KEY, false).as_deref(), Some(text));
        }
        turn.finish(KEY, true);
        turn.record_assistant(&assistant);
        let next = followup(request, assistant, result);
        let mut wire = body(&profile, &next);
        assert!(turn.prepare(&profile, KEY, &next, &mut wire, true));
        let a = wire["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "assistant")
            .unwrap();
        assert_eq!(a["reasoning_content"], exact.concat());
        assert!(
            serde_json::to_string(&accordcode_domain::StreamEvent::VendorReasoningDelta {
                text: "preview".into()
            })
            .is_err()
        );
    }

    #[test]
    fn alternate_reasoning_shape_never_exposes_raw_text_or_fakes_a_receipt() {
        let (profile, request, assistant, result) = setup();
        let mut turn = DeepSeekTurn::new();
        let mut wire = body(&profile, &request);
        assert!(turn.prepare(&profile, KEY, &request, &mut wire, true));
        let mut decoder = Decoder::default();
        let events = decoder
            .push_with_replay(
                &wire_frame(
                    json!({"reasoning":{"content":"not exact thinking text"}}),
                    None,
                ),
                Some(&mut turn),
            )
            .unwrap();
        assert!(
            matches!(events.as_slice(),[StreamEvent::ReasoningDelta{text,..}] if text.is_empty())
        );
        turn.finish(KEY, true);
        turn.record_assistant(&assistant);
        assert_compatibility(
            &mut turn,
            &profile,
            KEY,
            &followup(request, assistant, result),
        );
    }
}
