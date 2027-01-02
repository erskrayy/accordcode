use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use accordcode_connections::{ConnectionLease, FileConnectionStore, validate_profile};
use accordcode_domain::{
    AccordError, ApiProtocol, Auth, ClientAdapter, ClientProfile, ConnectionId, ErrorKind,
    ModelCache, ModelInfo, Result, SecretStore, SecretValue,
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
    fetch_catalog(
        base_url,
        protocol,
        client_profile,
        custom_headers,
        key,
        false,
    )
    .await
}

/// Discovery from a reviewed native form: use exactly the generation base
/// path, including any tenant prefix, and do not probe unrelated subpaths.
pub async fn fetch_exact_catalog_with_key(
    base_url: &str,
    protocol: ApiProtocol,
    client_profile: ClientProfile,
    custom_headers: &BTreeMap<String, String>,
    key: &SecretValue,
) -> Result<(ModelFetch, BTreeMap<String, ModelMetadata>)> {
    fetch_catalog(
        base_url,
        protocol,
        client_profile,
        custom_headers,
        key,
        true,
    )
    .await
}

async fn fetch_catalog(
    base_url: &str,
    protocol: ApiProtocol,
    client_profile: ClientProfile,
    custom_headers: &BTreeMap<String, String>,
    key: &SecretValue,
    exact: bool,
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
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(15));
    let endpoints = if exact {
        // Never send this reviewed credential through an environment proxy.
        // Resolve HTTP localhost only to loopback, even if DNS/hosts is misconfigured.
        builder = builder.no_proxy().referer(false);
        let mut endpoint =
            Url::parse(base_url).map_err(|_| AccordError::invalid("Invalid connection URL"))?;
        let (prefix, explicit) = crate::transport::provider_base_path(&endpoint, protocol)?;
        let prefix = if !explicit && prefix.is_empty() {
            "/v1"
        } else {
            prefix.as_str()
        };
        endpoint.set_path(&format!("{prefix}/models"));
        if endpoint.scheme() == "http" && endpoint.host_str() == Some("localhost") {
            let port = endpoint.port_or_known_default().unwrap_or(80);
            builder = builder.resolve_to_addrs(
                "localhost",
                &[
                    std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                    std::net::SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port)),
                ],
            );
        }
        vec![endpoint]
    } else {
        model_endpoints(&profile)?
    };
    let client = builder
        .build()
        .map_err(|_| failure("Cannot initialize model discovery"))?;
    let mut unauthorized = false;
    let mut not_found = false;
    let mut last_error: Option<String> = None;
    for url in endpoints {
        let header_map = auth_headers(protocol, key, &headers)?;
        let diagnostics = if exact {
            crate::headers::redact_headers(&header_map)
        } else {
            crate::headers::record_profile(&profile, &header_map)
        };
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
        let mut models = parse_models(&value)?;
        if exact {
            let labels: BTreeMap<String, String> = entries(&value)?
                .iter()
                .filter_map(|item| {
                    let id = item
                        .get("id")
                        .or_else(|| item.get("name"))
                        .or_else(|| item.get("model"))?
                        .as_str()?
                        .trim();
                    let label = item
                        .get("display_name")
                        .or_else(|| item.get("name"))?
                        .as_str()?;
                    if !valid_catalog_label(label) {
                        return None;
                    }
                    Some((id.to_owned(), label.to_owned()))
                })
                .collect();
            for model in &mut models {
                model.display_name = labels.get(&model.id).cloned();
            }
        }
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

/// ChatGPT plan OAuth has its own catalog format and fixed public API origin.
const PLAN_MODELS: &str = "https://api.openai.com/v1/models";
pub(crate) const PLAN_BASE: &str = "https://api.openai.com/v1";

pub(crate) fn validate_plan_profile(profile: &accordcode_domain::ConnectionProfile) -> Result<()> {
    if !matches!(profile.auth, Auth::ChatGptPlan(_))
        || profile.base_url != PLAN_BASE
        || profile.protocol != ApiProtocol::OpenAiResponses
        || profile.client_profile != ClientProfile::Default
        || !profile.headers.is_empty()
    {
        return Err(AccordError::invalid(
            "Invalid ChatGPT plan profile; fixed OpenAI Responses origin required",
        ));
    }
    Ok(())
}

pub(crate) fn plan_http_client() -> Result<Client> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .https_only(true)
        .referer(false)
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("AccordCode/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| failure("Cannot initialize ChatGPT plan transport"))
}

pub(crate) fn plan_status_error(status: StatusCode) -> AccordError {
    let detail = match status.as_u16() {
        401 => "Authorization rejected for selected account; check its grant or sign in again.",
        403 => "ChatGPT plan usage denied for selected account, workspace or region.",
        429 => "ChatGPT plan usage limit reached. See https://chatgpt.com/settings/usage.",
        503 => "ChatGPT plan usage unavailable; credentials retained. Try again later.",
        400 => "ChatGPT plan rejected an unsupported model, input or tool capability.",
        _ => "ChatGPT plan request failed; no billing or account fallback attempted.",
    };
    failure(&format!(
        "ChatGPT plan HTTP {}: {}",
        status.as_u16(),
        detail
    ))
}

pub(crate) fn plan_stream_error(code: Option<&str>) -> AccordError {
    match code {
        Some("subscription_sharing_usage_limit_exceeded") => {
            plan_status_error(StatusCode::TOO_MANY_REQUESTS)
        }
        Some(
            "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable",
        ) => plan_status_error(StatusCode::SERVICE_UNAVAILABLE),
        Some("subscription_sharing_invalid_user") => plan_status_error(StatusCode::UNAUTHORIZED),
        Some(
            "subscription_sharing_user_not_eligible"
            | "subscription_sharing_route_not_supported"
            | "chatpass_v2_scope_not_authorized"
            | "chatpass_v2_invalid_authorization_context",
        ) => plan_status_error(StatusCode::FORBIDDEN),
        Some("subscription_sharing_unsupported_capability") => {
            plan_status_error(StatusCode::BAD_REQUEST)
        }
        _ => failure("ChatGPT plan stream failed; details withheld, no fallback attempted"),
    }
}

fn valid_catalog_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !value.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn parse_plan_models(value: &Value) -> Result<Vec<ModelInfo>> {
    let list = value
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| failure("ChatGPT plan model catalog missing models array"))?;
    let mut seen = std::collections::BTreeSet::new();
    let mut models = Vec::new();
    for item in list {
        if item.get("visibility").and_then(Value::as_str) != Some("list") {
            continue;
        }
        let Some(slug) = item.get("slug").and_then(Value::as_str) else {
            continue;
        };
        if !valid_catalog_label(slug) || slug.trim() != slug || !seen.insert(slug) {
            continue;
        }
        let display_name = item
            .get("display_name")
            .and_then(Value::as_str)
            .filter(|s| valid_catalog_label(s))
            .map(str::to_owned);
        let context_window = ["context_window", "context_length", "max_input_tokens"]
            .iter()
            .filter_map(|field| item.get(field).and_then(Value::as_u64))
            .find(|window| (1_000..=100_000_000).contains(window));
        models.push(ModelInfo {
            id: slug.to_owned(),
            display_name,
            context_window,
            price_in: None,
            price_out: None,
            free: false,
        });
    }
    if models.is_empty() {
        return Err(failure(
            "No visible ChatGPT plan models available for this account",
        ));
    }
    Ok(models)
}

