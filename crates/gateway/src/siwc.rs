//! Official local, open-source Sign in with ChatGPT integration.
//! Protocol: https://developers.openai.com/siwc/token-sharing-open-source/sign-in
//! Persistence and refresh locking belong to the owning connection store.
use crate::{OAuthAuthorization, transport::failure};
use accordcode_domain::{AccordError, Result};
use aws_lc_rs::{digest, rand, signature};
use base64::prelude::{BASE64_URL_SAFE_NO_PAD, Engine as _};
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use url::Url;
use zeroize::{Zeroize, Zeroizing};

pub const ISSUER: &str = "https://auth.openai.com";
pub const RESOURCE: &str = "https://api.openai.com/v1";
const AUTHORIZE: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const DISCOVERY: &str = "https://auth.openai.com/.well-known/openid-configuration";
const INITIAL_CLIENT: &str = "dynamic_agent_client";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const REQUIRED_SCOPES: [&str; 2] = ["resource.invoke", "chatgpt.tokens.use.direct"];

/// Non-secret registration metadata. Keep it even after sign-out.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Registration {
    pub client_id: String,
    pub subject: Option<String>,
    pub email: Option<String>,
    pub ext_agent_host_id: String,
}

/// Secret record. Only the protected store may serialize this value.
/// Never use Debug or send it to the UI.
#[derive(Serialize, Deserialize)]
pub struct Credentials {
    pub registration: Registration,
    pub id_token: String,
    pub access_token: String,
    pub refresh_token: String,
    pub scopes: Vec<String>,
    pub expires_at: u64,
}

impl Drop for Credentials {
    fn drop(&mut self) {
        self.id_token.zeroize();
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| failure("System clock is invalid"))
}
fn token_valid(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_graphic())
}
fn client_valid(s: &str) -> bool {
    s != INITIAL_CLIENT
        && token_valid(s, 512)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn host_valid(s: &str) -> bool {
    let Some(s) = s.strip_prefix("urn:uuid:") else {
        return false;
    };
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
fn scopes_valid(scopes: &[String]) -> bool {
    REQUIRED_SCOPES
        .iter()
        .all(|scope| scopes.iter().any(|s| s == scope))
}
impl Credentials {
    pub fn needs_refresh(&self) -> bool {
        now().map_or(true, |t| self.expires_at <= t.saturating_add(60))
    }
    /// Structural check for a credential record in trusted runtime storage.
    /// Signature and token scope validation happen at exchange/refresh.
    pub fn validate(&self) -> Result<()> {
        if !client_valid(&self.registration.client_id)
            || !host_valid(&self.registration.ext_agent_host_id)
            || !self
                .registration
                .subject
                .as_deref()
                .is_some_and(|s| token_valid(s, 1024))
            || !token_valid(&self.id_token, 65536)
            || !token_valid(&self.access_token, 65536)
            || !token_valid(&self.refresh_token, 65536)
            || !scopes_valid(&self.scopes)
            || self.expires_at == 0
        {
            return Err(failure(
                "Invalid ChatGPT plan credential record; sign in again",
            ));
        }
        Ok(())
    }
}

fn random_token() -> Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new([0_u8; 32]);
    rand::fill(&mut *bytes).map_err(|_| failure("Cannot generate OAuth material"))?;
    Ok(Zeroizing::new(BASE64_URL_SAFE_NO_PAD.encode(*bytes)))
}
fn auth_url() -> Result<Url> {
    Url::parse(AUTHORIZE).map_err(|_| failure("Invalid ChatGPT authorization endpoint"))
}
fn trusted_issuer_url(s: &str) -> Result<Url> {
    let url = Url::parse(s).map_err(|_| failure("Invalid OpenAI discovery endpoint"))?;
    if url.scheme() != "https"
        || url.host_str() != Some("auth.openai.com")
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(failure("Untrusted OpenAI discovery endpoint"));
    }
    Ok(url)
}

