use accordcode_domain::{
    AccordError, AdaptedRequest, ApiProtocol, Auth, ClientAdapter, ClientProfile,
    ConnectionProfile, ContentBlock, ErrorKind, ModelMetadata, NormalizedRequest, Result,
};

use crate::{anthropic, openai_chat, openai_responses, transport::validate};

type Encoder = fn(&NormalizedRequest) -> Result<AdaptedRequest>;

/// Registry for normalized API requests. Native Claude traffic uses LocalGateway.
/// Verified client profiles reuse the encoder for their wire protocol; this
/// records compatibility and does not emulate those clients.
pub struct ClientAdapters;

/// The actual applied effort; unsupported connections/models preserve provider defaults.
/// UI callers can compare this with the preference to display an Auto fallback.
pub fn reasoning_efforts(
    connection: &ConnectionProfile,
    model_id: &str,
) -> &'static [accordcode_domain::ReasoningEffort] {
    use accordcode_domain::ReasoningEffort::*;
    let official = url::Url::parse(&connection.base_url).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("api.openai.com")
            && url.port_or_known_default() == Some(443)
            && matches!(url.path().trim_end_matches('/'), "" | "/v1")
    });
    if !official {
        return &[Auto];
    }
    if connection.protocol == ApiProtocol::OpenAiResponses && extended_reasoning_model(model_id) {
        // These exact Responses models document low through max; do not infer
        // support from provider names or other compatible endpoints.
        &[Auto, Low, Medium, High, Xhigh, Max]
    } else if matches!(
        connection.protocol,
        ApiProtocol::OpenAiResponses | ApiProtocol::OpenAiChatCompletions
    ) && supported_reasoning_model(model_id)
        && !extended_reasoning_model(model_id)
    {
        &[Auto, Low, Medium, High]
    } else {
        &[Auto]
    }
}

pub fn effective_reasoning_effort(
    connection: &ConnectionProfile,
    model_id: &str,
    preferred: accordcode_domain::ReasoningEffort,
) -> accordcode_domain::ReasoningEffort {
    if reasoning_efforts(connection, model_id).contains(&preferred) {
        preferred
    } else {
        accordcode_domain::ReasoningEffort::Auto
    }
}

/// The official DeepSeek Chat Completions dialect has provider-specific token
/// limits and requires reasoning history for tool-enabled requests. Do not
/// inject these parameters into other OpenAI-compatible providers.
pub fn is_official_deepseek_chat(connection: &ConnectionProfile) -> bool {
    connection.protocol == ApiProtocol::OpenAiChatCompletions
        && url::Url::parse(&connection.base_url).is_ok_and(|url| {
            url.scheme() == "https"
                && url.host_str() == Some("api.deepseek.com")
                && url.port_or_known_default() == Some(443)
        })
}

fn extended_reasoning_model(model_id: &str) -> bool {
    matches!(
        model_id,
        "gpt-6.1-sol"
            | "gpt-6.2-sol"
            | "gpt-6.2-astra"
            | "gpt-6.3-astra"
            | "gpt-6-astra"
            | "gpt-6-sol"
            | "gpt-6.1-terra"
            | "gpt-6-luna"
    )
}

pub(crate) fn supported_reasoning_model(model_id: &str) -> bool {
    extended_reasoning_model(model_id)
        || matches!(
            model_id,
            "o3" | "o3-mini" | "o4-mini" | "gpt-5" | "gpt-5-mini" | "gpt-5-nano"
        )
}

impl ClientAdapter for ClientAdapters {
    fn supports(&self, protocol: ApiProtocol, profile: ClientProfile) -> bool {
        encoder(profile, protocol).is_some()
    }

    fn adapt(
        &self,
        connection: &ConnectionProfile,
        request: &NormalizedRequest,
    ) -> Result<AdaptedRequest> {
        self.adapt_with_override(connection, request, None)
    }
}

