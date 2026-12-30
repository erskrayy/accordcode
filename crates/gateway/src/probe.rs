use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use accordcode_connections::{ConnectionLease, FileConnectionStore, validate_profile};
use accordcode_domain::{
    AccordError, ApiProtocol, ClientAdapter, ClientProfile, ConnectionId, ErrorKind, ModelCache,
    ModelInfo, Result, SecretStore, SecretValue,
};
use reqwest::{Client, StatusCode, header::HeaderValue};
use serde_json::Value;
use url::Url;
use zeroize::Zeroizing;

use crate::{ClientAdapters, validate_native_claude};

#[derive(Clone, Debug)]
pub struct ModelFetch {
    pub models: Vec<ModelInfo>,
    pub url: String,
    pub headers: BTreeMap<String, String>,
}

fn failure(message: &str) -> AccordError {
    AccordError {
        kind: ErrorKind::Transport,
        message: message.to_owned(),
    }
}

fn model_endpoints(profile: &accordcode_domain::ConnectionProfile) -> Result<Vec<Url>> {
    let base = Url::parse(&profile.base_url)
        .map_err(|_| AccordError::invalid("Invalid connection URL"))?;
    let mut candidates = Vec::new();
    let mut first = base.clone();
    let (prefix, _) = crate::transport::provider_base_path(&base, profile.protocol)?;
    first.set_path(&format!("{prefix}/models"));
    first.set_query(None);
    first.set_fragment(None);
    candidates.push(first);
    let mut fallback = base;
    fallback.set_path("/v1/models");
    fallback.set_query(None);
    fallback.set_fragment(None);
    if !candidates.contains(&fallback) {
        candidates.push(fallback);
    }
    Ok(candidates)
}

fn auth_headers(
    protocol: ApiProtocol,
    key: &SecretValue,
    profile_headers: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    let mut headers = profile_headers.clone();
    if protocol == ApiProtocol::AnthropicMessages {
        headers
            .entry("anthropic-version".into())
            .or_insert_with(|| "2023-06-01".into());
        let mut value = HeaderValue::from_bytes(key.expose())
            .map_err(|_| AccordError::invalid("Invalid API key"))?;
        value.set_sensitive(true);
        headers.insert(
            "x-api-key".to_owned(),
            String::from_utf8_lossy(value.as_bytes()).into_owned(),
        );
    } else {
        let mut bytes = Zeroizing::new(b"Bearer ".to_vec());
        bytes.extend_from_slice(key.expose());
        let mut value =
            HeaderValue::from_bytes(&bytes).map_err(|_| AccordError::invalid("Invalid API key"))?;
        value.set_sensitive(true);
        headers.insert(
            "authorization".to_owned(),
            String::from_utf8_lossy(value.as_bytes()).into_owned(),
        );
    }
    headers.insert("accept".to_owned(), "application/json".to_owned());
    Ok(headers)
}

pub async fn fetch_models_with_key(
    base_url: &str,
    protocol: ApiProtocol,
    client_profile: ClientProfile,
    custom_headers: &BTreeMap<String, String>,
    key: &SecretValue,
) -> Result<ModelFetch> {
    fetch_catalog_with_key(base_url, protocol, client_profile, custom_headers, key)
        .await
        .map(|(fetch, _)| fetch)
}

