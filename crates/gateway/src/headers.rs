use std::{collections::BTreeMap, sync::Mutex};

use accordcode_domain::{ClientProfile, ConnectionProfile};

static LAST_HEADERS: Mutex<Option<BTreeMap<String, String>>> = Mutex::new(None);

const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

fn os_release() -> String {
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "unknown".to_owned());
    #[cfg(target_os = "macos")]
    let os = "macos";
    #[cfg(target_os = "windows")]
    let os = "windows";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let os = "linux";
    format!("{os} {release}")
}

/// Build the exact Outgoing header set for a client profile.
/// Custom headers in the profile override profile defaults (case-insensitively).
pub fn effective_headers(profile: &ConnectionProfile) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    match profile.client_profile {
        ClientProfile::Default => {
            headers.insert(
                "user-agent".to_owned(),
                format!("AccordCode/{CLIENT_VERSION}"),
            );
        }
        ClientProfile::Codex => {
            headers.insert(
                "user-agent".to_owned(),
                format!(
                    "codex_cli_rs/{CLIENT_VERSION} (AccordCode) ({})",
                    os_release()
                ),
            );
            headers.insert("originator".to_owned(), "codex_cli_rs".to_owned());
            headers.insert("version".to_owned(), CLIENT_VERSION.to_owned());
        }
        ClientProfile::OpenCode => {
            headers.insert(
                "user-agent".to_owned(),
                format!("opencode/latest/{CLIENT_VERSION}/cli"),
            );
        }
        ClientProfile::ClaudeCode => {
            headers.insert(
                "user-agent".to_owned(),
                format!("claude-cli/{CLIENT_VERSION} (external, cli)"),
            );
            headers.insert("x-app".to_owned(), "cli".to_owned());
            headers.insert("anthropic-version".to_owned(), "2023-06-01".to_owned());
        }
    }
    for (name, value) in &profile.headers {
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "authorization"
                | "x-api-key"
                | "host"
                | "cookie"
                | "proxy-authorization"
                | "content-length"
                | "transfer-encoding"
                | "connection"
        ) {
            continue;
        }
        headers.retain(|existing, _| existing.to_ascii_lowercase() != lower);
        headers.insert(lower, value.clone());
    }
    headers
}

pub fn merge_headers(target: &mut BTreeMap<String, String>, extra: &BTreeMap<String, String>) {
    for (name, value) in extra {
        let lower = name.to_ascii_lowercase();
        target.retain(|existing, _| existing.to_ascii_lowercase() != lower);
        target.insert(lower, value.clone());
    }
}

pub fn redact_headers(headers: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    headers
        .keys()
        .map(|name| (name.clone(), "<redacted>".to_owned()))
        .collect()
}

pub fn record_headers(headers: &BTreeMap<String, String>) {
    if let Ok(mut slot) = LAST_HEADERS.lock() {
        *slot = Some(redact_headers(headers));
    }
}

pub fn record_request(profile: &ConnectionProfile, _key: &[u8]) {
    let mut headers = effective_headers(profile);
    if profile.protocol == accordcode_domain::ApiProtocol::AnthropicMessages {
        headers.insert("x-api-key".to_owned(), String::new());
    } else {
        headers.insert("authorization".to_owned(), String::new());
    }
    let _ = record_profile(profile, &headers);
}

pub(crate) fn record_profile(
    profile: &ConnectionProfile,
    headers: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut safe = redact_headers(headers);
    for (name, value) in headers {
        if matches!(
            name.as_str(),
            "user-agent" | "originator" | "version" | "x-app" | "anthropic-version" | "accept"
        ) && !profile
            .headers
            .keys()
            .any(|key| key.eq_ignore_ascii_case(name))
        {
            safe.insert(name.clone(), value.clone());
        }
    }
    if let Ok(mut slot) = LAST_HEADERS.lock() {
        *slot = Some(safe.clone());
    }
    safe
}

pub fn last_effective_headers() -> Vec<(String, String)> {
    LAST_HEADERS
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .map(|headers| headers.into_iter().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use accordcode_domain::{ApiProtocol, Auth, ConnectionId, ConnectionProfile, SecretRef};

    fn profile(profile: ClientProfile) -> ConnectionProfile {
        ConnectionProfile {
            id: ConnectionId::try_from("conn".to_owned()).unwrap(),
            name: "conn".to_owned(),
            base_url: "https://example.test/v1".to_owned(),
            protocol: ApiProtocol::OpenAiChatCompletions,
            client_profile: profile,
            auth: Auth::ApiKey(SecretRef::try_from("key".to_owned()).unwrap()),
            model_ids: vec!["m".to_owned()],
            headers: Default::default(),
            model_cache: None,
        }
    }

    #[test]
    fn profiles_generate_expected_client_headers_and_custom_overrides() {
        let codex = effective_headers(&profile(ClientProfile::Codex));
        assert!(codex["user-agent"].starts_with("codex_cli_rs/"));
        assert!(codex["user-agent"].contains("(AccordCode) ("));
        assert_eq!(codex["originator"], "codex_cli_rs");
        assert!(codex.contains_key("version"));

        let opencode = effective_headers(&profile(ClientProfile::OpenCode));
        assert!(opencode["user-agent"].starts_with("opencode/latest/"));
        assert!(opencode["user-agent"].ends_with("/cli"));

        let claude = effective_headers(&profile(ClientProfile::ClaudeCode));
        assert!(claude["user-agent"].starts_with("claude-cli/"));
        assert!(claude["user-agent"].contains("(external, cli)"));
        assert_eq!(claude["x-app"], "cli");
        assert_eq!(claude["anthropic-version"], "2023-06-01");

        let generic = effective_headers(&profile(ClientProfile::Default));
        assert!(generic["user-agent"].starts_with("AccordCode/"));

        let mut custom = profile(ClientProfile::Codex);
        custom
            .headers
            .insert("User-Agent".to_owned(), "custom/1".to_owned());
        custom
            .headers
            .insert("X-Test".to_owned(), "value".to_owned());
        let merged = effective_headers(&custom);
        assert_eq!(merged["user-agent"], "custom/1");
        assert_eq!(merged["x-test"], "value");
        assert_eq!(merged["originator"], "codex_cli_rs");
    }

    #[test]
    fn records_redacted_effective_headers_of_last_request() {
        let profile = profile(ClientProfile::Codex);
        record_request(&profile, b"super-secret-key");
        let headers: BTreeMap<_, _> = last_effective_headers().into_iter().collect();
        assert!(headers["user-agent"].starts_with("codex_cli_rs/"));
        assert_eq!(headers["originator"], "codex_cli_rs");
        assert_eq!(headers["authorization"], "<redacted>");
        for value in headers.values() {
            assert!(!value.contains("super-secret-key"));
        }
    }
}
