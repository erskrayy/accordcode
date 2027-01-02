use std::{collections::BTreeMap, sync::Mutex};

use accordcode_domain::{ConnectionProfile, is_retired_user_agent_header};

static LAST_HEADERS: Mutex<Option<BTreeMap<String, String>>> = Mutex::new(None);

const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Normalized requests use AccordCode's own identity by default. Retired
/// built-in labels are ignored; explicit genuine custom headers still apply.
/// Native proxy traffic keeps actual client headers in routing.rs.
pub fn effective_headers(profile: &ConnectionProfile) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::from([(
        "user-agent".to_owned(),
        format!("AccordCode/{CLIENT_VERSION}"),
    )]);
    for (name, value) in &profile.headers {
        if is_retired_user_agent_header(name, value) {
            continue;
        }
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
        ) && !profile.headers.iter().any(|(key, saved)| {
            key.eq_ignore_ascii_case(name) && !is_retired_user_agent_header(key, saved)
        }) {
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
    use accordcode_domain::{
        ApiProtocol, Auth, ClientProfile, ConnectionId, ConnectionProfile, SecretRef,
    };

    #[test]
    fn retired_labels_are_inert_but_genuine_custom_headers_are_preserved() {
        let mut p = profile(ClientProfile::Codex);
        for old in [
            "codex_cli_rs (AccordCode)",
            "claude-cli (AccordCode)",
            "opencode (AccordCode)",
        ] {
            p.headers.insert("User-Agent".into(), old.into());
            assert!(!p.has_custom_headers());
            assert_eq!(
                effective_headers(&p)["user-agent"],
                format!("AccordCode/{CLIENT_VERSION}")
            );
            assert_eq!(p.headers["User-Agent"], old);
            p.headers.insert("X-Custom".into(), "Value-Exactly".into());
            assert!(p.has_custom_headers());
            assert_eq!(effective_headers(&p)["x-custom"], "Value-Exactly");
            p.headers.remove("X-Custom");
        }
        // Never strip a real custom UA merely because its text contains a
        // former provider label or the header uses different casing.
        p.headers
            .insert("User-Agent".into(), "opencode (AccordCode) extra".into());
        assert!(p.has_custom_headers());
        assert_eq!(
            effective_headers(&p)["user-agent"],
            "opencode (AccordCode) extra"
        );
    }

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
    fn compatibility_profiles_keep_accordcode_identity_and_custom_overrides() {
        for kind in [
            ClientProfile::Default,
            ClientProfile::Codex,
            ClientProfile::OpenCode,
            ClientProfile::ClaudeCode,
        ] {
            let headers = effective_headers(&profile(kind));
            assert_eq!(headers.len(), 1);
            assert!(headers["user-agent"].starts_with("AccordCode/"));
        }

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
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn records_redacted_effective_headers_of_last_request() {
        let profile = profile(ClientProfile::Codex);
        record_request(&profile, b"super-secret-key");
        let headers: BTreeMap<_, _> = last_effective_headers().into_iter().collect();
        assert!(headers["user-agent"].starts_with("AccordCode/"));
        assert_eq!(headers["authorization"], "<redacted>");
        for value in headers.values() {
            assert!(!value.contains("super-secret-key"));
        }
    }
}