pub async fn fetch_catalog_with_key(
    base_url: &str,
    protocol: ApiProtocol,
    client_profile: ClientProfile,
    custom_headers: &BTreeMap<String, String>,
    key: &SecretValue,
) -> Result<(ModelFetch, BTreeMap<String, ModelMetadata>)> {
    let profile = accordcode_domain::ConnectionProfile {
        id: "probe".to_owned().try_into().unwrap(),
        name: "probe".to_owned(),
        base_url: base_url.to_owned(),
        protocol,
        client_profile,
        auth: accordcode_domain::Auth::ApiKey("probe-key".to_owned().try_into().unwrap()),
        model_ids: vec!["probe-model".to_owned()],
        headers: custom_headers.clone(),
        model_cache: None,
    };
    validate_profile(&profile)?;
    if !ClientAdapters.supports(protocol, client_profile) {
        validate_native_claude(&profile)?;
    }
    let headers = crate::headers::effective_headers(&profile);
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| failure("Cannot initialize model discovery"))?;
    let endpoints = model_endpoints(&profile)?;
    let mut unauthorized = false;
    let mut not_found = false;
    let mut last_error: Option<String> = None;
    for url in endpoints {
        let header_map = auth_headers(protocol, key, &headers)?;
        let diagnostics = crate::headers::record_profile(&profile, &header_map);
        let mut request = client.get(url.clone());
        for (name, value) in &header_map {
            if name.eq_ignore_ascii_case("authorization") || name.eq_ignore_ascii_case("x-api-key")
            {
                let mut header = HeaderValue::from_str(value)
                    .map_err(|_| AccordError::invalid("Invalid API key"))?;
                header.set_sensitive(true);
                request = request.header(name.as_str(), header);
            } else {
                request = request.header(name.as_str(), value.as_str());
            }
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                last_error = Some(
                    match crate::transport::network_failure_detail(&error) {
                        "dns" => "DNS lookup failed for provider",
                        "tls" => "TLS connection failed during model discovery",
                        "timeout" => "Service request timed out during model discovery",
                        _ => "Service unavailable during model discovery",
                    }
                    .to_owned(),
                );
                continue;
            }
        };
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            unauthorized = true;
            continue;
        }
        if status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED {
            not_found = true;
            continue;
        }
        if !status.is_success() {
            last_error = Some(format!(
                "Service returned HTTP {} during model discovery",
                status.as_u16()
            ));
            continue;
        }
        let mut response = response;
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| failure("Cannot read model list response"))?
        {
            if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
                return Err(failure("Model list response is too large"));
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| failure("Model list response is not valid JSON"))?;
        let models = parse_models(&value)?;
        if models.is_empty() {
            return Err(failure("Model list response contained no models"));
        }
        return Ok((
            ModelFetch {
                models,
                url: url.to_string(),
                headers: diagnostics,
            },
            parse_catalog(&value)?,
        ));
    }
    if unauthorized {
        return Err(AccordError::invalid("API key rejected (ключ отклонён)"));
    }
    if not_found {
        return Err(AccordError::invalid(
            "/models is not supported here (/models не поддерживается, введи модель вручную)",
        ));
    }
    Err(failure(
        last_error.as_deref().unwrap_or("Model discovery failed"),
    ))
}

fn entries(value: &Value) -> Result<&Vec<Value>> {
    let list = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.get("models").and_then(Value::as_array))
        .or_else(|| value.as_array())
        .ok_or_else(|| failure("Model list response has no data/models array"))?;
    Ok(list)
}

pub use accordcode_domain::ModelMetadata;

pub fn parse_catalog(value: &Value) -> Result<BTreeMap<String, ModelMetadata>> {
    let mut catalog = BTreeMap::new();
    for item in entries(value)? {
        let Some(model) = parse_list(std::slice::from_ref(item))?.pop() else {
            continue;
        };
        let rate = |direct: &str, nested: &str| {
            item.get(direct).and_then(parse_price).or_else(|| {
                item["pricing"]
                    .get(nested)
                    .and_then(parse_price)
                    .map(|v| v * 1e6)
                    .filter(|v| v.is_finite())
            })
        };
        let supported = |name: &str| {
            item["supported_parameters"]
                .as_array()
                .filter(|list| list.iter().any(|s| s == name))
                .map(|_| true)
        };
        let capability = |name: &str| {
            item["capabilities"][name]
                .as_bool()
                .or_else(|| item["capabilities"][name]["supported"].as_bool())
        };
        catalog.entry(model.id).or_insert_with(|| ModelMetadata {
            context_window: model.context_window,
            max_output: [
                "/max_output_tokens",
                "/max_completion_tokens",
                "/top_provider/max_completion_tokens",
            ]
            .into_iter()
            .filter_map(|p| item.pointer(p))
            .find_map(|v| v.as_u64().filter(|v| *v > 0)),
            reasoning: capability("reasoning")
                .or_else(|| capability("thinking"))
                .or_else(|| supported("reasoning"))
                .or_else(|| supported("reasoning_effort")),
            tools: capability("tools").or_else(|| supported("tools")),
            vision: capability("vision").or_else(|| {
                item["architecture"]["input_modalities"]
                    .as_array()
                    .map(|m| m.iter().any(|v| v == "image"))
            }),
            input: rate("price_in_per_million", "prompt"),
            output: rate("price_out_per_million", "completion"),
            cache_read: rate("cache_read_per_million", "input_cache_read"),
            cache_write: rate("cache_write_per_million", "input_cache_write"),
        });
    }
    Ok(catalog)
}

