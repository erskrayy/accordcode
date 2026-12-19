use accordcode_domain::{
    AccordError, AdaptedRequest, ApiProtocol, ClientAdapter, ClientProfile, ConnectionProfile,
    ErrorKind, NormalizedRequest, Result,
};

use crate::{anthropic, openai_chat, openai_responses, transport::validate};

type Encoder = fn(&NormalizedRequest) -> Result<AdaptedRequest>;

const ADAPTERS: &[(ClientProfile, ApiProtocol, Encoder)] = &[
    (
        ClientProfile::Default,
        ApiProtocol::AnthropicMessages,
        messages,
    ),
    (
        ClientProfile::Default,
        ApiProtocol::OpenAiChatCompletions,
        chat,
    ),
    (
        ClientProfile::Default,
        ApiProtocol::OpenAiResponses,
        responses,
    ),
    (
        ClientProfile::ClaudeCode,
        ApiProtocol::AnthropicMessages,
        messages,
    ),
    (
        ClientProfile::Codex,
        ApiProtocol::OpenAiResponses,
        responses,
    ),
    (
        ClientProfile::OpenCode,
        ApiProtocol::AnthropicMessages,
        messages,
    ),
    (
        ClientProfile::OpenCode,
        ApiProtocol::OpenAiChatCompletions,
        chat,
    ),
    (
        ClientProfile::OpenCode,
        ApiProtocol::OpenAiResponses,
        responses,
    ),
];

/// Registry for normalized API requests. Native Claude traffic uses LocalGateway.
/// Verified client profiles reuse the encoder for their wire protocol; this
/// records compatibility and does not emulate those clients.
pub struct ClientAdapters;

impl ClientAdapter for ClientAdapters {
    fn supports(&self, protocol: ApiProtocol, profile: ClientProfile) -> bool {
        encoder(profile, protocol).is_some()
    }

    fn adapt(
        &self,
        connection: &ConnectionProfile,
        request: &NormalizedRequest,
    ) -> Result<AdaptedRequest> {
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
        encode(request)
    }
}

fn encoder(profile: ClientProfile, protocol: ApiProtocol) -> Option<Encoder> {
    ADAPTERS
        .iter()
        .find(|(registered_profile, registered_protocol, _)| {
            *registered_profile == profile && *registered_protocol == protocol
        })
        .map(|entry| entry.2)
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