/// Only the selected OAuth credential is sent to the documented model-list endpoint.
/// No generic API-key discovery, alternate addresses, redirects or retry paths.
pub async fn fetch_plan_catalog(
    access_token: &str,
) -> Result<(ModelFetch, BTreeMap<String, ModelMetadata>)> {
    fetch_plan_catalog_at(plan_http_client()?, PLAN_MODELS, access_token).await
}

// Private helper, with production callers above fixing the destination.
// A local HTTP test fixture can exercise exact credentials and error responses.
async fn fetch_plan_catalog_at(
    client: Client,
    endpoint: &str,
    access_token: &str,
) -> Result<(ModelFetch, BTreeMap<String, ModelMetadata>)> {
    if access_token.is_empty() || access_token.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err(AccordError::invalid("Invalid ChatGPT plan access token"));
    }
    let mut authorization =
        HeaderValue::from_str(&Zeroizing::new(format!("Bearer {access_token}")))
            .map_err(|_| AccordError::invalid("Invalid ChatGPT plan credential"))?;
    authorization.set_sensitive(true);
    let response = client
        .get(endpoint)
        .header("authorization", authorization)
        .header("accept", "application/json")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| failure("ChatGPT plan model discovery unavailable"))?;
    if !response.status().is_success() {
        return Err(plan_status_error(response.status()));
    }
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| failure("Cannot read ChatGPT plan catalog"))?
    {
        if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err(failure("ChatGPT plan catalog too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| failure("Invalid ChatGPT plan model catalog JSON"))?;
    let models = parse_plan_models(&value)?;
    if models.iter().any(|m| {
        m.id.contains(access_token)
            || m.display_name
                .as_ref()
                .is_some_and(|label| label.contains(access_token))
    }) {
        return Err(failure(
            "ChatGPT plan catalog contained credential material",
        ));
    }
    let catalog = models
        .iter()
        .map(|m| {
            (
                m.id.clone(),
                ModelMetadata {
                    context_window: m.context_window,
                    ..Default::default()
                },
            )
        })
        .collect();
    let headers = BTreeMap::from([
        ("authorization".to_owned(), "<redacted>".to_owned()),
        (
            "user-agent".to_owned(),
            concat!("AccordCode/", env!("CARGO_PKG_VERSION")).to_owned(),
        ),
        ("accept".to_owned(), "application/json".to_owned()),
    ]);
    Ok((
        ModelFetch {
            models,
            url: PLAN_MODELS.to_owned(),
            headers,
        },
        catalog,
    ))
}

pub async fn plan_model_ids(access_token: &str) -> Result<Vec<String>> {
    Ok(fetch_plan_catalog(access_token)
        .await?
        .0
        .models
        .into_iter()
        .map(|m| m.id)
        .collect())
}

pub(crate) fn lease_access_token<S: SecretStore>(lease: &ConnectionLease<S>) -> Result<&str> {
    std::str::from_utf8(lease.secret().expose())
        .map_err(|_| AccordError::invalid("Invalid ChatGPT plan credential"))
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
            display_name: None,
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
    let (lease, snapshot) = crate::plan_lease::begin_discovery(&store, id).await?;
    let profile = lease.profile();
    let fetched_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| failure("Invalid system time"))?
        .as_secs();
    let (fetch, catalog) = if matches!(profile.auth, Auth::ChatGptPlan(_)) {
        validate_plan_profile(profile)?;
        fetch_plan_catalog(lease_access_token(&lease)?).await?
    } else {
        fetch_catalog_with_key(
            &profile.base_url,
            profile.protocol,
            profile.client_profile,
            &profile.headers,
            lease.secret(),
        )
        .await?
    };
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
    if matches!(profile.auth, Auth::ChatGptPlan(_)) {
        validate_plan_profile(profile)?;
        return fetch_plan_catalog(lease_access_token(lease)?)
            .await
            .map(|_| ());
    }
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
    if matches!(profile.auth, Auth::ChatGptPlan(_)) {
        validate_plan_profile(profile)?;
        return fetch_plan_catalog(lease_access_token(lease)?)
            .await
            .map(|(fetch, _)| fetch);
    }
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
    fn plan_catalog_only_exposes_visible_slugs_in_provider_order() {
        let data = json!({"models":[
            {"visibility":"list","slug":"gpt-b","display_name":"GPT B","context_window":32768},
            {"visibility":"hidden","slug":"private","display_name":"Hidden"},
            {"visibility":"list","slug":"gpt-a","display_name":"GPT A","id":"not-the-slug","pricing":{"prompt":"0","completion":"0"}},
            {"visibility":"list","slug":"gpt-b","display_name":"Duplicate"},
            {"visibility":"list","slug":"bad\n"},
            {"slug":"undetermined"}
        ]});
        let models = parse_plan_models(&data).unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["gpt-b", "gpt-a"]
        );
        assert_eq!(models[0].display_name.as_deref(), Some("GPT B"));
        assert_eq!(models[0].context_window, Some(32768));
        assert!(!models[1].free);
        assert_eq!(models[1].price_in, None);
        assert!(parse_plan_models(&json!({"data":[{"id":"api-model"}]})).is_err());
        assert!(
            parse_plan_models(&json!({"models":[{"slug":"hidden","visibility":"hidden"}]}))
                .is_err()
        );
    }

    #[tokio::test]
    async fn plan_catalog_http_fixture_isolates_selected_bearer_and_never_switches_after_rejection()
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Fixture uses test-only network destination with fabricated tokens.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1/models", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for (token, status, body) in [
                (
                    "test-account-a",
                    "200 OK",
                    r#"{"models":[{"visibility":"list","slug":"model-a"}]}"#,
                ),
                (
                    "test-account-b",
                    "200 OK",
                    r#"{"models":[{"visibility":"list","slug":"model-b"}]}"#,
                ),
                (
                    "test-account-a",
                    "401 Unauthorized",
                    r#"{"detail":"sensitive test-account-a"}"#,
                ),
                (
                    "test-account-b",
                    "429 Too Many Requests",
                    r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded"}}"#,
                ),
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                while !bytes.ends_with(b"\r\n\r\n") {
                    assert!(bytes.len() < 8192);
                    bytes.push(stream.read_u8().await.unwrap());
                }
                let request = String::from_utf8(bytes).unwrap();
                assert!(request.starts_with("GET /v1/models "));
                let lower = request.to_ascii_lowercase();
                assert!(lower.contains(&format!("authorization: bearer {token}\r\n")));
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
            // No hidden replay/account switch after the final quota error.
            assert!(
                tokio::time::timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err()
            );
        });
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .unwrap();
        let (a, _) = fetch_plan_catalog_at(client.clone(), &endpoint, "test-account-a")
            .await
            .unwrap();
        let (b, _) = fetch_plan_catalog_at(client.clone(), &endpoint, "test-account-b")
            .await
            .unwrap();
        assert_eq!(a.models[0].id, "model-a");
        assert_eq!(b.models[0].id, "model-b");
        assert!(!format!("{a:?}").contains("test-account-a"));
        let error = fetch_plan_catalog_at(client.clone(), &endpoint, "test-account-a")
            .await
            .unwrap_err();
        assert!(error.message.contains("401") && !error.message.contains("test-account-a"));
        let error = fetch_plan_catalog_at(client, &endpoint, "test-account-b")
            .await
            .unwrap_err();
        assert!(error.message.contains("429"));
        server.await.unwrap();
    }

    #[test]
    fn plan_profile_cannot_change_origin_or_headers() {
        let profile = accordcode_domain::ConnectionProfile {
            id: "p".to_owned().try_into().unwrap(),
            name: "ChatGPT".to_owned(),
            base_url: PLAN_BASE.to_owned(),
            protocol: ApiProtocol::OpenAiResponses,
            client_profile: ClientProfile::Default,
            auth: Auth::ChatGptPlan("p".to_owned().try_into().unwrap()),
            model_ids: vec!["model".to_owned()],
            headers: Default::default(),
            model_cache: None,
        };
        assert!(validate_plan_profile(&profile).is_ok());
        for origin in [
            "https://example.test/v1",
            "http://api.openai.com/v1",
            "https://api.openai.com:444/v1",
            "https://api.openai.com/v1?foo=bar",
        ] {
            let mut changed = profile.clone();
            changed.base_url = origin.to_owned();
            assert!(validate_plan_profile(&changed).is_err());
        }
        let mut changed = profile.clone();
        changed.headers.insert("X-Custom".into(), "value".into());
        assert!(validate_plan_profile(&changed).is_err());
        let mut changed = profile.clone();
        changed.protocol = ApiProtocol::OpenAiChatCompletions;
        assert!(validate_plan_profile(&changed).is_err());
        let mut changed = profile.clone();
        changed.client_profile = ClientProfile::Codex;
        assert!(validate_plan_profile(&changed).is_err());
    }

    #[test]
    fn plan_failures_distinguish_auth_quota_and_temporary_unavailability() {
        let unauthorized = plan_status_error(StatusCode::UNAUTHORIZED);
        let quota = plan_status_error(StatusCode::TOO_MANY_REQUESTS);
        assert!(unauthorized.message.contains("401"));
        assert!(quota.message.contains("429"));
        assert!(quota.message.contains("chatgpt.com"));
        assert!(
            plan_status_error(StatusCode::SERVICE_UNAVAILABLE)
                .message
                .contains("retained")
        );
        assert!(
            plan_stream_error(Some("subscription_sharing_usage_limit_exceeded"))
                .message
                .contains("429")
        );
        assert!(
            !plan_stream_error(Some("token-secret"))
                .message
                .contains("token-secret")
        );
    }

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