pub struct Siwc {
    client: Client,
}
pub struct PendingSiwc {
    listener: TcpListener,
    redirect_uri: String,
    state: Zeroizing<String>,
    nonce: Zeroizing<String>,
    verifier: Zeroizing<String>,
    registration: Registration,
}
/// Single-use authorization. The registration may be retained before the code
/// exchange for retry with the issued client ID (but not as an active account).
pub struct SiwcGrant {
    pub registration: Registration,
    code: Zeroizing<String>,
    nonce: Zeroizing<String>,
    verifier: Zeroizing<String>,
    redirect_uri: String,
}
#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    jwks_uri: String,
    revocation_endpoint: String,
}
#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}
#[derive(Deserialize)]
struct Jwk {
    kid: Option<String>,
    kty: String,
    #[serde(rename = "use")]
    purpose: Option<String>,
    alg: Option<String>,
    n: Option<String>,
    e: Option<String>,
}
#[derive(Deserialize)]
struct JwtHeader {
    alg: String,
    kid: String,
    crit: Option<Vec<String>>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    Single(String),
    Multiple(Vec<String>),
}
#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    aud: Audience,
    azp: Option<String>,
    exp: u64,
    nonce: Option<String>,
    email: Option<String>,
    iat: Option<u64>,
    nbf: Option<u64>,
}
#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    token_type: String,
    expires_in: u64,
    scope: Option<String>,
}
impl Drop for TokenResponse {
    fn drop(&mut self) {
        self.access_token.zeroize();
        if let Some(s) = self.refresh_token.as_mut() {
            s.zeroize();
        }
        if let Some(s) = self.id_token.as_mut() {
            s.zeroize();
        }
    }
}

