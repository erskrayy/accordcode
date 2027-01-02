//! Only this layer may turn a protected, account-scoped grant into a short
//! bearer lease. No refresh token is returned through a transport or IPC API.
use crate::siwc::{Credentials, PendingSiwc, Registration, Siwc};
use accordcode_connections::{CatalogSnapshot, ConnectionLease, FileConnectionStore};
use accordcode_domain::{
    AccordError, Auth, ConnectionId, ConnectionProfile, ConnectionStore, ModelCache, Result,
    SecretStore, SecretValue,
};
use base64::prelude::{BASE64_URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use std::{fs::File, sync::Arc};
use tokio::sync::watch;
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize)]
#[serde(tag = "state", content = "value", deny_unknown_fields)]
enum Record {
    Registered(Registration),
    Authorized(Credentials),
}
impl Record {
    fn pack(&self) -> Result<SecretValue> {
        let bytes = Zeroizing::new(
            serde_json::to_vec(self).map_err(|_| bad("Cannot encode protected registration"))?,
        );
        SecretValue::from_bytes(BASE64_URL_SAFE_NO_PAD.encode(bytes.as_slice()).into_bytes())
    }
    fn unpack(blob: &SecretValue) -> Result<Self> {
        let b = Zeroizing::new(
            BASE64_URL_SAFE_NO_PAD
                .decode(blob.expose())
                .map_err(|_| bad("Invalid protected registration"))?,
        );
        let rec: Self =
            serde_json::from_slice(&b).map_err(|_| bad("Invalid protected registration"))?;
        if let Self::Authorized(c) = &rec {
            c.validate()?;
        }
        Ok(rec)
    }
    fn registration(&self) -> &Registration {
        match self {
            Self::Registered(r) => r,
            Self::Authorized(c) => &c.registration,
        }
    }
}
fn bad(msg: &'static str) -> AccordError {
    AccordError::invalid(msg)
}
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| bad("ChatGPT connection operation interrupted"))?
}
async fn locked<S: SecretStore + 'static>(
    s: &Arc<FileConnectionStore<S>>,
    id: &ConnectionId,
) -> Result<File> {
    let s = s.clone();
    let id = id.clone();
    blocking(move || s.plan_lock(&id)).await
}
async fn read<S: SecretStore + 'static>(
    s: &Arc<FileConnectionStore<S>>,
    id: &ConnectionId,
) -> Result<(ConnectionProfile, Record)> {
    let s = s.clone();
    let id = id.clone();
    blocking(move || {
        let (p, b) = s.plan_record(&id)?;
        Ok((p, Record::unpack(&b)?))
    })
    .await
}
pub fn kind(a: &Auth) -> &'static str {
    if matches!(a, Auth::ChatGptPlan(_)) {
        "chatgpt_plan"
    } else {
        "api_key"
    }
}
pub fn signed_in(a: &Auth) -> bool {
    matches!(a,Auth::ChatGptPlan(r) if r.as_str().starts_with("siwc-in-"))
}
pub async fn acquire<S: SecretStore + 'static>(
    s: &Arc<FileConnectionStore<S>>,
    id: &ConnectionId,
) -> Result<ConnectionLease<S>> {
    begin_discovery(s, id).await.map(|p| p.0)
}
pub async fn acquire_checked<S: SecretStore + 'static>(
    s: &Arc<FileConnectionStore<S>>,
    id: &ConnectionId,
    cancel: accordcode_domain::Cancellation,
    deadline: tokio::time::Instant,
) -> Result<ConnectionLease<S>> {
    discover(s, id, Some((cancel, deadline))).await.map(|p| p.0)
}
fn authorized(
    check: &Option<(accordcode_domain::Cancellation, tokio::time::Instant)>,
) -> Result<()> {
    if let Some((c, d)) = check {
        c.check()?;
        if tokio::time::Instant::now() >= *d {
            return Err(bad("Connection request timed out"));
        }
    }
    Ok(())
}
pub async fn begin_discovery<S: SecretStore + 'static>(
    s: &Arc<FileConnectionStore<S>>,
    id: &ConnectionId,
) -> Result<(ConnectionLease<S>, CatalogSnapshot)> {
    discover(s, id, None).await
}
async fn discover<S: SecretStore + 'static>(
    s: &Arc<FileConnectionStore<S>>,
    id: &ConnectionId,
    check: Option<(accordcode_domain::Cancellation, tokio::time::Instant)>,
) -> Result<(ConnectionLease<S>, CatalogSnapshot)> {
    let s0 = s.clone();
    let i = id.clone();
    let gate = check.clone();
    if let Some(api) = blocking(move || {
        authorized(&gate)?;
        if s0
            .get(&i)?
            .is_some_and(|p| matches!(p.auth, Auth::ChatGptPlan(_)))
        {
            Ok(None)
        } else {
            s0.begin_discovery(&i).map(Some)
        }
    })
    .await?
    {
        return Ok(api);
    }
    let guard = locked(s, id).await?;
    authorized(&check)?;
    let (p, r) = read(s, id).await?;
    authorized(&check)?;
    let Record::Authorized(mut c) = r else {
        return Err(bad("Sign in to this ChatGPT account first"));
    };
    if c.needs_refresh() {
        // Once the rotating refresh grant is sent, persist its result even if the
        // caller cancels an inference turn. Never continue to the inference itself.
        let s0 = s.clone();
        let old = p.clone();
        let task = tokio::spawn(async move {
            let _hold = guard;
            c = Siwc::new()?.refresh(&c).await?;
            let rec = Record::Authorized(c);
            let blob = rec.pack()?;
            blocking(move || s0.refresh_plan_record(&old, &blob)).await?;
            let Record::Authorized(fresh) = rec else {
                unreachable!()
            };
            Ok::<_, AccordError>((fresh, _hold))
        });
        let (fresh, _hold) = task
            .await
            .map_err(|_| bad("ChatGPT refresh interrupted"))??;
        authorized(&check)?;
        let bearer = SecretValue::from_bytes(fresh.access_token.as_bytes().to_vec())?;
        let s = s.clone();
        return blocking(move || s.plan_discovery_lease(&p, bearer)).await;
    }
    let bearer = SecretValue::from_bytes(c.access_token.as_bytes().to_vec())?;
    let s = s.clone();
    blocking(move || s.plan_discovery_lease(&p, bearer)).await
}
pub struct Signin {
    id: Option<ConnectionId>,
    expected: Option<Auth>,
    pending: PendingSiwc,
}
pub async fn start<S: SecretStore + 'static>(
    s: &Arc<FileConnectionStore<S>>,
    id: Option<ConnectionId>,
) -> Result<(String, Signin)> {
    let (id, old, existing) = if let Some(id) = id {
        let (p, record) = read(s, &id).await?;
        (Some(id), Some(p.auth), Some(record.registration().clone()))
    } else {
        (None, None, None)
    };
    let s0 = s.clone();
    let host = blocking(move || s0.plan_host_id(&Siwc::new_host_id()?)).await?;
    let (url, pending) = Siwc::new()?.begin(&host, existing.as_ref()).await?;
    Ok((
        url.url,
        Signin {
            id,
            expected: old,
            pending,
        },
    ))
}