impl ClientAdapters {
    pub fn adapt_with_override(
        &self,
        connection: &ConnectionProfile,
        request: &NormalizedRequest,
        settings: Option<&ModelMetadata>,
    ) -> Result<AdaptedRequest> {
        let plan = matches!(connection.auth, Auth::ChatGptPlan(_));
        if plan {
            crate::probe::validate_plan_profile(connection)?;
        }
        let encode = encoder(connection.client_profile, connection.protocol).ok_or_else(|| {
            unsupported("Selected client profile has no adapter for this normalized API protocol")
        })?;
        validate(request, connection.protocol)?;
        if request.model.connection_id != connection.id
            || !connection.model_ids.contains(&request.model.model_id)
        {
            return Err(AccordError::invalid(
                "Model is not configured for this connection",
            ));
        }
        let mut effective = request.clone();
        effective.reasoning_effort = effective_reasoning_effort(
            connection,
            &request.model.model_id,
            request.reasoning_effort,
        );
        if let Some(settings) = settings {
            settings.validate()?;
            if settings.tools == Some(false) && !request.tools.is_empty() {
                return Err(unsupported("Tools disabled for this model"));
            }
            for block in request.messages.iter().flat_map(|m| &m.content) {
                match block {
                    ContentBlock::Image { .. } if settings.vision == Some(false) => {
                        return Err(unsupported("Images disabled for this model"));
                    }
                    ContentBlock::ToolUse { .. } | ContentBlock::ToolResult { .. }
                        if settings.tools == Some(false) =>
                    {
                        return Err(unsupported("Tool history disabled for this model"));
                    }
                    _ => {}
                }
            }
            if let Some(limit) = settings.max_output.and_then(|n| u32::try_from(n).ok()) {
                effective.limits.max_output_tokens = effective.limits.max_output_tokens.min(limit);
            }
            if settings.reasoning == Some(false) {
                effective.reasoning_effort = accordcode_domain::ReasoningEffort::Auto;
            }
        }
        let mut adapted = if plan {
            AdaptedRequest {
                path: "responses".to_owned(),
                headers: Default::default(),
                body: openai_responses::plan_body(&effective)?,
            }
        } else {
            encode(&effective)?
        };
        if is_official_deepseek_chat(connection) {
            // DeepSeek documents max_tokens, not OpenAI's max_completion_tokens.
            let fields = adapted
                .body
                .as_object_mut()
                .ok_or_else(|| AccordError::invalid("Invalid DeepSeek request"))?;
            if let Some(limit) = fields.remove("max_completion_tokens") {
                fields.insert("max_tokens".into(), limit);
            }
            fields.remove("n"); // DeepSeek's stream has exactly one choice.
            let uses_tools = !effective.tools.is_empty()
                || effective
                    .messages
                    .iter()
                    .flat_map(|m| &m.content)
                    .any(|block| {
                        matches!(
                            block,
                            ContentBlock::ToolUse { .. } | ContentBlock::ToolResult { .. }
                        )
                    });
            if uses_tools || settings.is_some_and(|s| s.reasoning == Some(false)) {
                // The normalized message history does not carry DeepSeek's
                // reasoning_content. Its thinking mode rejects tool follow-ups
                // without that exact prior reasoning. Explicit non-thinking
                // mode remains tool-capable; text-only chats retain thinking.
                fields.insert("thinking".into(), serde_json::json!({"type":"disabled"}));
                fields.remove("reasoning_effort");
            }
        }

        crate::headers::merge_headers(
            &mut adapted.headers,
            &crate::headers::effective_headers(connection),
        );
        Ok(adapted)
    }
}

fn encoder(_profile: ClientProfile, protocol: ApiProtocol) -> Option<Encoder> {
    match protocol {
        ApiProtocol::AnthropicMessages => Some(messages),
        ApiProtocol::OpenAiChatCompletions => Some(chat),
        ApiProtocol::OpenAiResponses => Some(responses),
    }
}

fn messages(request: &NormalizedRequest) -> Result<AdaptedRequest> {
    Ok(AdaptedRequest {
        path: "messages".to_owned(),
        headers: [("anthropic-version".to_owned(), "2023-06-01".to_owned())].into(),
        body: anthropic::body(request)?,
    })
}

fn chat(request: &NormalizedRequest) -> Result<AdaptedRequest> {
    Ok(AdaptedRequest {
        path: "chat/completions".to_owned(),
        headers: Default::default(),
        body: openai_chat::body(request)?,
    })
}

fn responses(request: &NormalizedRequest) -> Result<AdaptedRequest> {
    Ok(AdaptedRequest {
        path: "responses".to_owned(),
        headers: Default::default(),
        body: openai_responses::body(request)?,
    })
}

/// Validate a connection used by the separately installed native Claude client.
pub fn validate_native_claude(connection: &ConnectionProfile) -> Result<()> {
    if connection.protocol != ApiProtocol::AnthropicMessages {
        return Err(unsupported(
            "Native Claude requires Anthropic Messages; OpenAI conversion is unsupported",
        ));
    }
    match connection.client_profile {
        ClientProfile::Default | ClientProfile::ClaudeCode => Ok(()),
        _ => Err(unsupported(
            "Selected client profile is unsupported for native Claude",
        )),
    }
}

fn unsupported(message: &str) -> AccordError {
    AccordError {
        kind: ErrorKind::Unsupported,
        message: message.to_owned(),
    }
}
