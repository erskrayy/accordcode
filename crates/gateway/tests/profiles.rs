use accordcode_domain::{
    ApiProtocol, Auth, ClientAdapter, ClientProfile, ConnectionProfile, ErrorKind,
};
use accordcode_gateway::{ClientAdapters, validate_native_claude};

#[test]
fn normalized_and_native_support_are_independent() {
    for protocol in [
        ApiProtocol::AnthropicMessages,
        ApiProtocol::OpenAiChatCompletions,
        ApiProtocol::OpenAiResponses,
    ] {
        for client_profile in [
            ClientProfile::Default,
            ClientProfile::ClaudeCode,
            ClientProfile::Codex,
            ClientProfile::OpenCode,
        ] {
            let connection = ConnectionProfile {
                id: "fixture".to_owned().try_into().unwrap(),
                name: "Fixture".to_owned(),
                base_url: "http://127.0.0.1:1".to_owned(),
                protocol,
                client_profile,
                auth: Auth::ApiKey("fixture-reference".to_owned().try_into().unwrap()),
                model_ids: vec!["fixture-model".to_owned()],
            };
            let normalized = matches!(
                (client_profile, protocol),
                (ClientProfile::Default | ClientProfile::OpenCode, _)
                    | (ClientProfile::ClaudeCode, ApiProtocol::AnthropicMessages)
                    | (ClientProfile::Codex, ApiProtocol::OpenAiResponses)
            );
            assert_eq!(
                ClientAdapters.supports(protocol, client_profile),
                normalized
            );
            let native = validate_native_claude(&connection);
            if protocol == ApiProtocol::AnthropicMessages
                && matches!(
                    client_profile,
                    ClientProfile::Default | ClientProfile::ClaudeCode
                )
            {
                assert!(native.is_ok());
            } else {
                assert_eq!(native.unwrap_err().kind, ErrorKind::Unsupported);
            }
        }
    }
}
