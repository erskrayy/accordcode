//! Native-only MCP credentials. No RPC accepts or returns credential values.
use crate::mcp::{LockedMcp, Server, Servers};
use accordcode_connections::SecretToolStore;
use accordcode_domain::{AccordError, Result, SecretRef, SecretStore, SecretValue};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use zeroize::{Zeroize, Zeroizing};

fn fail(message: &'static str) -> AccordError {
    AccordError::invalid(message)
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn binding(tx: &LockedMcp, server: &Server) -> Result<String> {
    let identity = tx.identity()?;
    let mut bytes = Vec::new();
    let endpoint = server
        .url
        .as_deref()
        .ok_or_else(|| fail("MCP authentication requires HTTP"))?;
    for field in [
        identity.as_slice(),
        server.id.as_bytes(),
        endpoint.as_bytes(),
    ] {
        bytes.extend_from_slice(&(field.len() as u64).to_be_bytes());
        bytes.extend_from_slice(field);
    }
    Ok(hex(&aws_lc_rs::digest::digest(
        &aws_lc_rs::digest::SHA256,
        &bytes,
    )
    .as_ref()[..16]))
}
fn valid_ref(tx: &LockedMcp, server: &Server) -> Result<SecretRef> {
    let prefix = format!("mcp-v3-{}-", binding(tx, server)?);
    let reference = server
        .bearer_ref
        .as_deref()
        .ok_or_else(|| fail("No MCP credential"))?;
    let suffix = reference.strip_prefix(&prefix).filter(|s| {
        s.len() == 32
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    });
    if suffix.is_none() {
        return Err(fail(
            "Unbound legacy MCP credential; re-enter in native Settings",
        ));
    }
    SecretRef::try_from(reference.to_owned())
}
fn new_ref(tx: &LockedMcp, server: &Server) -> Result<SecretRef> {
    let mut random = [0u8; 16];
    aws_lc_rs::rand::fill(&mut random).map_err(|_| fail("MCP secure randomness unavailable"))?;
    SecretRef::try_from(format!("mcp-v3-{}-{}", binding(tx, server)?, hex(&random)))
}
fn token(value: &str) -> bool {
    (16..=6144).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
}
// OAuth policy v3; identical explicit ranges in desktop/native_rpc.py. Shared
// fixtures cover public/private/mapped/loopback and URL syntax in both languages.
fn in4(ip: std::net::Ipv4Addr, base: [u8; 4], bits: u32) -> bool {
    let mask = u32::MAX << (32 - bits);
    (u32::from(ip) & mask) == (u32::from(std::net::Ipv4Addr::from(base)) & mask)
}
fn in6(ip: std::net::Ipv6Addr, base: &str, bits: u32) -> bool {
    let mask = u128::MAX << (128 - bits);
    (u128::from(ip) & mask)
        == (u128::from(
            base.parse::<std::net::Ipv6Addr>()
                .expect("fixed IPv6 policy"),
        ) & mask)
}
fn address_allowed(ip: std::net::IpAddr, allow_loopback: bool) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            if allow_loopback && ip.is_loopback() {
                return true;
            }
            ![
                ([0, 0, 0, 0], 8),
                ([10, 0, 0, 0], 8),
                ([100, 64, 0, 0], 10),
                ([127, 0, 0, 0], 8),
                ([169, 254, 0, 0], 16),
                ([172, 16, 0, 0], 12),
                ([192, 0, 0, 0], 24),
                ([192, 0, 2, 0], 24),
                ([192, 88, 99, 0], 24),
                ([192, 168, 0, 0], 16),
                ([198, 18, 0, 0], 15),
                ([198, 51, 100, 0], 24),
                ([203, 0, 113, 0], 24),
                ([224, 0, 0, 0], 4),
                ([240, 0, 0, 0], 4),
            ]
            .iter()
            .any(|(base, bits)| in4(ip, *base, *bits))
        }
        std::net::IpAddr::V6(ip) => {
            (allow_loopback && ip == std::net::Ipv6Addr::LOCALHOST)
                || (in6(ip, "2000::", 3)
                    && ![
                        ("2001::", 23),
                        ("2001:db8::", 32),
                        ("2002::", 16),
                        ("3fff::", 20),
                    ]
                    .iter()
                    .any(|(base, bits)| in6(ip, base, *bits)))
        }
    }
}
fn loopback_host(u: &url::Url) -> bool {
    match u.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip == std::net::Ipv6Addr::LOCALHOST,
        Some(url::Host::Domain(host)) => host == "localhost",
        None => false,
    }
}
fn safe_url(raw: &str) -> Option<url::Url> {
    if raw.is_empty()
        || raw.len() > 4096
        || !raw.bytes().all(|b| (0x21..=0x7e).contains(&b))
        || raw.contains(['\\', '#', '?'])
        || !(raw.starts_with("https://") || raw.starts_with("http://"))
    {
        return None;
    }
    let authority = raw.split_once("://")?.1.split('/').next()?;
    if authority.contains(['@', '%']) || authority.ends_with(':') {
        return None;
    }
    let raw_host = if let Some(v) = authority.strip_prefix('[') {
        v.split_once(']')?.0
    } else {
        authority.split(':').next()?
    };
    let u = url::Url::parse(raw).ok()?;
    if !u.username().is_empty()
        || u.password().is_some()
        || u.port() == Some(0)
        || u.fragment().is_some()
        || u.query().is_some()
    {
        return None;
    }
    match u.host()? {
        url::Host::Ipv4(ip) => {
            if raw_host.parse::<std::net::Ipv4Addr>().ok() != Some(ip) {
                return None;
            }
        }
        url::Host::Ipv6(ip) => {
            if raw_host.parse::<std::net::Ipv6Addr>().ok() != Some(ip) {
                return None;
            }
        }
        url::Host::Domain(host) => {
            let labels: Vec<_> = host.split('.').collect();
            let last = *labels.last()?;
            if host.len() > 253
                || labels.iter().any(|l| {
                    l.is_empty()
                        || l.len() > 63
                        || l.starts_with('-')
                        || l.ends_with('-')
                        || !l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
                || last.bytes().all(|b| b.is_ascii_digit())
                || last
                    .strip_prefix("0x")
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return None;
            }
        }
    }
    if u.scheme() != "https" && !(u.scheme() == "http" && loopback_host(&u)) {
        return None;
    }
    Some(u)
}
fn same_origin(a: &str, b: &str) -> bool {
    safe_url(a)
        .zip(safe_url(b))
        .is_some_and(|(a, b)| a.origin() == b.origin())
}
fn destination_url(resource: &str, target: &str) -> Result<(url::Url, bool)> {
    let resource = safe_url(resource).ok_or_else(|| fail("Invalid MCP OAuth resource URL"))?;
    let url = safe_url(target).ok_or_else(|| fail("Invalid MCP OAuth destination URL"))?;
    let allow_loopback = loopback_host(&resource) && loopback_host(&url);
    if url.scheme() != "https" && !allow_loopback {
        return Err(fail("MCP OAuth destination requires HTTPS"));
    }
    match url.host() {
        Some(url::Host::Ipv4(ip)) if !address_allowed(ip.into(), allow_loopback) => {
            return Err(fail("MCP OAuth refused a private or non-public address"));
        }
        Some(url::Host::Ipv6(ip)) if !address_allowed(ip.into(), allow_loopback) => {
            return Err(fail("MCP OAuth refused a private or non-public address"));
        }
        Some(url::Host::Domain("localhost")) if !allow_loopback => {
            return Err(fail("MCP OAuth refused a private or non-public address"));
        }
        _ => {}
    }
    Ok((url, allow_loopback))
}
fn checked_addresses(
    addrs: &[std::net::SocketAddr],
    allow_loopback: bool,
) -> Result<std::net::SocketAddr> {
    if addrs.is_empty()
        || !addrs
            .iter()
            .all(|a| address_allowed(a.ip(), allow_loopback))
    {
        return Err(fail("MCP OAuth refused a private or non-public address"));
    }
    Ok(addrs[0])
}
pub(crate) async fn oauth_client(
    resource: &str,
    target: &str,
    timeout: Duration,
) -> Result<reqwest::Client> {
    let (url, allow_loopback) = destination_url(resource, target)?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| fail("Invalid MCP OAuth port"))?;
    let (host, addrs) = match url.host().ok_or_else(|| fail("Invalid MCP OAuth host"))? {
        url::Host::Ipv4(ip) => (None, vec![std::net::SocketAddr::new(ip.into(), port)]),
        url::Host::Ipv6(ip) => (None, vec![std::net::SocketAddr::new(ip.into(), port)]),
        url::Host::Domain(host) => {
            let addrs = if host == "localhost" {
                vec![std::net::SocketAddr::from(([127, 0, 0, 1], port))]
            } else {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    tokio::net::lookup_host((host, port)),
                )
                .await
                .map_err(|_| fail("MCP OAuth DNS lookup timed out"))?
                .map_err(|_| fail("MCP OAuth DNS lookup failed"))?
                .collect()
            };
            (Some(host.to_owned()), addrs)
        }
    };
    let chosen = checked_addresses(&addrs, allow_loopback)?;
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(5))
        .timeout(timeout);
    if let Some(host) = host {
        builder = builder.resolve(&host, chosen);
    }
    builder
        .build()
        .map_err(|_| fail("Cannot create pinned MCP OAuth HTTPS client"))
}
fn audience_matches(value: &Value, expected: &str) -> bool {
    if value.as_str() == Some(expected) {
        return true;
    }
    value.as_array().is_some_and(|items| {
        let mut seen = std::collections::HashSet::new();
        !items.is_empty()
            && items.len() <= 64
            && items.iter().all(|v| {
                v.as_str()
                    .is_some_and(|s| !s.is_empty() && s.len() <= 4096 && seen.insert(s))
            })
            && seen.contains(expected)
    })
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Credential {
    pub(crate) kind: String,
    pub(crate) access_token: String,
    #[serde(default)]
    pub(crate) refresh_token: Option<String>,
    pub(crate) resource: String,
    #[serde(default)]
    pub(crate) issuer: Option<String>,
    #[serde(default)]
    pub(crate) client_id: Option<String>,
    #[serde(default)]
    pub(crate) expires_at: Option<u64>,
    #[serde(default)]
    pub(crate) revocation_endpoint: Option<String>,
    #[serde(default)]
    pub(crate) token_endpoint: Option<String>,
    #[serde(default)]
    pub(crate) scopes: Option<Vec<String>>,
}
impl Drop for Credential {
    fn drop(&mut self) {
        self.access_token.zeroize();
        if let Some(token) = &mut self.refresh_token {
            token.zeroize();
        }
    }
}
impl Credential {
    fn validate(&self, server: &Server) -> Result<()> {
        if server.url.as_deref() != Some(&self.resource)
            || safe_url(&self.resource).is_none()
            || !token(&self.access_token)
        {
            return Err(fail("Invalid or misbound MCP credential"));
        }
        destination_url(&self.resource, &self.resource)?;
        match self.kind.as_str() {
            "bearer"
                if self.refresh_token.is_none()
                    && self.issuer.is_none()
                    && self.client_id.is_none()
                    && self.expires_at.is_none()
                    && self.revocation_endpoint.is_none()
                    && self.token_endpoint.is_none()
                    && self.scopes.is_none() =>
            {
                Ok(())
            }
            "oauth" => {
                let issuer = self
                    .issuer
                    .as_deref()
                    .filter(|v| safe_url(v).is_some())
                    .ok_or_else(|| fail("Invalid MCP OAuth issuer"))?;
                if self.client_id.as_ref().is_none_or(|v| {
                    v.is_empty() || v.len() > 1024 || !v.bytes().all(|b| b.is_ascii_graphic())
                }) || self.expires_at.is_none_or(|x| x == 0)
                    || self.refresh_token.as_ref().is_some_and(|v| !token(v))
                    || self
                        .revocation_endpoint
                        .as_ref()
                        .is_some_and(|v| !same_origin(issuer, v))
                    || self
                        .token_endpoint
                        .as_ref()
                        .is_some_and(|v| !same_origin(issuer, v))
                    || self.scopes.as_ref().is_some_and(|scopes| {
                        scopes.len() > 64
                            || scopes
                                .iter()
                                .collect::<std::collections::HashSet<_>>()
                                .len()
                                != scopes.len()
                            || scopes.iter().any(|v| {
                                v.is_empty()
                                    || v.len() > 256
                                    || !v
                                        .bytes()
                                        .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
                            })
                    })
                {
                    return Err(fail("Invalid MCP OAuth credential metadata"));
                }
                destination_url(&self.resource, issuer)?;
                for target in self
                    .revocation_endpoint
                    .iter()
                    .chain(self.token_endpoint.iter())
                {
                    destination_url(&self.resource, target)?;
                }
                // An explicitly reported mismatched JWT audience/issuer is rejected;
                // parsing is only a negative check, never JWT signature validation.
                let parts: Vec<_> = self.access_token.split('.').collect();
                if parts.len() == 3
                    && let Ok(payload) = URL_SAFE_NO_PAD.decode(parts[1])
                    && let Ok(claims) = serde_json::from_slice::<Value>(&payload)
                    && (claims
                        .get("aud")
                        .is_some_and(|a| !audience_matches(a, &self.resource))
                        || claims
                            .get("iss")
                            .is_some_and(|v| v.as_str() != Some(issuer)))
                {
                    return Err(fail("MCP OAuth token audience or issuer mismatch"));
                }
                Ok(())
            }
            _ => Err(fail("Unknown MCP credential mode")),
        }
    }
    fn clamp_expiry(&mut self) {
        if self.kind == "oauth"
            && let Some(part) = self.access_token.split('.').nth(1)
            && let Ok(raw) = URL_SAFE_NO_PAD.decode(part)
            && let Ok(claims) = serde_json::from_slice::<Value>(&raw)
            && let Some(exp) = claims["exp"].as_u64()
        {
            self.expires_at = self.expires_at.map(|e| e.min(exp));
        }
    }
    pub(crate) fn expired(&self) -> bool {
        self.expires_at
            .is_some_and(|x| x <= now().saturating_add(5))
    }
    pub(crate) fn contains_secret(&self, value: &Value) -> bool {
        let raw = value.to_string();
        raw.contains(&self.access_token)
            || self.refresh_token.as_ref().is_some_and(|v| raw.contains(v))
    }
    fn packed(&self) -> Result<SecretValue> {
        let raw = Zeroizing::new(
            serde_json::to_vec(self).map_err(|_| fail("Cannot encode MCP credential"))?,
        );
        let encoded = URL_SAFE_NO_PAD.encode(&*raw);
        if encoded.len() > 8191 {
            return Err(fail("MCP credential exceeds OS keyring helper limit"));
        }
        SecretValue::from_bytes(encoded.into_bytes())
    }
}
fn read_bound(store: &impl SecretStore, tx: &LockedMcp, server: &Server) -> Result<Credential> {
    let reference = valid_ref(tx, server)?;
    let value = store
        .read(&reference)
        .map_err(|_| fail("MCP secure credential unavailable"))?
        .ok_or_else(|| fail("MCP secure credential missing; sign in again"))?;
    let bytes = Zeroizing::new(
        URL_SAFE_NO_PAD
            .decode(value.expose())
            .map_err(|_| fail("MCP credential invalid"))?,
    );
    let mut credential: Credential =
        serde_json::from_slice(&bytes).map_err(|_| fail("MCP credential invalid"))?;
    credential.clamp_expiry();
    credential.validate(server)?;
    Ok(credential)
}
pub(crate) fn load_active(path: &Path, server: &Server) -> Result<Credential> {
    let tx = LockedMcp::lock(path)?;
    let doc = tx.load()?;
    if !doc.servers.iter().any(|s| s == server) {
        return Err(fail("MCP settings changed; approve a new operation"));
    }
    let credential = read_bound(&SecretToolStore::mcp(), &tx, server)?;
    if credential.expired() {
        return Err(fail(
            "MCP OAuth credential expired; sign in again in native Settings",
        ));
    }
    Ok(credential)
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CleanupEntry {
    id: String,
    endpoint: String,
    reference: String,
}
fn load_cleanup(tx: &LockedMcp) -> Result<Vec<CleanupEntry>> {
    let entries: Vec<CleanupEntry> = tx.read_journal()?.unwrap_or_default();
    if entries.len() > 64
        || entries.iter().any(|e| {
            let s = Server {
                id: e.id.clone(),
                command: String::new(),
                url: Some(e.endpoint.clone()),
                bearer_ref: Some(e.reference.clone()),
                args: vec![],
                enabled: false,
            };
            valid_ref(tx, &s).is_err()
        })
    {
        return Err(fail("Invalid MCP cleanup ledger"));
    }
    Ok(entries)
}
fn save_cleanup(tx: &LockedMcp, entries: &[CleanupEntry]) -> Result<()> {
    if entries.len() > 64 {
        return Err(fail(
            "Too many inactive MCP credentials; clean keyring entries first",
        ));
    }
    tx.write_journal(entries)
}
fn track(tx: &LockedMcp, server: &Server, refs: &[&SecretRef]) -> Result<()> {
    let mut entries = load_cleanup(tx)?;
    for r in refs {
        if !entries.iter().any(|e| e.reference == r.as_str()) {
            entries.push(CleanupEntry {
                id: server.id.clone(),
                endpoint: server.url.clone().unwrap(),
                reference: r.as_str().into(),
            });
        }
    }
    save_cleanup(tx, &entries)
}
pub(crate) fn has_pending_for(tx: &LockedMcp, doc: &Servers, server: &Server) -> Result<bool> {
    Ok(load_cleanup(tx)?.iter().any(|e| {
        e.id == server.id
            && Some(e.endpoint.as_str()) == server.url.as_deref()
            && !doc
                .servers
                .iter()
                .any(|s| s.bearer_ref.as_deref() == Some(&e.reference))
    }))
}
fn cleanup_count(tx: &LockedMcp, doc: &Servers) -> Result<usize> {
    Ok(load_cleanup(tx)?
        .iter()
        .filter(|e| {
            !doc.servers
                .iter()
                .any(|s| s.bearer_ref.as_deref() == Some(&e.reference))
        })
        .count())
}
fn cleanup(
    store: &impl SecretStore,
    tx: &LockedMcp,
    doc: &Servers,
    only: Option<&str>,
) -> Result<bool> {
    let mut entries = load_cleanup(tx)?;
    let mut attempted = 0;
    // Active references are never deleted; their journal entry can be forgotten.
    entries.retain(|e| {
        if doc
            .servers
            .iter()
            .any(|s| s.bearer_ref.as_deref() == Some(&e.reference))
        {
            return false;
        }
        if only.is_some_and(|r| r != e.reference) || attempted >= 4 {
            return true;
        }
        attempted += 1;
        SecretRef::try_from(e.reference.clone()).map_or(true, |r| store.delete(&r).is_err())
    });
    save_cleanup(tx, &entries)?;
    Ok(!entries.is_empty())
}

fn status(tx: &LockedMcp, doc: &Servers, server: &Server, store: &impl SecretStore) -> Value {
    let (state, kind, expiry, revocable, refreshable) = if server.bearer_ref.is_none() {
        ("none", None, None, false, false)
    } else if valid_ref(tx, server).is_err() {
        ("legacy", None, None, false, false)
    } else {
        match read_bound(store, tx, server) {
            Ok(c) => (
                if c.expired() { "expired" } else { "ready" },
                Some(c.kind.clone()),
                c.expires_at,
                c.revocation_endpoint.is_some(),
                c.refresh_token.is_some() && c.token_endpoint.is_some(),
            ),
            Err(_) => ("unavailable", None, None, false, false),
        }
    };
    json!({"id":server.id,"endpoint":server.url,"revision":doc.revision().unwrap_or_default(),"enabled":server.enabled,"state":state,"kind":kind,"expires_at":expiry,"revocable":revocable,"refreshable":refreshable,"cleanup_pending":cleanup_count(tx,doc).unwrap_or(1)>0})
}
fn selected(doc: &Servers, id: &str) -> Result<usize> {
    doc.servers
        .iter()
        .position(|v| v.id == id && v.url.is_some())
        .ok_or_else(|| fail("Saved HTTP MCP server not found"))
}
fn exact(doc: &Servers, revision: &str) -> Result<()> {
    if doc.revision()? != revision {
        Err(fail(
            "MCP configuration changed; reopen native authentication",
        ))
    } else {
        Ok(())
    }
}
fn set_bound(
    store: &impl SecretStore,
    tx: &LockedMcp,
    doc: &mut Servers,
    index: usize,
    mut credential: Credential,
) -> Result<Value> {
    credential.clamp_expiry();
    credential.validate(&doc.servers[index])?;
    if credential.expired() {
        return Err(fail("MCP credential already expired"));
    }
    let old = valid_ref(tx, &doc.servers[index]).ok();
    let legacy_detached = old.is_none() && doc.servers[index].bearer_ref.is_some();
    let new = new_ref(tx, &doc.servers[index])?;
    let packed = credential.packed()?;
    let mut refs = vec![&new];
    if let Some(old) = &old {
        refs.push(old);
    }
    track(tx, &doc.servers[index], &refs)?;
    store
        .write(&new, &packed)
        .map_err(|_| fail("Cannot store MCP credential in OS keyring"))?;
    let verified = store
        .read(&new)
        .ok()
        .flatten()
        .is_some_and(|v| v.expose() == packed.expose());
    if !verified {
        let _ = store.delete(&new);
        return Err(fail("Cannot verify MCP credential in OS keyring"));
    }
    doc.servers[index].bearer_ref = Some(new.as_str().to_owned());
    doc.servers[index].enabled = false;
    if tx.write(doc).is_err()
        && !tx
            .load()
            .is_ok_and(|d| d.servers.iter().any(|s| s == &doc.servers[index]))
    {
        let _ = store.delete(&new);
        return Err(fail("Cannot commit MCP credential configuration"));
    }
    let pending = cleanup(
        store,
        tx,
        doc,
        Some(old.as_ref().map(SecretRef::as_str).unwrap_or(new.as_str())),
    )
    .unwrap_or(true);
    let mut out = status(tx, doc, &doc.servers[index], store);
    out["cleanup_pending"] = json!(pending);
    out["legacy_detached"] = json!(legacy_detached);
    Ok(out)
}
fn remove_bound(
    store: &impl SecretStore,
    tx: &LockedMcp,
    doc: &mut Servers,
    index: usize,
) -> Result<Value> {
    let old = valid_ref(tx, &doc.servers[index]).ok();
    let legacy_detached = old.is_none() && doc.servers[index].bearer_ref.is_some();
    if let Some(old) = &old {
        track(tx, &doc.servers[index], &[old])?;
    }
    doc.servers[index].enabled = false;
    doc.servers[index].bearer_ref = None;
    tx.write(doc)?;
    let pending = if let Some(old) = &old {
        cleanup(store, tx, doc, Some(old.as_str())).unwrap_or(true)
    } else {
        cleanup_count(tx, doc).unwrap_or(1) > 0
    };
    let mut out = status(tx, doc, &doc.servers[index], store);
    out["cleanup_pending"] = json!(pending);
    out["legacy_detached"] = json!(legacy_detached);
    Ok(out)
}
async fn revoke(credential: &Credential) -> Result<()> {
    let endpoint = credential.revocation_endpoint.as_deref().ok_or_else(|| {
        fail("MCP OAuth server does not advertise revocation; remove locally instead")
    })?;
    let issuer = credential
        .issuer
        .as_deref()
        .ok_or_else(|| fail("Invalid OAuth issuer"))?;
    if !same_origin(issuer, endpoint) {
        return Err(fail("MCP OAuth revocation endpoint mismatch"));
    }
    let client = oauth_client(&credential.resource, endpoint, Duration::from_secs(8)).await?;
    for (token, hint) in credential
        .refresh_token
        .iter()
        .map(|t| (t.as_str(), "refresh_token"))
        .chain(std::iter::once((
            credential.access_token.as_str(),
            "access_token",
        )))
    {
        let body = zeroize::Zeroizing::new(
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair("token", token)
                .append_pair("token_type_hint", hint)
                .append_pair("client_id", credential.client_id.as_deref().unwrap_or(""))
                .finish(),
        );
        let res = client
            .post(endpoint)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body.to_string())
            .send()
            .await
            .map_err(|_| fail("MCP token revocation failed; credential remains disabled"))?;
        if !res.status().is_success() {
            return Err(fail(
                "MCP token revocation rejected; credential remains disabled",
            ));
        }
    }
    Ok(())
}
async fn refresh(mut credential: Credential, server: &Server) -> Result<Credential> {
    let endpoint = credential
        .token_endpoint
        .as_deref()
        .ok_or_else(|| fail("MCP authorization server did not advertise refresh"))?;
    let refresh_token = credential
        .refresh_token
        .as_deref()
        .ok_or_else(|| fail("MCP OAuth refresh token unavailable"))?;
    if !credential
        .issuer
        .as_ref()
        .is_some_and(|v| same_origin(v, endpoint))
    {
        return Err(fail("MCP refresh endpoint mismatch"));
    }
    let body = Zeroizing::new(
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "refresh_token")
            .append_pair("refresh_token", refresh_token)
            .append_pair("client_id", credential.client_id.as_deref().unwrap_or(""))
            .append_pair("resource", &credential.resource)
            .finish(),
    );
    let client = oauth_client(&credential.resource, endpoint, Duration::from_secs(8)).await?;
    let mut res = client
        .post(endpoint)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| fail("MCP refresh failed; server remains disabled; sign in again"))?;
    if !res.status().is_success()
        || res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            != Some("application/json")
    {
        return Err(fail(
            "MCP refresh rejected; server remains disabled; sign in again",
        ));
    }
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|_| fail("MCP refresh interrupted; server remains disabled; sign in again"))?
    {
        if bytes.len() + chunk.len() > 65536 {
            return Err(fail("MCP refresh response too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    let mut data: Value =
        serde_json::from_slice(&bytes).map_err(|_| fail("Invalid MCP refresh response"))?;
    if !data["token_type"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("bearer"))
    {
        return Err(fail("Invalid MCP refresh token type"));
    }
    for key in ["resource", "audience", "aud"] {
        if data
            .get(key)
            .is_some_and(|v| !audience_matches(v, &credential.resource))
        {
            return Err(fail("MCP refresh audience mismatch"));
        }
    }
    let expiry = data["expires_in"]
        .as_u64()
        .filter(|v| (6..=31536000).contains(v))
        .ok_or_else(|| fail("MCP refresh response lacks a usable expiry"))?;
    let access = data["access_token"]
        .take()
        .as_str()
        .filter(|v| token(v))
        .map(str::to_owned)
        .ok_or_else(|| fail("Invalid MCP refresh response"))?;
    if let Some(scope) = data.get("scope") {
        let scopes: Vec<String> = scope
            .as_str()
            .ok_or_else(|| fail("Invalid MCP refresh scope"))?
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        if credential
            .scopes
            .as_ref()
            .is_some_and(|old| scopes.iter().any(|v| !old.contains(v)))
        {
            return Err(fail("MCP refresh response granted unexpected scope"));
        }
        credential.scopes = Some(scopes);
    }
    credential.access_token.zeroize();
    credential.access_token = access;
    if !data["refresh_token"].is_null() {
        let token = data["refresh_token"]
            .take()
            .as_str()
            .filter(|v| token(v))
            .map(str::to_owned)
            .ok_or_else(|| fail("Invalid MCP refresh response"))?;
        if let Some(old) = &mut credential.refresh_token {
            old.zeroize();
        }
        credential.refresh_token = Some(token);
    }
    credential.expires_at = Some(now().saturating_add(expiry));
    credential.clamp_expiry();
    credential.validate(server)?;
    Ok(credential)
}

/// Native desktop subprocess protocol: values on stdin only; stdout contains status only.
pub async fn command(args: &[std::ffi::OsString]) -> Result<()> {
    if args.len() != 5 {
        return Err(fail(
            "Usage: accordcode mcp-auth ACTION STORAGE WORKSPACE ID REVISION",
        ));
    }
    let action = args[0].to_str().ok_or_else(|| fail("Invalid MCP action"))?;
    let storage = Path::new(&args[1]);
    if !storage.is_absolute() {
        return Err(fail("MCP storage must be an absolute private directory"));
    }
    let cwd =
        fs::canonicalize(Path::new(&args[2])).map_err(|_| fail("Cannot resolve MCP workspace"))?;
    let id = args[3]
        .to_str()
        .filter(|v| crate::mcp::valid_id(v))
        .ok_or_else(|| fail("Invalid MCP server ID"))?;
    let revision = args[4]
        .to_str()
        .ok_or_else(|| fail("Invalid MCP revision"))?;
    let path = storage.join("mcp-servers.json");
    let access = crate::tools::ToolAccess {
        sandbox: Some(crate::tools::Sandbox::WorkspaceWrite),
        ..Default::default()
    };
    if crate::mcp::availability(&cwd, &path, &access).is_some() {
        return Err(fail(
            "MCP authentication requires private storage and restricted workspace",
        ));
    }
    let tx = LockedMcp::lock(&path)?;
    // Read trust from the same directory descriptor; no lexical path re-open.
    let cfg = crate::config::ConfigStore::open(&tx.directory_path())?;
    let trusted = cfg.load_for(&cwd)?.is_directory_trusted(&cwd);
    if matches!(action, "oauth" | "revoke" | "authorize" | "refresh") && !trusted {
        return Err(fail("Trust the workspace before MCP OAuth"));
    }
    let keyring = SecretToolStore::mcp();
    let mut doc = tx.load()?;
    let index = selected(&doc, id)?;
    if action != "status" {
        exact(&doc, revision)?;
    }
    let output = match action {
        "status" | "authorize" => {
            let mut out = status(&tx, &doc, &doc.servers[index], &keyring);
            out["trusted"] = json!(trusted);
            out
        }
        "bearer" | "oauth" => {
            let mut input = Zeroizing::new(Vec::new());
            io::stdin()
                .take(16385)
                .read_to_end(&mut input)
                .map_err(|_| fail("Cannot read MCP credential"))?;
            if input.len() > 16384 {
                return Err(fail("MCP credential too large"));
            }
            let credential = if action == "bearer" {
                Credential {
                    kind: "bearer".into(),
                    access_token: std::str::from_utf8(&input)
                        .map_err(|_| fail("Invalid MCP token"))?
                        .to_owned(),
                    refresh_token: None,
                    resource: doc.servers[index].url.clone().unwrap(),
                    issuer: None,
                    client_id: None,
                    expires_at: None,
                    revocation_endpoint: None,
                    token_endpoint: None,
                    scopes: None,
                }
            } else {
                let c: Credential = serde_json::from_slice(&input)
                    .map_err(|_| fail("Invalid MCP OAuth response"))?;
                if c.kind != "oauth" {
                    return Err(fail("Invalid OAuth credential mode"));
                }
                c
            };
            set_bound(&keyring, &tx, &mut doc, index, credential)?
        }
        "cleanup" => {
            let pending = cleanup(&keyring, &tx, &doc, None)?;
            let mut out = status(&tx, &doc, &doc.servers[index], &keyring);
            out["cleanup_pending"] = json!(pending);
            out
        }
        "refresh" => {
            let old = read_bound(&keyring, &tx, &doc.servers[index])?;
            doc.servers[index].enabled = false;
            tx.write(&doc)?;
            let credential = refresh(old, &doc.servers[index]).await?;
            set_bound(&keyring, &tx, &mut doc, index, credential)?
        }
        "remove" => remove_bound(&keyring, &tx, &mut doc, index)?,
        "revoke" => {
            let credential = read_bound(&keyring, &tx, &doc.servers[index])?;
            doc.servers[index].enabled = false;
            tx.write(&doc)?;
            revoke(&credential).await?;
            remove_bound(&keyring, &tx, &mut doc, index)?
        }
        _ => return Err(fail("Unknown MCP authentication action")),
    };
    println!("{}", output);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::{
        collections::HashMap,
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };
    #[derive(Default)]
    struct Mock {
        data: Mutex<HashMap<String, Vec<u8>>>,
        fail_delete: AtomicBool,
    }
    impl SecretStore for Mock {
        fn read(&self, r: &SecretRef) -> Result<Option<SecretValue>> {
            self.data
                .lock()
                .unwrap()
                .get(r.as_str())
                .cloned()
                .map(SecretValue::from_bytes)
                .transpose()
        }
        fn write(&self, r: &SecretRef, v: &SecretValue) -> Result<()> {
            self.data
                .lock()
                .unwrap()
                .insert(r.as_str().into(), v.expose().to_vec());
            Ok(())
        }
        fn delete(&self, r: &SecretRef) -> Result<()> {
            if self.fail_delete.load(Ordering::SeqCst) {
                return Err(fail("fixture deletion unavailable"));
            }
            self.data.lock().unwrap().remove(r.as_str());
            Ok(())
        }
    }
    fn server() -> Server {
        Server {
            id: "fixture".into(),
            command: String::new(),
            url: Some("https://example.test/mcp".into()),
            bearer_ref: None,
            args: vec![],
            enabled: true,
        }
    }
    fn credential(value: &str) -> Credential {
        Credential {
            kind: "bearer".into(),
            access_token: value.into(),
            refresh_token: None,
            resource: "https://example.test/mcp".into(),
            issuer: None,
            client_id: None,
            expires_at: None,
            revocation_endpoint: None,
            token_endpoint: None,
            scopes: None,
        }
    }
    #[test]
    fn oauth_network_policy_shared_vectors_and_dns_pinning() {
        let values: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/mcp_oauth_policy.json"
        ))
        .unwrap();
        for row in values["addresses"].as_array().unwrap() {
            let ip = row["address"].as_str().unwrap().parse().unwrap();
            assert_eq!(
                address_allowed(ip, row["local"].as_bool().unwrap()),
                row["allow"].as_bool().unwrap(),
                "{row}"
            );
        }
        for row in values["urls"].as_array().unwrap() {
            assert_eq!(
                destination_url(
                    row["resource"].as_str().unwrap(),
                    row["target"].as_str().unwrap()
                )
                .is_ok(),
                row["allow"].as_bool().unwrap(),
                "{row}"
            );
        }
        let public: std::net::SocketAddr = "93.184.216.34:443".parse().unwrap();
        let private: std::net::SocketAddr = "127.0.0.1:443".parse().unwrap();
        assert_eq!(checked_addresses(&[public], false).unwrap(), public);
        assert!(checked_addresses(&[public, private], false).is_err());
        assert!(checked_addresses(&[], false).is_err());
    }
    #[test]
    fn pinned_endpoint_binding_rotation_removal_and_stale_revision() {
        let tmp = tempfile::tempdir().unwrap();
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let path = tmp.path().join("mcp-servers.json");
        let store = Mock::default();
        let tx = LockedMcp::lock(&path).unwrap();
        let mut doc = Servers {
            servers: vec![server()],
        };
        tx.write(&doc).unwrap();
        let initial = doc.revision().unwrap();
        let out = set_bound(
            &store,
            &tx,
            &mut doc,
            0,
            credential("dummy-first-bearer-123"),
        )
        .unwrap();
        assert_eq!(out["state"], "ready");
        assert!(!doc.servers[0].enabled);
        assert!(exact(&doc, &initial).is_err());
        let first = doc.servers[0].clone();
        assert!(read_bound(&store, &tx, &first).is_ok());
        assert!(!out.to_string().contains("dummy-first"));
        let mut wrong = first.clone();
        wrong.url = Some("https://example.test/other".into());
        assert!(read_bound(&store, &tx, &wrong).is_err());
        wrong = first.clone();
        wrong.id = "other".into();
        assert!(read_bound(&store, &tx, &wrong).is_err());
        let other = tempfile::tempdir().unwrap();
        fs::set_permissions(other.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let other_tx = LockedMcp::lock(&other.path().join("mcp-servers.json")).unwrap();
        assert!(read_bound(&store, &other_tx, &first).is_err());
        drop(other_tx);
        let revision = doc.revision().unwrap();
        drop(tx);
        let mut edit = doc.clone();
        edit.servers[0].url = Some("https://example.test/other".into());
        assert!(edit.save_checked(&path, Some(&revision), &[]).is_err());
        assert!(
            Servers::default()
                .save_checked(&path, Some(&revision), std::slice::from_ref(&first.id))
                .is_err()
        );
        let tx = LockedMcp::lock(&path).unwrap();
        let old = first.bearer_ref.clone();
        set_bound(
            &store,
            &tx,
            &mut doc,
            0,
            credential("dummy-second-bearer-456"),
        )
        .unwrap();
        assert_ne!(doc.servers[0].bearer_ref, old);
        assert!(read_bound(&store, &tx, &first).is_err());
        assert_eq!(store.data.lock().unwrap().len(), 1);
        assert!(!tx.load().unwrap().servers[0].enabled);
        remove_bound(&store, &tx, &mut doc, 0).unwrap();
        assert!(doc.servers[0].bearer_ref.is_none());
        assert!(store.data.lock().unwrap().is_empty());
    }
    #[test]
    fn inactive_cleanup_uses_pinned_directory_and_survives_replacement() {
        let root = tempfile::tempdir().unwrap();
        let storage = root.path().join("storage");
        fs::create_dir(&storage).unwrap();
        fs::set_permissions(&storage, fs::Permissions::from_mode(0o700)).unwrap();
        let path = storage.join("mcp-servers.json");
        let store = Mock::default();
        let tx = LockedMcp::lock(&path).unwrap();
        let mut doc = Servers {
            servers: vec![server()],
        };
        tx.write(&doc).unwrap();
        set_bound(
            &store,
            &tx,
            &mut doc,
            0,
            credential("fixture-active-123456"),
        )
        .unwrap();
        let active = valid_ref(&tx, &doc.servers[0]).unwrap();
        let orphan = new_ref(&tx, &doc.servers[0]).unwrap();
        track(&tx, &doc.servers[0], &[&active, &orphan]).unwrap();
        store
            .write(
                &orphan,
                &credential("fixture-orphan-123456").packed().unwrap(),
            )
            .unwrap();
        assert_eq!(cleanup_count(&tx, &doc).unwrap(), 1);
        fs::rename(&storage, root.path().join("original")).unwrap();
        fs::create_dir(&storage).unwrap();
        fs::set_permissions(&storage, fs::Permissions::from_mode(0o700)).unwrap();
        let replacement = LockedMcp::lock(&path).unwrap();
        assert!(read_bound(&store, &replacement, &doc.servers[0]).is_err());
        assert!(!cleanup(&store, &tx, &doc, None).unwrap());
        assert!(store.read(&orphan).unwrap().is_none());
        assert!(store.read(&active).unwrap().is_some());
        assert!(replacement.load().unwrap().servers.is_empty());
        store.fail_delete.store(true, Ordering::SeqCst);
        let out = remove_bound(&store, &tx, &mut doc, 0).unwrap();
        assert_eq!(out["cleanup_pending"], true);
        assert!(doc.servers[0].bearer_ref.is_none());
        assert_eq!(cleanup_count(&tx, &doc).unwrap(), 1);
        store.fail_delete.store(false, Ordering::SeqCst);
        assert!(!cleanup(&store, &tx, &doc, None).unwrap());
        assert!(store.read(&active).unwrap().is_none());
        assert!(replacement.load().unwrap().servers.is_empty());
    }
    #[test]
    fn oauth_wrong_audience_expiry_and_legacy_fail_closed() {
        let mut c = credential("dummy-oauth-token-123456");
        c.kind = "oauth".into();
        c.issuer = Some("https://issuer.test".into());
        c.client_id = Some("registered-client".into());
        c.expires_at = Some(now() + 60);
        c.revocation_endpoint = Some("https://issuer.test/revoke".into());
        assert!(c.validate(&server()).is_ok());
        c.expires_at = Some(now());
        assert!(c.expired());
        c.expires_at = Some(now() + 60);
        c.revocation_endpoint = Some("https://attacker.test/revoke".into());
        assert!(c.validate(&server()).is_err());
        c.revocation_endpoint = None;
        c.access_token = format!(
            "e30.{}.signature",
            URL_SAFE_NO_PAD
                .encode(br#"{"aud":"https://wrong.test/mcp","iss":"https://issuer.test"}"#)
        );
        assert!(c.validate(&server()).is_err());
        let tmp = tempfile::tempdir().unwrap();
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let tx = LockedMcp::lock(&tmp.path().join("mcp-servers.json")).unwrap();
        let mut s = server();
        s.bearer_ref = Some("mcp-legacy".into());
        assert!(valid_ref(&tx, &s).is_err());
    }
}