async fn read_json<T: serde::de::DeserializeOwned>(
    mut response: Response,
    max: usize,
) -> Result<T> {
    if !response.status().is_success() {
        return Err(failure(
            "OpenAI rejected the authentication request; sign in again if required",
        ));
    }
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| failure("Cannot read OpenAI authentication response"))?
    {
        if bytes.len().saturating_add(chunk.len()) > max {
            return Err(failure("OpenAI authentication response is too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| failure("Invalid OpenAI authentication response"))
}
fn form(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter().copied())
        .finish()
}

impl Siwc {
    pub fn new() -> Result<Self> {
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .referer(false)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(25))
            .build()
            .map_err(|_| failure("Cannot initialize OpenAI authentication transport"))?;
        Ok(Self { client })
    }
    pub fn new_host_id() -> Result<String> {
        let mut b = [0_u8; 16];
        rand::fill(&mut b).map_err(|_| failure("Cannot generate agent host ID"))?;
        b[6] = (b[6] & 0x0f) | 0x40;
        b[8] = (b[8] & 0x3f) | 0x80;
        Ok(format!(
            "urn:uuid:{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            b[0],
            b[1],
            b[2],
            b[3],
            b[4],
            b[5],
            b[6],
            b[7],
            b[8],
            b[9],
            b[10],
            b[11],
            b[12],
            b[13],
            b[14],
            b[15]
        ))
    }
    pub async fn begin(
        &self,
        host_id: &str,
        existing: Option<&Registration>,
    ) -> Result<(OAuthAuthorization, PendingSiwc)> {
        if !host_valid(host_id) {
            return Err(AccordError::invalid("Invalid ChatGPT agent host ID"));
        }
        if existing.is_some_and(|r| r.ext_agent_host_id != host_id || !client_valid(&r.client_id)) {
            return Err(AccordError::invalid(
                "ChatGPT registration belongs to another host",
            ));
        }
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| failure("Cannot bind ChatGPT localhost callback"))?;
        let port = listener
            .local_addr()
            .map_err(|_| failure("Cannot inspect ChatGPT callback address"))?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}/auth/callback");
        let state = random_token()?;
        let nonce = random_token()?;
        let verifier = random_token()?;
        let challenge =
            BASE64_URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
        let mut url = auth_url()?;
        let registration = existing.cloned().unwrap_or_else(|| Registration {
            client_id: INITIAL_CLIENT.into(),
            subject: None,
            email: None,
            ext_agent_host_id: host_id.into(),
        });
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("client_id", &registration.client_id);
            if existing.is_none() {
                query.append_pair("agent_name_hint", "AccordCode");
            }
            query
                .append_pair("ext_agent_host_id", host_id)
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", &redirect_uri)
                .append_pair("scope", SCOPES)
                .append_pair("resource", RESOURCE)
                .append_pair("state", &state)
                .append_pair("nonce", &nonce)
                .append_pair("code_challenge_method", "S256")
                .append_pair("code_challenge", &challenge);
            // Optional identity hint is purposely omitted: authorization URLs may
            // pass through the native bridge. Verified subject is still enforced.
        }
        Ok((
            OAuthAuthorization {
                url: url.into(),
                callback_url: redirect_uri.clone(),
            },
            PendingSiwc {
                listener,
                redirect_uri,
                state,
                nonce,
                verifier,
                registration,
            },
        ))
    }
    async fn discovery(&self) -> Result<Discovery> {
        let response = self
            .client
            .get(DISCOVERY)
            .send()
            .await
            .map_err(|_| failure("OpenAI discovery unavailable"))?;
        let meta: Discovery = read_json(response, 128 * 1024).await?;
        if meta.issuer != ISSUER {
            return Err(failure("Unexpected OpenAI issuer"));
        }
        trusted_issuer_url(&meta.jwks_uri)?;
        trusted_issuer_url(&meta.revocation_endpoint)?;
        Ok(meta)
    }
    async fn claims(&self, token: &str, client: &str, nonce: Option<&str>) -> Result<Claims> {
        let meta = self.discovery().await?;
        let response = self
            .client
            .get(trusted_issuer_url(&meta.jwks_uri)?)
            .send()
            .await
            .map_err(|_| failure("OpenAI signing keys unavailable"))?;
        let keys: Jwks = read_json(response, 256 * 1024).await?;
        validate_jwt(token, client, nonce, &keys, now()?)
    }
    async fn token(&self, pairs: &[(&str, &str)]) -> Result<TokenResponse> {
        self.token_at(TOKEN, pairs).await
    }
    // Private endpoint argument, never supplied by a profile or public API.
    // The test-only loopback fixture exercises actual form serialization and
    // response parsing without contacting any provider.
    async fn token_at(&self, endpoint: &str, pairs: &[(&str, &str)]) -> Result<TokenResponse> {
        let response = self
            .client
            .post(endpoint)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form(pairs))
            .send()
            .await
            .map_err(|_| failure("OpenAI token request failed; sign in again if required"))?;
        read_json(response, 256 * 1024).await
    }
    pub async fn exchange(&self, grant: SiwcGrant) -> Result<Credentials> {
        let token = self
            .token(&[
                ("grant_type", "authorization_code"),
                ("client_id", &grant.registration.client_id),
                ("code", &grant.code),
                ("code_verifier", &grant.verifier),
                ("redirect_uri", &grant.redirect_uri),
                ("resource", RESOURCE),
            ])
            .await?;
        let id = token
            .id_token
            .as_deref()
            .ok_or_else(|| failure("OpenAI did not return an ID token"))?;
        let claims = self
            .claims(id, &grant.registration.client_id, Some(&grant.nonce))
            .await?;
        let reg = checked_identity(grant.registration, claims)?;
        assemble(reg, token, None)
    }
    /// Caller MUST serialize same-registration refreshes and persist the complete
    /// replacement atomically before issuing any new inference request.
    pub async fn refresh(&self, current: &Credentials) -> Result<Credentials> {
        current.validate()?;
        let token = self
            .token(&[
                ("grant_type", "refresh_token"),
                ("client_id", &current.registration.client_id),
                ("refresh_token", &current.refresh_token),
                ("resource", RESOURCE),
            ])
            .await?;
        let reg = if let Some(id) = token.id_token.as_deref() {
            checked_identity(
                current.registration.clone(),
                self.claims(id, &current.registration.client_id, None)
                    .await?,
            )?
        } else {
            current.registration.clone()
        };
        assemble(reg, token, Some(current))
    }
    /// The caller must clear local tokens whether revocation succeeds or fails;
    /// on failure expose that remote revocation was not confirmed.
    pub async fn revoke(&self, current: &Credentials) -> Result<()> {
        current.validate()?;
        let meta = self.discovery().await?;
        let endpoint = trusted_issuer_url(&meta.revocation_endpoint)?;
        for attempt in 0..3 {
            let response = self
                .client
                .post(endpoint.clone())
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(form(&[
                    ("token", &current.refresh_token),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", &current.registration.client_id),
                ]))
                .send()
                .await;
            match response {
                Ok(response) if response.status() == StatusCode::OK => return Ok(()),
                Ok(response) if !response.status().is_server_error() => break,
                _ => {}
            }
            if attempt < 2 {
                tokio::time::sleep(Duration::from_millis(250 << attempt)).await;
            }
        }
        Err(failure(
            "Remote ChatGPT revocation was not confirmed; disconnect AccordCode in ChatGPT Settings",
        ))
    }
}
fn checked_identity(mut registration: Registration, claims: Claims) -> Result<Registration> {
    if registration
        .subject
        .as_ref()
        .is_some_and(|s| s != &claims.sub)
    {
        return Err(failure(
            "ChatGPT signed in to a different account; existing credentials were not replaced",
        ));
    }
    registration.subject = Some(claims.sub);
    registration.email = claims
        .email
        .filter(|s| s.len() <= 320 && !s.chars().any(|c| c.is_control()));
    Ok(registration)
}
fn assemble(
    registration: Registration,
    mut response: TokenResponse,
    previous: Option<&Credentials>,
) -> Result<Credentials> {
    if !response.token_type.eq_ignore_ascii_case("bearer")
        || response.expires_in == 0
        || response.expires_in > 31 * 24 * 3600
    {
        return Err(failure("Invalid ChatGPT token type or expiry"));
    }
    // OAuth permits the refresh response to omit scope and unchanged refresh
    // token. Initial grants must include both; no implied permission escalation.
    let scopes = response
        .scope
        .take()
        .map(|s| s.split_ascii_whitespace().map(str::to_owned).collect())
        .or_else(|| previous.map(|p| p.scopes.clone()))
        .ok_or_else(|| failure("OpenAI returned no granted scopes"))?;
    if !scopes_valid(&scopes) {
        return Err(failure("ChatGPT plan usage permission was not granted"));
    }
    let credentials = Credentials {
        registration,
        id_token: response
            .id_token
            .take()
            .or_else(|| previous.map(|p| p.id_token.clone()))
            .ok_or_else(|| failure("Missing ChatGPT ID token"))?,
        access_token: std::mem::take(&mut response.access_token),
        refresh_token: response
            .refresh_token
            .take()
            .or_else(|| previous.map(|p| p.refresh_token.clone()))
            .ok_or_else(|| failure("Missing ChatGPT refresh token"))?,
        scopes,
        expires_at: now()?
            .checked_add(response.expires_in)
            .ok_or_else(|| failure("Invalid ChatGPT token expiry"))?,
    };
    credentials.validate()?;
    Ok(credentials)
}