pub fn parse_models(value: &Value) -> Result<Vec<ModelInfo>> {
    parse_list(entries(value)?)
}
fn parse_list(list: &[Value]) -> Result<Vec<ModelInfo>> {
    let mut models = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for item in list {
        let (id, price_in, price_out) = match item {
            Value::String(id) => (id.clone(), None, None),
            Value::Object(object) => {
                let id = object
                    .get("id")
                    .or_else(|| object.get("name"))
                    .or_else(|| object.get("model"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let pricing = object.get("pricing");
                let price_in = first_price(
                    object,
                    pricing,
                    &[
                        "price_in",
                        "input_price",
                        "prompt_price",
                        "price_in_per_million",
                    ],
                    &["prompt", "input"],
                );
                let price_out = first_price(
                    object,
                    pricing,
                    &[
                        "price_out",
                        "output_price",
                        "completion_price",
                        "price_out_per_million",
                    ],
                    &["completion", "output"],
                );
                (id, price_in, price_out)
            }
            _ => continue,
        };
        let id = id.trim().to_owned();
        if id.is_empty() || id.chars().any(char::is_control) || !seen.insert(id.clone()) {
            continue;
        }
        let free = price_in == Some(0.0) && price_out == Some(0.0);
        let context_window = [
            "context_length",
            "context_window",
            "max_model_len",
            "max_input_tokens",
        ]
        .iter()
        .filter_map(|key| item.get(key))
        .find_map(|value| {
            value
                .as_u64()
                .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
                .filter(|value| (1000..=100_000_000).contains(value))
        });
        models.push(ModelInfo {
            id,
            context_window,
            price_in,
            price_out,
            free,
        });
    }
    Ok(models)
}

fn parse_price(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|v| v.is_finite() && *v >= 0.0)
}

fn first_price(
    object: &serde_json::Map<String, Value>,
    pricing: Option<&Value>,
    direct_keys: &[&str],
    nested_keys: &[&str],
) -> Option<f64> {
    for key in direct_keys {
        if let Some(value) = object.get(*key).and_then(parse_price) {
            return Some(value);
        }
    }
    if let Some(pricing) = pricing {
        for key in nested_keys {
            if let Some(value) = pricing.get(*key).and_then(parse_price) {
                return Some(value);
            }
        }
    }
    None
}

/// Refresh both cache representations atomically without selecting new models.
pub async fn refresh_catalog<S: SecretStore + 'static>(
    store: Arc<FileConnectionStore<S>>,
    id: &ConnectionId,
) -> Result<ModelFetch> {
    let reader = store.clone();
    let id = id.clone();
    let (lease, snapshot) = tokio::task::spawn_blocking(move || reader.begin_discovery(&id))
        .await
        .map_err(|_| failure("Cannot acquire model discovery credentials"))??;
    let profile = lease.profile();
    let fetched_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| failure("Invalid system time"))?
        .as_secs();
    let (fetch, catalog) = fetch_catalog_with_key(
        &profile.base_url,
        profile.protocol,
        profile.client_profile,
        &profile.headers,
        lease.secret(),
    )
    .await?;
    drop(lease);
    let cache = ModelCache {
        models: fetch.models.clone(),
        fetched_at,
    };
    tokio::task::spawn_blocking(move || store.commit_discovery(snapshot, cache, catalog))
        .await
        .map_err(|_| failure("Model catalog write interrupted"))??;
    Ok(fetch)
}

/// Check the configured API via its model-list endpoint without running inference.
pub async fn check_connection<S: SecretStore>(lease: &ConnectionLease<S>) -> Result<()> {
    let profile = lease.profile();
    validate_profile(profile)?;
    if !ClientAdapters.supports(profile.protocol, profile.client_profile) {
        validate_native_claude(profile)?;
    }
    fetch_models_with_key(
        &profile.base_url,
        profile.protocol,
        profile.client_profile,
        &profile.headers,
        lease.secret(),
    )
    .await
    .map(|_| ())
}

