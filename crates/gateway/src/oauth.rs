use std::{sync::Arc, time::Duration};

use accordcode_connections::{FileConnectionStore, SaveOutcome};
use accordcode_domain::{
    AccordError, ApiProtocol, ConnectionProfile, Result, SecretStore, SecretValue,
};
use aws_lc_rs::{digest, rand};
use base64::prelude::{BASE64_URL_SAFE_NO_PAD, Engine as _};
use reqwest::Client;
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use url::Url;
use zeroize::Zeroizing;

use crate::transport::failure;

const AUTHORIZE: &str = "https://openrouter.ai/auth";
const EXCHANGE: &str = "https://openrouter.ai/api/v1/auth/keys";
const API_BASE: &str = "https://openrouter.ai/api/v1";

/// Single-use PKCE verifier for environments without browser callbacks.
pub struct PendingHeadlessOpenRouterOAuth {
    verifier: Zeroizing<String>,
}

impl PendingHeadlessOpenRouterOAuth {
    /// Supply only the code shown by OpenRouter, collected via a hidden prompt.
    pub async fn finish(self, oauth: &OpenRouterOAuth, code: SecretValue) -> Result<SecretValue> {
        let code = std::str::from_utf8(code.expose())
            .ok()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 4096
                    && s.bytes().all(|b| b.is_ascii_graphic())
                    && !s.contains("://")
            })
            .ok_or_else(|| {
                AccordError::invalid("Expected a single OpenRouter authorization code")
            })?;
        oauth.exchange(code, &self.verifier).await
    }
}

/// OpenRouter's documented OAuth PKCE grant returns an API key, not a
/// refresh token. Store it with the regular SecretStore API-key workflow.
pub struct OpenRouterOAuth {
    client: Client,
    exchange: Url,
}

/// Show this URL to the user. Neither the verifier nor the API key is in it.
pub struct OAuthAuthorization {
    pub url: String,
    pub callback_url: String,
}

/// A single-use callback receiver. Dropping it cancels the pending sign-in.
pub struct PendingOpenRouterOAuth {
    listener: TcpListener,
    verifier: Zeroizing<String>,
    state: Zeroizing<String>,
    port: u16,
}

fn random_token() -> Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new([0_u8; 32]);
    rand::fill(&mut *bytes).map_err(|_| failure("Cannot generate OAuth PKCE material"))?;
    Ok(Zeroizing::new(BASE64_URL_SAFE_NO_PAD.encode(*bytes)))
}

impl OpenRouterOAuth {
    pub fn new() -> Result<Self> {
        Self::with_endpoint(EXCHANGE)
    }

    fn with_endpoint(endpoint: &str) -> Result<Self> {
        let exchange = Url::parse(endpoint)
            .map_err(|_| AccordError::invalid("Invalid OAuth exchange endpoint"))?;
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .referer(false)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| failure("Cannot initialize OAuth transport"))?;
        Ok(Self { client, exchange })
    }

    fn pkce_url(&self) -> Result<(Url, Zeroizing<String>)> {
        let verifier = random_token()?;
        let challenge =
            BASE64_URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
        let mut url = Url::parse(AUTHORIZE).map_err(|_| failure("Invalid OAuth authorize URL"))?;
        url.query_pairs_mut()
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("key_label", "AccordCode");
        Ok((url, verifier))
    }

    pub fn begin_headless(&self) -> Result<(String, PendingHeadlessOpenRouterOAuth)> {
        let (url, verifier) = self.pkce_url()?;
        Ok((url.into(), PendingHeadlessOpenRouterOAuth { verifier }))
    }

    /// Always create a fresh profile; never attach the key to an imported URL.
    pub async fn create_connection<S: SecretStore + 'static>(
        store: Arc<FileConnectionStore<S>>,
        name: String,
        models: Vec<String>,
        key: SecretValue,
    ) -> Result<SaveOutcome> {
        tokio::task::spawn_blocking(move || {
            store.create(
                name,
                API_BASE.into(),
                ApiProtocol::OpenAiChatCompletions,
                models,
                &key,
            )
        })
        .await
        .map_err(|_| {
            failure("OpenRouter connection save interrupted; inspect stored connections")
        })?
    }

    /// Use the profile captured before opening the browser, not a later reload.
    pub async fn relogin<S: SecretStore + 'static>(
        store: Arc<FileConnectionStore<S>>,
        expected: ConnectionProfile,
        key: SecretValue,
    ) -> Result<SaveOutcome> {
        if !matches!(
            expected.base_url.as_str(),
            API_BASE | "https://openrouter.ai/api/v1/"
        ) || expected.protocol != ApiProtocol::OpenAiChatCompletions
        {
            return Err(AccordError::invalid(
                "OpenRouter sign-in requires the official Chat Completions endpoint",
            ));
        }
        tokio::task::spawn_blocking(move || store.rekey_if_current(&expected, &key))
            .await
            .map_err(|_| failure("OpenRouter key update interrupted; inspect stored connections"))?
    }

    pub async fn begin_localhost(&self) -> Result<(OAuthAuthorization, PendingOpenRouterOAuth)> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| failure("Cannot bind OAuth localhost callback"))?;
        let port = listener
            .local_addr()
            .map_err(|_| failure("Cannot inspect OAuth callback address"))?
            .port();
        let callback_url = format!("http://localhost:{port}/callback");
        let (mut url, verifier) = self.pkce_url()?;
        let state = random_token()?;
        url.query_pairs_mut()
            .append_pair("callback_url", &callback_url)
            .append_pair("state", &state);
        Ok((
            OAuthAuthorization {
                url: url.into(),
                callback_url,
            },
            PendingOpenRouterOAuth {
                listener,
                verifier,
                state,
                port,
            },
        ))
    }

    async fn exchange(&self, code: &str, verifier: &str) -> Result<SecretValue> {
        let mut response = self
            .client
            .post(self.exchange.clone())
            .json(&json!({
                "code": code,
                "code_verifier": verifier,
                "code_challenge_method": "S256",
            }))
            .send()
            .await
            .map_err(|_| failure("OAuth exchange failed; sign in again"))?;
        if !response.status().is_success() {
            return Err(failure("OAuth code rejected or expired; sign in again"));
        }
        let mut bytes = Zeroizing::new(Vec::new());
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| failure("Cannot read OAuth response"))?
        {
            if bytes.len() + chunk.len() > 32 * 1024 {
                return Err(failure("OAuth response is too large"));
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| failure("Invalid OAuth response"))?;
        let key = value
            .get("key")
            .and_then(|key| key.as_str())
            .filter(|key| {
                !key.is_empty()
                    && key.len() <= 8191
                    && key.bytes().all(|byte| byte.is_ascii_graphic())
            })
            .ok_or_else(|| failure("OAuth response did not contain a valid API key"))?;
        SecretValue::from_bytes(key.as_bytes().to_vec())
    }
}

