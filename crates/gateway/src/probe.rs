use std::time::Duration;

use accordcode_connections::{ConnectionLease, validate_profile};
use accordcode_domain::{AccordError, ApiProtocol, ClientAdapter, ErrorKind, Result, SecretStore};
use reqwest::{Client, StatusCode, header::HeaderValue};
use zeroize::Zeroizing;

use crate::{ClientAdapters, routing::endpoint, validate_native_claude};

/// Check the configured API via its model-list endpoint without running inference.
pub async fn check_connection<S: SecretStore>(lease: &ConnectionLease<S>) -> Result<()> {
    let profile = lease.profile();
    validate_profile(profile)?;
    if !ClientAdapters.supports(profile.protocol, profile.client_profile) {
        validate_native_claude(profile)?;
    }
    let url = endpoint(profile, "models", None)?;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| failure("Cannot initialize connection check"))?;
    let request = client.get(url);
    let request = if profile.protocol == ApiProtocol::AnthropicMessages {
        let mut key = HeaderValue::from_bytes(lease.secret().expose())
            .map_err(|_| AccordError::invalid("Invalid API key"))?;
        key.set_sensitive(true);
        request
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01")
    } else {
        let mut bytes = Zeroizing::new(b"Bearer ".to_vec());
        bytes.extend_from_slice(lease.secret().expose());
        let mut key =
            HeaderValue::from_bytes(&bytes).map_err(|_| AccordError::invalid("Invalid API key"))?;
        key.set_sensitive(true);
        request.header("authorization", key)
    };
    let status = request
        .send()
        .await
        .map_err(|_| failure("Service unavailable or timed out"))?
        .status();
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Err(AccordError::invalid("API key rejected or lacks permission"))
        }
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => Err(failure(
            "Model-list endpoint unavailable; check the base URL and API protocol",
        )),
        status if status.is_success() => Ok(()),
        _ => Err(failure(
            "Service returned an error during the model-list check",
        )),
    }
}

fn failure(message: &str) -> AccordError {
    AccordError {
        kind: ErrorKind::Transport,
        message: message.to_owned(),
    }
}