/// Fetch models and include the effective request headers for diagnostics.
pub async fn check_connection_detailed<S: SecretStore>(
    lease: &ConnectionLease<S>,
) -> Result<ModelFetch> {
    let profile = lease.profile();
    validate_profile(profile)?;
    if !ClientAdapters.supports(profile.protocol, profile.client_profile) {
        validate_native_claude(profile)?;
    }
    fetch_models_with_key(
        &profile.base_url,
        profile.protocol,
        profile.client_profile,
        &profile.headers,
        lease.secret(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_requires_explicit_units_and_keeps_unknowns() {
        let mut data=parse_catalog(&json!({"data":[{"id":"m","top_provider":{"max_completion_tokens":99},"pricing":{"prompt":"0.000001","completion":"-1","input_cache_read":"0.0000005","input_cache_write":"NaN"},"supported_parameters":["tools","reasoning"],"architecture":{"input_modalities":["image"]}},"manual"]})).unwrap();
        assert_eq!(data["manual"], ModelMetadata::default());
        let m = data.get_mut("m").unwrap();
        assert_eq!(
            (m.input, m.output, m.cache_read, m.cache_write),
            (Some(1.), None, Some(0.5), None)
        );
        assert_eq!(
            (m.tools, m.reasoning, m.vision, m.max_output),
            (Some(true), Some(true), Some(true), Some(99))
        );
        m.apply_overrides(&ModelMetadata {
            tools: Some(false),
            ..Default::default()
        })
        .unwrap();
        assert_eq!((m.tools, m.input), (Some(false), Some(1.)));
    }

    #[test]
    fn parses_model_context_limits_safely() {
        let models = parse_models(&serde_json::json!({"data": [
            {"id":"a", "context_length": 65536},
            {"id":"b", "context_length": 0, "context_window": "32768"},
            {"id":"c", "max_model_len": 999},
            {"id":"d"}
        ]}))
        .unwrap();
        assert_eq!(models[0].context_window, Some(65536));
        assert_eq!(models[1].context_window, Some(32768));
        assert_eq!(models[2].context_window, None);
        assert_eq!(models[3].context_window, None);
    }

    #[test]
    fn parses_data_and_models_formats_and_free_pricing() {
        let value = json!({
            "data": [
                {"id": "free-model", "pricing": {"prompt": "0", "completion": "0"}},
                {"id": "paid-model", "price_in": 0.000002, "price_out": 0.000008},
                "string-model",
                {"id": "free-model"}
            ]
        });
        let models = parse_models(&value).unwrap();
        assert_eq!(models.len(), 3);
        assert!(models[0].free);
        assert_eq!(models[0].price_in, Some(0.0));
        assert!(!models[1].free);
        assert_eq!(models[1].price_out, Some(0.000008));
        assert_eq!(models[2].id, "string-model");

        let alt = json!({"models": [{"name": "m1"}, {"id": "m2", "input_price": 0}]});
        let models = parse_models(&alt).unwrap();
        assert_eq!(models.len(), 2);
        assert!(!models[1].free);
    }

    #[tokio::test]
    async fn discovery_redacts_custom_headers_and_preserves_anthropic_version() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                bytes.push(stream.read_u8().await.unwrap());
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"data\":[\"fixture\"]}")
                .await
                .unwrap();
            String::from_utf8(bytes).unwrap()
        });
        let result = fetch_models_with_key(
            &url,
            ApiProtocol::AnthropicMessages,
            ClientProfile::Default,
            &[("X-Private".into(), "dummy-custom".into())].into(),
            &SecretValue::from_bytes(b"dummy-key".to_vec()).unwrap(),
        )
        .await
        .unwrap();
        assert!(!format!("{result:?}").contains("dummy-"));
        let request = server.await.unwrap();
        assert!(request.contains("anthropic-version: 2023-06-01"));
        assert!(request.contains("x-api-key: dummy-key"));
    }

    #[test]
    fn model_endpoints_try_base_then_root_v1() {
        let make = |url: &str| accordcode_domain::ConnectionProfile {
            id: "probe".to_owned().try_into().unwrap(),
            name: "probe".to_owned(),
            base_url: url.to_owned(),
            protocol: ApiProtocol::OpenAiChatCompletions,
            client_profile: ClientProfile::Default,
            auth: accordcode_domain::Auth::ApiKey("key".to_owned().try_into().unwrap()),
            model_ids: vec!["m".to_owned()],
            headers: Default::default(),
            model_cache: None,
        };
        let urls = |url: &str| -> Vec<String> {
            model_endpoints(&make(url))
                .unwrap()
                .into_iter()
                .map(|url| url.to_string())
                .collect()
        };
        assert_eq!(
            urls("https://example.test"),
            vec![
                "https://example.test/models",
                "https://example.test/v1/models"
            ]
        );
        assert_eq!(
            urls("https://example.test/v1"),
            vec!["https://example.test/v1/models"]
        );
        assert_eq!(
            urls("https://example.test/custom/v1/"),
            vec![
                "https://example.test/custom/v1/models",
                "https://example.test/v1/models"
            ]
        );
    }
}