impl PendingOpenRouterOAuth {
    pub async fn finish(self, oauth: &OpenRouterOAuth) -> Result<SecretValue> {
        let code = tokio::time::timeout(Duration::from_secs(600), self.callback())
            .await
            .map_err(|_| failure("OAuth callback timed out; sign in again"))??;
        oauth.exchange(&code, &self.verifier).await
    }

    async fn callback(&self) -> Result<Zeroizing<String>> {
        let (mut stream, peer) = self
            .listener
            .accept()
            .await
            .map_err(|_| failure("OAuth callback failed"))?;
        if !peer.ip().is_loopback() {
            return Err(failure("OAuth callback must originate on localhost"));
        }
        let mut request = Zeroizing::new(Vec::new());
        loop {
            let mut bytes = [0_u8; 1024];
            let count = stream
                .read(&mut bytes)
                .await
                .map_err(|_| failure("OAuth callback failed"))?;
            if count == 0 || request.len() + count > 8192 {
                return Err(failure("Invalid OAuth callback request"));
            }
            request.extend_from_slice(&bytes[..count]);
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let request =
            std::str::from_utf8(&request).map_err(|_| failure("Invalid OAuth callback request"))?;
        let mut lines = request.split("\r\n");
        let target = lines
            .next()
            .and_then(|line| line.strip_prefix("GET "))
            .and_then(|line| line.strip_suffix(" HTTP/1.1"))
            .filter(|target| target.starts_with("/callback?"))
            .ok_or_else(|| failure("Invalid OAuth callback request"))?;
        let hosts: Vec<_> = lines
            .take_while(|line| !line.is_empty())
            .filter_map(|line| line.split_once(':'))
            .filter(|(name, _)| name.eq_ignore_ascii_case("host"))
            .map(|(_, value)| value.trim())
            .collect();
        if hosts != [format!("localhost:{}", self.port)] {
            return Err(failure("Invalid OAuth callback host"));
        }
        let url = Url::parse(&format!("http://localhost:{}{target}", self.port))
            .map_err(|_| failure("Invalid OAuth callback URL"))?;
        let mut code = None;
        let mut state = None;
        for (name, value) in url.query_pairs() {
            match name.as_ref() {
                "code" if code.is_none() => code = Some(Zeroizing::new(value.into_owned())),
                "state" if state.is_none() => state = Some(Zeroizing::new(value.into_owned())),
                _ => return Err(failure("OAuth authorization denied or callback is invalid")),
            }
        }
        if state.as_deref() != Some(&*self.state) {
            return Err(failure("OAuth state mismatch; sign in again"));
        }
        let code = code
            .filter(|value| !value.is_empty() && value.len() <= 4096)
            .ok_or_else(|| failure("OAuth code missing; sign in again"))?;
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Type: text/plain\r\n\r\nReturn to AccordCode.").await;
        Ok(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn invalid_state_and_duplicate_codes_never_reach_exchange() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let oauth =
            OpenRouterOAuth::with_endpoint(&format!("http://{}", server.local_addr().unwrap()))
                .unwrap();
        for query in [
            "code=fake&state=wrong",
            "code=fake&code=duplicate",
            "error=access_denied",
        ] {
            let (_, pending) = oauth.begin_localhost().await.unwrap();
            let port = pending.port;
            let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            socket
                .write_all(
                    format!("GET /callback?{query} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n")
                        .as_bytes(),
                )
                .await
                .unwrap();
            let err = tokio::time::timeout(Duration::from_secs(1), pending.finish(&oauth))
                .await
                .unwrap()
                .unwrap_err();
            assert!(!err.message.contains("fake"));
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(20), server.accept())
                .await
                .is_err()
        );
    }

    async fn mock_oauth() -> (OpenRouterOAuth, TcpListener) {
        let exchange_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let endpoint = format!(
            "http://{}/exchange",
            exchange_listener.local_addr().unwrap()
        );
        let oauth = OpenRouterOAuth::with_endpoint(&endpoint).unwrap();
        (oauth, exchange_listener)
    }

    fn mock_exchange(
        exchange_listener: TcpListener,
        auth_url: &Url,
    ) -> tokio::task::JoinHandle<()> {
        let params: std::collections::BTreeMap<_, _> =
            auth_url.query_pairs().into_owned().collect();
        assert_eq!(auth_url.host_str(), Some("openrouter.ai"));
        assert_eq!(params["code_challenge_method"], "S256");
        assert!(!params.contains_key("code_verifier"));

        let challenge = params["code_challenge"].clone();
        tokio::spawn(async move {
            let (mut stream, _) = exchange_listener.accept().await.unwrap();
            let mut request = String::new();
            while !request.ends_with('}') {
                let mut buf = [0; 1024];
                let n = stream.read(&mut buf).await.unwrap();
                assert!(n > 0 && request.len() < 8192);
                request.push_str(std::str::from_utf8(&buf[..n]).unwrap());
            }
            let body: serde_json::Value =
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(
                challenge,
                BASE64_URL_SAFE_NO_PAD.encode(digest::digest(
                    &digest::SHA256,
                    body["code_verifier"].as_str().unwrap().as_bytes()
                ))
            );
            assert!(request.starts_with("POST /exchange HTTP/1.1\r\n"));
            assert!(request.contains("\"code\":\"mock-code\""));
            assert!(request.contains("\"code_challenge_method\":\"S256\""));
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 30\r\nconnection: close\r\n\r\n{\"key\":\"sk-or-v1-dummy-oauth\"}",
                )
                .await
                .unwrap();
        })
    }

    #[tokio::test]
    async fn headless_code_is_bound_to_verifier_and_invalid_input_stays_local() {
        let (oauth, listener) = mock_oauth().await;
        for invalid in [" ", "mock-code\nextra", "https://example.test/?code=fake"] {
            let (_, pending) = oauth.begin_headless().unwrap();
            let code = SecretValue::from_bytes(invalid.as_bytes().to_vec()).unwrap();
            let error = tokio::time::timeout(Duration::from_secs(1), pending.finish(&oauth, code))
                .await
                .unwrap()
                .unwrap_err();
            assert!(!error.message.contains("mock-code"));
        }
        let (url, pending) = oauth.begin_headless().unwrap();
        let url = Url::parse(&url).unwrap();
        assert!(
            !url.query_pairs()
                .any(|(k, _)| matches!(k.as_ref(), "callback_url" | "state"))
        );
        let server = mock_exchange(listener, &url);
        let key = pending
            .finish(
                &oauth,
                SecretValue::from_bytes(b"mock-code".to_vec()).unwrap(),
            )
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(key.expose(), b"sk-or-v1-dummy-oauth");
    }

    #[tokio::test]
    async fn localhost_pkce_callback_exchanges_only_with_the_mock_and_returns_secret() {
        let (oauth, listener) = mock_oauth().await;
        let (authorization, pending) = oauth.begin_localhost().await.unwrap();
        let auth_url = Url::parse(&authorization.url).unwrap();
        let params: std::collections::BTreeMap<_, _> =
            auth_url.query_pairs().into_owned().collect();
        let exchange_server = mock_exchange(listener, &auth_url);
        let callback_url = authorization.callback_url.clone();
        let callback_task = tokio::spawn(async move { pending.finish(&oauth).await });
        let callback = url::Url::parse(&callback_url).unwrap();
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", callback.port().unwrap()))
            .await
            .unwrap();
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("code", "mock-code")
            .append_pair("state", &params["state"])
            .finish();
        stream
            .write_all(
                format!(
                    "GET /callback?{query} HTTP/1.1\r\nHost: localhost:{}\r\nConnection: close\r\n\r\n",
                    callback.port().unwrap()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let secret = callback_task.await.unwrap().unwrap();
        exchange_server.await.unwrap();
        assert_eq!(secret.expose(), b"sk-or-v1-dummy-oauth");
    }
}