fn validate_jwt(
    token: &str,
    client: &str,
    nonce: Option<&str>,
    keys: &Jwks,
    time: u64,
) -> Result<Claims> {
    let invalid = || failure("ChatGPT ID token verification failed");
    if !token_valid(token, 65536) || !client_valid(client) {
        return Err(invalid());
    }
    let mut parts = token.split('.');
    let (Some(head), Some(body), Some(sig), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid());
    };
    let header: JwtHeader =
        serde_json::from_slice(&BASE64_URL_SAFE_NO_PAD.decode(head).map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
    if header.alg != "RS256" || header.crit.is_some() || !token_valid(&header.kid, 512) {
        return Err(invalid());
    }
    let matching: Vec<_> = keys
        .keys
        .iter()
        .filter(|k| k.kid.as_deref() == Some(&header.kid))
        .collect();
    let [key] = matching.as_slice() else {
        return Err(invalid());
    };
    if key.kty != "RSA"
        || key.alg.as_deref().is_some_and(|a| a != "RS256")
        || key.purpose.as_deref().is_some_and(|u| u != "sig")
    {
        return Err(invalid());
    }
    let n = BASE64_URL_SAFE_NO_PAD
        .decode(key.n.as_deref().ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    let e = BASE64_URL_SAFE_NO_PAD
        .decode(key.e.as_deref().ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    let sig = BASE64_URL_SAFE_NO_PAD.decode(sig).map_err(|_| invalid())?;
    if !(256..=1024).contains(&n.len()) || e.is_empty() || e.len() > 8 {
        return Err(invalid());
    }
    let public = signature::RsaPublicKeyComponents { n: &n, e: &e };
    public
        .verify(
            &signature::RSA_PKCS1_2048_8192_SHA256,
            format!("{head}.{body}").as_bytes(),
            &sig,
        )
        .map_err(|_| invalid())?;
    let claims: Claims =
        serde_json::from_slice(&BASE64_URL_SAFE_NO_PAD.decode(body).map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
    let aud_valid = match &claims.aud {
        Audience::Single(a) => a == client,
        Audience::Multiple(a) => {
            a.iter().any(|v| v == client) && (a.len() == 1 || claims.azp.as_deref() == Some(client))
        }
    };
    if claims.iss != ISSUER
        || !aud_valid
        || claims.azp.as_deref().is_some_and(|a| a != client)
        || claims.exp <= time
        || claims.iat.is_some_and(|t| t > time.saturating_add(60))
        || claims.nbf.is_some_and(|t| t > time.saturating_add(60))
        || !token_valid(&claims.sub, 1024)
        || nonce.is_some_and(|n| claims.nonce.as_deref() != Some(n))
    {
        return Err(invalid());
    }
    Ok(claims)
}

impl PendingSiwc {
    pub async fn callback(self) -> Result<SiwcGrant> {
        let (code, client_id) = tokio::time::timeout(Duration::from_secs(600), self.receive())
            .await
            .map_err(|_| failure("ChatGPT authorization timed out"))??;
        let mut registration = self.registration;
        registration.client_id = client_id;
        Ok(SiwcGrant {
            code,
            registration,
            nonce: self.nonce,
            verifier: self.verifier,
            redirect_uri: self.redirect_uri,
        })
    }
    async fn receive(&self) -> Result<(Zeroizing<String>, String)> {
        let (mut stream, peer) = self
            .listener
            .accept()
            .await
            .map_err(|_| failure("ChatGPT callback failed"))?;
        if !peer.ip().is_loopback() {
            return Err(failure("Non-local ChatGPT callback"));
        }
        let port = self
            .listener
            .local_addr()
            .map_err(|_| failure("Cannot inspect ChatGPT callback"))?
            .port();
        let mut request = Zeroizing::new(Vec::new());
        loop {
            let mut bytes = Zeroizing::new([0_u8; 1024]);
            let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut *bytes))
                .await
                .map_err(|_| failure("ChatGPT callback read timed out"))?
                .map_err(|_| failure("ChatGPT callback failed"))?;
            if n == 0 || request.len() + n > 16384 {
                return Err(failure("Invalid ChatGPT callback request"));
            }
            request.extend_from_slice(&bytes[..n]);
            if request.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let parsed = parse_callback(&request, port, &self.state, &self.registration.client_id);
        let reply = if parsed.is_ok() {
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\nReturn to AccordCode to check sign-in status."
        } else {
            "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\nSign-in was not completed. Return to AccordCode."
        };
        let _ =
            tokio::time::timeout(Duration::from_secs(2), stream.write_all(reply.as_bytes())).await;
        parsed
    }
}
fn parse_callback(
    request: &[u8],
    port: u16,
    expected_state: &str,
    expected_client: &str,
) -> Result<(Zeroizing<String>, String)> {
    let invalid = || failure("Invalid ChatGPT callback; sign in again");
    let request = std::str::from_utf8(request).map_err(|_| invalid())?;
    let mut lines = request.split("\r\n");
    let target = lines
        .next()
        .and_then(|l| l.strip_prefix("GET "))
        .and_then(|l| l.strip_suffix(" HTTP/1.1"))
        .filter(|t| t.starts_with("/auth/callback?") && !t.contains('#'))
        .ok_or_else(invalid)?;
    let hosts: Vec<_> = lines
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':'))
        .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
        .map(|(_, v)| v.trim())
        .collect();
    if hosts != [format!("127.0.0.1:{port}")] {
        return Err(invalid());
    }
    let url = Url::parse(&format!("http://127.0.0.1:{port}{target}")).map_err(|_| invalid())?;
    if url.path() != "/auth/callback" || url.fragment().is_some() {
        return Err(invalid());
    }
    let mut params = BTreeMap::new();
    for (k, v) in url.query_pairs() {
        if params
            .insert(k.into_owned(), Zeroizing::new(v.into_owned()))
            .is_some()
        {
            return Err(invalid());
        }
    }
    if params.get("state").map(|v| v.as_str()) != Some(expected_state) {
        return Err(failure("ChatGPT authorization state mismatch"));
    }
    if params.contains_key("error") {
        return Err(failure(
            "ChatGPT sign-in was cancelled or permission denied",
        ));
    }
    let client = match params.get("client_id").map(|v| v.as_str()) {
        Some(id)
            if client_valid(id) && (expected_client == INITIAL_CLIENT || expected_client == id) =>
        {
            id.to_owned()
        }
        None if client_valid(expected_client) => expected_client.to_owned(),
        _ => {
            return Err(failure(
                "ChatGPT callback returned an invalid or different client registration",
            ));
        }
    };
    let code = params
        .remove("code")
        .filter(|c| token_valid(c, 8192))
        .ok_or_else(invalid)?;
    Ok((code, client))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::{rsa::KeySize, signature::KeyPair};
    use serde_json::{Value, json};

    fn test_key() -> (signature::RsaKeyPair, Jwks) {
        let key = signature::RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        // The generated fixture exports a PKCS#1 DER public key, a sequence
        // of two positive integers. Decode only this trusted test fixture.
        fn der_item<'a>(input: &mut &'a [u8], tag: u8) -> &'a [u8] {
            assert_eq!(input[0], tag);
            let first = input[1];
            let (offset, len) = if first < 128 {
                (2, usize::from(first))
            } else {
                let count = usize::from(first & 127);
                assert!(count <= 4);
                (
                    2 + count,
                    input[2..2 + count]
                        .iter()
                        .fold(0usize, |v, b| (v << 8) | usize::from(*b)),
                )
            };
            let value = &input[offset..offset + len];
            *input = &input[offset + len..];
            value
        }
        let mut der = key.public_key().as_ref();
        let mut sequence = der_item(&mut der, 0x30);
        assert!(der.is_empty());
        let n = der_item(&mut sequence, 0x02);
        let n = n.strip_prefix(&[0]).unwrap_or(n);
        let e = der_item(&mut sequence, 0x02);
        let e = e.strip_prefix(&[0]).unwrap_or(e);
        assert!(sequence.is_empty());
        let components = signature::RsaPublicKeyComponents { n, e };
        let jwks = Jwks {
            keys: vec![Jwk {
                kid: Some("fixture".into()),
                kty: "RSA".into(),
                purpose: Some("sig".into()),
                alg: Some("RS256".into()),
                n: Some(BASE64_URL_SAFE_NO_PAD.encode(components.n)),
                e: Some(BASE64_URL_SAFE_NO_PAD.encode(components.e)),
            }],
        };
        (key, jwks)
    }
    fn jwt(key: &signature::RsaKeyPair, claims: &Value) -> String {
        let head = BASE64_URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&json!({"alg":"RS256","kid":"fixture"})).unwrap());
        let body = BASE64_URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
        let data = format!("{head}.{body}");
        let mut signature = vec![0; key.public_modulus_len()];
        key.sign(
            &signature::RSA_PKCS1_SHA256,
            &rand::SystemRandom::new(),
            data.as_bytes(),
            &mut signature,
        )
        .unwrap();
        format!("{data}.{}", BASE64_URL_SAFE_NO_PAD.encode(signature))
    }
    #[test]
    fn verifies_signature_issuer_audience_nonce_expiry_and_identity() {
        let (key, jwks) = test_key();
        let base = json!({"iss":ISSUER,"aud":"oaiapp_fixture","sub":"user-a","nonce":"nonce-a",
            "exp":200,"iat":90,"email":"a@example.invalid"});
        let token = jwt(&key, &base);
        let claims = validate_jwt(&token, "oaiapp_fixture", Some("nonce-a"), &jwks, 100).unwrap();
        let reg = Registration {
            client_id: "oaiapp_fixture".into(),
            subject: None,
            email: None,
            ext_agent_host_id: Siwc::new_host_id().unwrap(),
        };
        let reg = checked_identity(reg, claims).unwrap();
        assert_eq!(reg.subject.as_deref(), Some("user-a"));
        let mut altered = base.clone();
        altered["sub"] = json!("user-b");
        let claims = validate_jwt(
            &jwt(&key, &altered),
            "oaiapp_fixture",
            Some("nonce-a"),
            &jwks,
            100,
        )
        .unwrap();
        assert!(checked_identity(reg, claims).is_err());
        for (field, val) in [
            ("iss", json!("https://example.invalid")),
            ("exp", json!(100)),
            ("aud", json!("oaiapp_other")),
            ("aud", json!(["oaiapp_fixture", "other"])),
            ("azp", json!("wrong")),
            ("nonce", json!("wrong")),
            ("sub", json!("")),
            ("iat", json!(999)),
            ("nbf", json!(999)),
        ] {
            let mut altered = base.clone();
            altered[field] = val;
            assert!(
                validate_jwt(
                    &jwt(&key, &altered),
                    "oaiapp_fixture",
                    Some("nonce-a"),
                    &jwks,
                    100
                )
                .is_err()
            );
        }
        let forged = jwt(&test_key().0, &base);
        assert!(validate_jwt(&forged, "oaiapp_fixture", Some("nonce-a"), &jwks, 100).is_err());
        let mut invalid = token.clone();
        let last = invalid.pop().unwrap();
        invalid.push(if last == 'A' { 'B' } else { 'A' });
        assert!(validate_jwt(&invalid, "oaiapp_fixture", Some("nonce-a"), &jwks, 100).is_err());
    }
    fn request(query: &str) -> Vec<u8> {
        format!("GET /auth/callback?{query} HTTP/1.1\r\nHost: 127.0.0.1:12345\r\n\r\n").into_bytes()
    }
    #[test]
    fn rejects_wrong_state_duplicate_keys_denial_and_wrong_registration() {
        for query in [
            "code=x&state=wrong&client_id=oaiapp_a",
            "code=x&state=s&state=s&client_id=oaiapp_a",
            "error=access_denied&state=s",
            "code=x&code=y&state=s&client_id=oaiapp_a",
            "code=x&state=s",
            "code=x&state=s&client_id=dynamic_agent_client",
            "code=x&state=s&client_id=https://evil.invalid",
        ] {
            assert!(parse_callback(&request(query), 12345, "s", INITIAL_CLIENT).is_err());
        }
        assert!(
            parse_callback(
                &request("code=x&state=s&client_id=oaiapp_b"),
                12345,
                "s",
                "oaiapp_a"
            )
            .is_err()
        );
        assert_eq!(
            parse_callback(&request("code=x&state=s"), 12345, "s", "oaiapp_a")
                .unwrap()
                .1,
            "oaiapp_a"
        );
        assert_eq!(
            parse_callback(
                &request("code=x&scope=openid&state=s&client_id=oaiapp_b"),
                12345,
                "s",
                INITIAL_CLIENT
            )
            .unwrap()
            .1,
            "oaiapp_b"
        );
        assert!(
            parse_callback(
                &request("code=x&state=s&client_id=oaiapp_a"),
                12346,
                "s",
                INITIAL_CLIENT
            )
            .is_err()
        );
    }
    #[tokio::test]
    async fn localhost_grant_uses_matching_verifier_and_single_callback() {
        let oauth = Siwc::new().unwrap();
        let host = Siwc::new_host_id().unwrap();
        let (authorization, pending) = oauth.begin(&host, None).await.unwrap();
        let auth = Url::parse(&authorization.url).unwrap();
        let params: BTreeMap<_, _> = auth.query_pairs().into_owned().collect();
        assert_eq!(auth.as_str().split('?').next(), Some(AUTHORIZE));
        assert_eq!(params["client_id"], INITIAL_CLIENT);
        assert_eq!(params["agent_name_hint"], "AccordCode");
        assert_eq!(params["ext_agent_host_id"], host);
        assert_eq!(params["redirect_uri"], authorization.callback_url);
        assert_eq!(params["code_challenge_method"], "S256");
        assert!(!params.contains_key("code_verifier"));
        let callback = Url::parse(&authorization.callback_url).unwrap();
        assert_eq!(callback.path(), "/auth/callback");
        assert_eq!(callback.host_str(), Some("127.0.0.1"));
        let port = callback.port().unwrap();
        let callback_task = tokio::spawn(pending.callback());
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        stream.write_all(format!("GET /auth/callback?code=mock-code&state={}&client_id=oaiapp_mock HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",params["state"]).as_bytes()).await.unwrap();
        let grant = callback_task.await.unwrap().unwrap();
        assert_eq!(grant.registration.client_id, "oaiapp_mock");
        assert_eq!(grant.registration.ext_agent_host_id, host);
        assert_eq!(&*grant.code, "mock-code");
        assert_eq!(&*grant.nonce, &params["nonce"]);
        assert_eq!(
            BASE64_URL_SAFE_NO_PAD
                .encode(digest::digest(&digest::SHA256, grant.verifier.as_bytes())),
            params["code_challenge"]
        );
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_err()
        );
        let (authorization, pending) = oauth.begin(&host, Some(&grant.registration)).await.unwrap();
        let auth = Url::parse(&authorization.url).unwrap();
        let retry: BTreeMap<_, _> = auth.query_pairs().into_owned().collect();
        assert_eq!(retry["client_id"], "oaiapp_mock");
        assert!(!retry.contains_key("agent_name_hint"));
        assert_ne!(retry["state"], params["state"]);
        assert_ne!(retry["nonce"], params["nonce"]);
        assert_ne!(retry["code_challenge"], params["code_challenge"]);
        let port = Url::parse(&authorization.callback_url)
            .unwrap()
            .port()
            .unwrap();
        drop(pending);
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_err()
        );
    }
    fn tokens(
        scope: Option<&str>,
        access: &str,
        refresh: Option<&str>,
        id: Option<&str>,
    ) -> TokenResponse {
        TokenResponse {
            access_token: access.into(),
            refresh_token: refresh.map(str::to_owned),
            id_token: id.map(str::to_owned),
            token_type: "Bearer".into(),
            expires_in: 3600,
            scope: scope.map(str::to_owned),
        }
    }
    #[test]
    fn scope_and_refresh_replacement_are_atomic_and_account_isolated() {
        let host = Siwc::new_host_id().unwrap();
        let reg1 = Registration {
            client_id: "oaiapp_one".into(),
            subject: Some("user-a".into()),
            email: Some("a@example.invalid".into()),
            ext_agent_host_id: host.clone(),
        };
        let reg2 = Registration {
            client_id: "oaiapp_two".into(),
            subject: Some("user-b".into()),
            email: Some("b@example.invalid".into()),
            ext_agent_host_id: host,
        };
        let first = assemble(
            reg1.clone(),
            tokens(
                Some(SCOPES),
                "access-first",
                Some("refresh-first"),
                Some("id-first"),
            ),
            None,
        )
        .unwrap();
        let other = assemble(
            reg2,
            tokens(
                Some(SCOPES),
                "access-other",
                Some("refresh-other"),
                Some("id-other"),
            ),
            None,
        )
        .unwrap();
        assert!(!first.needs_refresh());
        let updated = assemble(
            reg1.clone(),
            tokens(None, "access-next", Some("refresh-next"), None),
            Some(&first),
        )
        .unwrap();
        assert_eq!(updated.refresh_token, "refresh-next");
        assert_eq!(updated.access_token, "access-next");
        assert_eq!(updated.id_token, "id-first");
        assert_eq!(other.refresh_token, "refresh-other");
        assert!(
            assemble(
                reg1.clone(),
                tokens(
                    Some("openid resource.invoke"),
                    "access",
                    Some("refresh"),
                    Some("id")
                ),
                None
            )
            .is_err()
        );
        assert!(
            assemble(
                reg1.clone(),
                tokens(None, "access", Some("refresh"), Some("id")),
                None
            )
            .is_err()
        );
        assert!(
            assemble(
                reg1,
                tokens(Some("openid"), "access", Some("refresh"), None),
                Some(&first)
            )
            .is_err()
        );
    }
    #[tokio::test]
    async fn mock_token_transport_does_not_follow_redirects_and_parses_rotation() {
        let oauth = Siwc::new().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/token", listener.local_addr().unwrap());
        let forbidden = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination = format!("http://{}/unexpected", forbidden.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for attempt in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let body = loop {
                    let mut buf = [0; 512];
                    let n = stream.read(&mut buf).await.unwrap();
                    assert!(n > 0 && request.len() < 16384);
                    request.extend_from_slice(&buf[..n]);
                    if let Some((head, body)) = std::str::from_utf8(&request)
                        .unwrap()
                        .split_once("\r\n\r\n")
                    {
                        assert!(head.starts_with("POST /token HTTP/1.1"));
                        let length: usize = head
                            .lines()
                            .filter_map(|line| line.split_once(':'))
                            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                            .unwrap()
                            .1
                            .trim()
                            .parse()
                            .unwrap();
                        if body.len() >= length {
                            break body.to_owned();
                        }
                    }
                };
                let params: BTreeMap<_, _> = url::form_urlencoded::parse(body.as_bytes())
                    .into_owned()
                    .collect();
                assert_eq!(params["grant_type"], "refresh_token");
                assert_eq!(params["client_id"], "oaiapp_mock");
                assert_eq!(params["resource"], RESOURCE);
                assert_eq!(params["refresh_token"], "mock-refresh+&");
                assert!(!params.contains_key("scope"));
                if attempt == 0 {
                    stream.write_all(format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: {destination}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
                } else {
                    let body=json!({"access_token":"mock-access","refresh_token":"rotated-refresh","token_type":"Bearer","expires_in":3600}).to_string();
                    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
                }
            }
        });
        let pairs = [
            ("grant_type", "refresh_token"),
            ("client_id", "oaiapp_mock"),
            ("refresh_token", "mock-refresh+&"),
            ("resource", RESOURCE),
        ];
        let denied = oauth.token_at(&endpoint, &pairs).await;
        assert!(denied.is_err());
        let response = oauth.token_at(&endpoint, &pairs).await.unwrap();
        assert_eq!(response.access_token, "mock-access");
        assert_eq!(response.refresh_token.as_deref(), Some("rotated-refresh"));
        assert!(response.scope.is_none());
        server.await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(30), forbidden.accept())
                .await
                .is_err()
        );
    }
    #[test]
    fn validates_discovery_origin_and_encodes_form() {
        for url in [
            "http://auth.openai.com/jwks",
            "https://auth.openai.com.evil.invalid/jwks",
            "https://evil.invalid@auth.openai.com/jwks",
            "https://auth.openai.com:444/jwks",
            "https://auth.openai.com/jwks?access=bad",
            "https://auth.openai.com/jwks#bad",
        ] {
            assert!(trusted_issuer_url(url).is_err());
        }
        assert!(trusted_issuer_url("https://auth.openai.com/.well-known/jwks.json").is_ok());
        let pairs = form(&[
            ("grant_type", "authorization_code"),
            ("code", "dummy+&=test"),
            ("redirect_uri", "http://127.0.0.1:321/auth/callback"),
        ]);
        let decoded: BTreeMap<_, _> = url::form_urlencoded::parse(pairs.as_bytes())
            .into_owned()
            .collect();
        assert_eq!(decoded["code"], "dummy+&=test");
        assert_eq!(
            decoded["redirect_uri"],
            "http://127.0.0.1:321/auth/callback"
        );
    }
}
