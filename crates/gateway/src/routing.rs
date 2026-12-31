use accordcode_domain::{AccordError, ConnectionProfile, ErrorKind, Result};
use hyper::{HeaderMap, Method, Uri};
use serde_json::Value;
use url::Url;

pub(crate) fn route(method: &Method, uri: &Uri) -> Result<&'static str> {
    if method != Method::POST
        || uri.authority().is_some()
        || uri.scheme().is_some()
        || uri.query().is_some_and(|query| query != "beta=true")
    {
        return Err(AccordError::invalid("Unsupported gateway route"));
    }
    match uri.path() {
        "/v1/messages" => Ok("messages"),
        "/v1/messages/count_tokens" => Ok("messages/count_tokens"),
        _ => Err(AccordError {
            kind: ErrorKind::NotFound,
            message: "Unknown gateway route".to_owned(),
        }),
    }
}

pub(crate) fn native_request(profile: &ConnectionProfile, bytes: &[u8]) -> Result<bool> {
    crate::validate_native_claude(profile)?;
    let body: Value = serde_json::from_slice(bytes)
        .map_err(|_| AccordError::invalid("Expected native Messages JSON object"))?;
    if !body.is_object() || body["messages"].as_array().is_none() {
        return Err(AccordError::invalid("Expected native Messages JSON object"));
    }
    let model = body["model"]
        .as_str()
        .ok_or_else(|| AccordError::invalid("Native request requires a model"))?;
    if !profile
        .model_ids
        .iter()
        .any(|configured| configured == model)
    {
        return Err(AccordError::invalid(
            "Requested model is not configured for this connection",
        ));
    }
    match body.get("stream") {
        Some(Value::Bool(stream)) => Ok(*stream),
        None => Ok(false),
        _ => Err(AccordError::invalid("Native stream must be a boolean")),
    }
}

pub(crate) fn endpoint(
    profile: &ConnectionProfile,
    route: &str,
    query: Option<&str>,
) -> Result<Url> {
    let mut url = Url::parse(&profile.base_url)
        .map_err(|_| AccordError::invalid("Invalid connection URL"))?;
    let prefix = if url.path().trim_end_matches('/').is_empty() {
        "/v1"
    } else {
        url.path().trim_end_matches('/')
    };
    let path = format!("{prefix}/{route}");
    url.set_path(&path);
    url.set_query(query);
    Ok(url)
}

pub(crate) fn native_headers(headers: &HeaderMap, response: bool) -> HeaderMap {
    let connection_fields: Vec<_> = headers
        .get_all("connection")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|value| value.trim().to_ascii_lowercase())
        .collect();
    let mut result = HeaderMap::new();
    for (name, value) in headers {
        let field = name.as_str();
        if matches!(
            field,
            "host"
                | "authorization"
                | "x-api-key"
                | "proxy-authorization"
                | "proxy-authenticate"
                | "cookie"
                | "set-cookie"
                | "connection"
                | "transfer-encoding"
                | "content-length"
                | "keep-alive"
                | "te"
                | "trailer"
                | "upgrade"
                | "location"
                | "origin"
                | "referer"
                | "forwarded"
        ) || field.starts_with("x-forwarded-")
            || connection_fields.iter().any(|blocked| blocked == field)
        {
            continue;
        }
        if response
            || field == "content-type"
            || field == "accept"
            || field == "user-agent"
            || field == "x-app"
            || field.starts_with("anthropic-")
            || field.starts_with("x-stainless-")
            || field.starts_with("x-anthropic-")
        {
            result.append(name.clone(), value.clone());
        }
    }
    result
}