fn label(id: &ConnectionId, r: &Registration) -> String {
    let identity = r
        .email
        .as_deref()
        .filter(|s| s.len() <= 254 && s.chars().all(|c| c.is_ascii_graphic()))
        .unwrap_or("Account");
    format!(
        "ChatGPT · {identity} · {}",
        &id.as_str()[..id.as_str().len().min(8)]
    )
}
async fn save<S: SecretStore + 'static>(
    s: &Arc<FileConnectionStore<S>>,
    id: &ConnectionId,
    old: Option<Auth>,
    rec: &Record,
    models: Vec<String>,
) -> Result<ConnectionProfile> {
    let name = label(id, rec.registration());
    let blob = rec.pack()?;
    let connected = matches!(rec, Record::Authorized(_));
    let s = s.clone();
    let id = id.clone();
    blocking(move || s.set_plan_record(&id, old.as_ref(), name, models, connected, &blob)).await
}
pub struct Completed {
    pub id: ConnectionId,
    pub catalog_ready: bool,
}
pub async fn finish<S: SecretStore + 'static>(
    s: &Arc<FileConnectionStore<S>>,
    attempt: Signin,
    mut cancel: watch::Receiver<bool>,
) -> Result<Completed> {
    if *cancel.borrow() {
        return Err(bad("Sign-in cancelled"));
    }
    let grant = tokio::select! {biased; _=cancel.changed()=>return Err(bad("Sign-in cancelled")),g=attempt.pending.callback()=>g?};
    // A provider-issued registration maps to one lock and one entry, even
    // when an initial callback duplicates an existing client ID. Email is
    // never an account key (two workspaces can deliberately share one).
    let id = match attempt.id {
        Some(id) => id,
        None => {
            let digest = aws_lc_rs::digest::digest(
                &aws_lc_rs::digest::SHA256,
                grant.registration.client_id.as_bytes(),
            );
            digest.as_ref()[..16]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
                .try_into()?
        }
    };
    let _guard = locked(s, &id).await?;
    let s0 = s.clone();
    let i = id.clone();
    let actual = blocking(move || s0.get(&i)).await?.map(|p| p.auth);
    if actual != attempt.expected || *cancel.borrow() {
        return Err(bad("Registration changed or sign-in was cancelled"));
    }
    let mut expected = attempt.expected;
    // The issued dynamic client ID survives an exchange error, without
    // touching any previously active account or selecting an unchecked profile.
    if expected.is_none() {
        let pending = Record::Registered(grant.registration.clone());
        expected = Some(save(s, &id, None, &pending, vec![]).await?.auth);
    }
    let client = Siwc::new()?;
    let cred = client.exchange(grant).await?;
    if *cancel.borrow() {
        let _ = client.revoke(&cred).await;
        return Err(bad("Sign-in cancelled"));
    }
    // Browser consent does not imply a non-empty model entitlement. Persist
    // the validated credential even if the catalog is temporarily unavailable.
    let catalog = crate::probe::fetch_plan_catalog(&cred.access_token).await;
    if *cancel.borrow() {
        let _ = client.revoke(&cred).await;
        return Err(bad("Sign-in cancelled"));
    }
    let models = catalog
        .as_ref()
        .map(|(f, _)| f.models.iter().map(|m| m.id.clone()).collect())
        .unwrap_or_default();
    let record = Record::Authorized(cred);
    let p = match save(s, &id, expected, &record, models).await {
        Ok(p) => p,
        Err(e) => {
            // A directory fsync / cleanup failure can occur *after* replacement.
            // Never revoke a successfully committed, re-read matching session.
            let committed = match read(s, &id).await {
                Ok((_, Record::Authorized(stored))) => {
                    matches!(&record,Record::Authorized(c) if c.access_token==stored.access_token && c.refresh_token==stored.refresh_token && c.registration==stored.registration)
                }
                _ => false,
            };
            if !committed && let Record::Authorized(c) = &record {
                let _ = client.revoke(c).await;
            }
            return Err(e);
        }
    };
    let catalog_ready = if let Ok((fetch, meta)) = catalog {
        let s = s.clone();
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        blocking(move || {
            s.save_catalog(
                &p,
                ModelCache {
                    models: fetch.models,
                    fetched_at: time,
                },
                meta,
            )
        })
        .await
        .is_ok()
    } else {
        false
    };
    Ok(Completed { id, catalog_ready })
}

pub async fn signout<S: SecretStore + 'static>(
    s: &Arc<FileConnectionStore<S>>,
    id: &ConnectionId,
) -> Result<bool> {
    let guard = locked(s, id).await?;
    let (p, r) = read(s, id).await?;
    let Record::Authorized(c) = r else {
        return Err(bad("This registration is already signed out"));
    };
    let store = s.clone();
    let i = id.clone();
    blocking(move || store.ensure_plan_idle(&i)).await?;
    let store = s.clone();
    let i = id.clone();
    // Complete revocation even when the native dialog closes. The lock prevents
    // new requests until revocation is attempted and the keyring is cleared.
    tokio::spawn(async move {
        let _hold = guard;
        let rec = Record::Registered(c.registration.clone());
        let confirmed = match Siwc::new() {
            Ok(client) => client.revoke(&c).await.is_ok(),
            Err(_) => false,
        };
        save(&store, &i, Some(p.auth), &rec, vec![]).await?;
        Ok::<bool, AccordError>(confirmed)
    })
    .await
    .map_err(|_| bad("ChatGPT sign-out interrupted"))?
}
