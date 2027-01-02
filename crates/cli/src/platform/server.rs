use std::{
    convert::Infallible,
    fs,
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

use accordcode_domain::{
    AccordError, ApiProtocol, ConnectionId, ConnectionStore, ErrorKind, Result, SecretValue,
};
use hyper::{
    Request, Response, StatusCode,
    body::{Body, Bytes, Frame, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    sync::{Notify, mpsc, watch},
};

use super::{
    runner::{
        API_VERSION, EventHub, Platform, PromptOptions, Role, RunMode, SERVER_NAME, random_hex,
    },
    web,
};
use crate::{
    agent::PermissionReply,
    session::{unix_seconds, validate_id},
    terminal::clean_text,
    tools::ToolAccess,
};

const MAX_BODY_BYTES: usize = 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_TASK_LOG_BYTES: usize = 256 * 1024;
const PAIRING_TTL_SECONDS: u64 = 600;

type BoxBody = http_body_util::combinators::BoxBody<Bytes, Infallible>;
type Resp = Response<BoxBody>;

pub struct ServerOptions {
    pub execution_only: bool,
    pub storage: PathBuf,
    pub cwd: PathBuf,
    pub host: IpAddr,
    pub port: u16,
    pub token: Option<String>,
    pub access: ToolAccess,
}

#[derive(Clone, Serialize, Deserialize)]
struct Device {
    id: String,
    name: String,
    token_hash: String,
    status: String,
    file_access: bool,
    created_at: u64,
    #[serde(default)]
    approved_at: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Pairing {
    code_hash: String,
    expires_at: u64,
    #[serde(default)]
    used: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct DeviceDocument {
    #[serde(default)]
    devices: Vec<Device>,
    #[serde(default)]
    pairings: Vec<Pairing>,
}

struct PendingProviderOAuth {
    id: String,
    expires: Instant,
    pending: accordcode_gateway::PendingHeadlessOpenRouterOAuth,
    name: String,
    models: Vec<String>,
}

include!("plan_oauth.rs");
#[path = "settings_import.rs"]
mod settings_import;

struct AppState {
    execution_only: bool,
    execution: super::execution::Broker,
    mcp_tests: std::sync::Mutex<std::collections::HashMap<String, accordcode_domain::Cancellation>>,
    plan_pending: tokio::sync::Mutex<Option<PlanFlow>>,
    oauth_local: bool,
    oauth_pending: tokio::sync::Mutex<Option<PendingProviderOAuth>>,
    harnesses: super::harness::Harnesses,
    platform: Arc<Platform>,
    admin_token_hash: [u8; 32],
    devices_path: PathBuf,
    max_body: usize,
    shutdown: watch::Sender<bool>,
    active_requests: Arc<AtomicUsize>,
    drained: Arc<Notify>,
}

#[derive(Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct DesktopPreferences {
    theme: String,
    font_size: u8,
    default_mode: String,
    transcript: String,
    show_environment: bool,
    language: String,
    send_enter: bool,
    transcript_width: String,
    interface_font: String,
    code_font: String,
    code_font_size: u8,
    reduced_motion: bool,
    winter_decorations: bool,
    high_contrast: bool,
    scroll_on_send: bool,
    agent_notifications: bool,
    notification_sound: bool,
    notification_volume: u8,
}

impl Default for DesktopPreferences {
    fn default() -> Self {
        Self {
            theme: "dark".into(),
            font_size: 14,
            default_mode: "write".into(),
            transcript: "normal".into(),
            show_environment: true,
            language: "en".into(),
            send_enter: true,
            transcript_width: "normal".into(),
            interface_font: "system".into(),
            code_font: "system".into(),
            code_font_size: 13,
            reduced_motion: false,
            winter_decorations: true,
            high_contrast: false,
            scroll_on_send: true,
            agent_notifications: false,
            notification_sound: false,
            notification_volume: 70,
        }
    }
}

impl DesktopPreferences {
    fn parse(value: Value) -> std::result::Result<Self, Resp> {
        let invalid = || bad_request("Invalid desktop preferences");
        if !value.is_object() {
            return Err(invalid());
        }
        let prefs: Self = serde_json::from_value(value).map_err(|_| invalid())?;
        if matches!(
            prefs.theme.as_str(),
            "system" | "dark" | "dim" | "light" | "glass" | "midnight" | "oled"
        ) && (13..=19).contains(&prefs.font_size)
            && matches!(prefs.default_mode.as_str(), "write" | "plan")
            && matches!(prefs.transcript.as_str(), "normal" | "focus" | "verbose")
            && matches!(prefs.language.as_str(), "en" | "ru")
            && matches!(
                prefs.transcript_width.as_str(),
                "narrow" | "normal" | "wide"
            )
            && matches!(prefs.interface_font.as_str(), "system" | "sans" | "serif")
            && matches!(
                prefs.code_font.as_str(),
                "system" | "jetbrains" | "monospace"
            )
            && (11..=20).contains(&prefs.code_font_size)
            && prefs.notification_volume <= 100
        {
            Ok(prefs)
        } else {
            Err(invalid())
        }
    }

    // Stored presentation preferences may come from an older/newer desktop
    // build. An unknown field or invalid value must not disable Settings.
    // Keep strict validation for API updates and imported external data.
    fn recover(bytes: &[u8]) -> (Self, bool) {
        let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
            return (Self::default(), true);
        };
        if let Ok(prefs) = Self::parse(value.clone()) {
            return (prefs, false);
        }
        let Some(fields) = value.as_object() else {
            return (Self::default(), true);
        };
        let mut valid = serde_json::Map::new();
        for (key, value) in fields {
            let single = Value::Object([(key.clone(), value.clone())].into_iter().collect());
            if Self::parse(single).is_ok() {
                valid.insert(key.clone(), value.clone());
            }
        }
        // Every accepted field was checked with the same parser. Keep the
        // final validation as a guard if preferences later become dependent.
        (Self::parse(Value::Object(valid)).unwrap_or_default(), true)
    }

    fn read(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        use std::os::unix::fs::OpenOptionsExt;
        // Preferences are a local regular file, never a symlink or FIFO.
        let file = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::other(
                "Desktop preferences must be a regular file",
            ));
        }
        let mut bytes = Vec::new();
        file.take(32 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 32 * 1024 {
            return Err(std::io::Error::other("Desktop preferences exceed limit"));
        }
        Ok(Some(bytes))
    }
}

impl AppState {
    fn desktop_preferences(&self, update: Option<Value>) -> std::result::Result<Resp, Resp> {
        let platform = &self.platform;
        let path = platform.storage.join("desktop-preferences.json");
        let failure = || {
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage",
                "Cannot read or save desktop preferences",
            )
        };
        let trusted = platform
            .load_config()
            .map_err(accord_error)?
            .is_directory_trusted(&platform.cwd);
        let saved = DesktopPreferences::read(&path).map_err(|_| failure())?;
        let (preferences, recovered) = if let Some(value) = update {
            let prefs = DesktopPreferences::parse(value)?;
            let mut tmp =
                tempfile::NamedTempFile::new_in(&platform.storage).map_err(|_| failure())?;
            serde_json::to_writer(&mut tmp, &prefs).map_err(|_| failure())?;
            tmp.as_file().sync_all().map_err(|_| failure())?;
            // Never mutate preferences on GET. If the user saves recovered
            // settings, retain the original verbatim in a private backup.
            if let Some(bytes) = saved
                .as_ref()
                .filter(|bytes| DesktopPreferences::recover(bytes).1)
            {
                let mut backup = tempfile::Builder::new()
                    .prefix("desktop-preferences-recovery-")
                    .suffix(".json")
                    .tempfile_in(&platform.storage)
                    .map_err(|_| failure())?;
                backup.write_all(bytes).map_err(|_| failure())?;
                backup.as_file().sync_all().map_err(|_| failure())?;
                backup.keep().map_err(|_| failure())?;
            }
            tmp.persist(&path).map_err(|_| failure())?;
            (prefs, false)
        } else {
            saved
                .as_deref()
                .map(DesktopPreferences::recover)
                .unwrap_or_default()
        };
        let sandbox = match platform.config.access.sandbox {
            Some(crate::tools::Sandbox::ReadOnly) => "read-only",
            Some(crate::tools::Sandbox::WorkspaceWrite) => "workspace-write",
            None => "none",
        };
        Ok(json_response(
            StatusCode::OK,
            json!({
                "preferences": preferences, "preferences_recovered": recovered, "workspace": platform.cwd, "trusted": trusted,
                "sandbox": sandbox, "full_access": platform.config.access.full_access, "local_desktop_auto": platform.config.access.desktop_environment && !platform.config.access.no_network && !platform.config.access.read_only(), "version": env!("CARGO_PKG_VERSION"), "username": std::env::var("USER").unwrap_or_else(|_| "Local".into())
            }),
        ))
    }

    // Every request reloads the workspace registry while holding a per-workspace
    // file lock, so a second server instance cannot resurrect stale approvals.
    fn devices(&self, write: bool) -> Result<(fs::File, DeviceDocument)> {
        let busy = || AccordError::invalid("Device registry is busy. Refresh and retry.");
        let failure = || AccordError::invalid("Cannot read device registry");
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(self.devices_path.with_extension("lock"))
            .map_err(|_| failure())?;
        if !lock.metadata().is_ok_and(|m| m.is_file() && m.nlink() == 1) {
            return Err(failure());
        }
        if write {
            lock.try_lock().map_err(|_| busy())?;
        } else {
            lock.try_lock_shared().map_err(|_| busy())?;
        }
        let file = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(&self.devices_path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok((lock, DeviceDocument::default()));
            }
            Err(_) => return Err(failure()),
        };
        if !file.metadata().is_ok_and(|m| m.is_file() && m.nlink() == 1) {
            return Err(failure());
        }
        let mut bytes = Vec::new();
        file.take(8 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| failure())?;
        if bytes.len() > 8 * 1024 * 1024 {
            return Err(failure());
        }
        let document = serde_json::from_slice(&bytes).map_err(|_| failure())?;
        Ok((lock, document))
    }

    // Caller must retain the registry lock for the entire read/modify/write.
    fn save_devices(&self, document: &DeviceDocument) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(document)
            .map_err(|_| AccordError::invalid("Cannot serialize device registry"))?;
        let failure = || AccordError::invalid("Cannot commit device registry");
        let mut file =
            tempfile::NamedTempFile::new_in(&self.platform.storage).map_err(|_| failure())?;
        file.write_all(&bytes)
            .and_then(|()| file.as_file().sync_all())
            .map_err(|_| failure())?;
        file.persist(&self.devices_path).map_err(|_| failure())?;
        fs::File::open(&self.platform.storage)
            .and_then(|directory| directory.sync_all())
            .map_err(|_| failure())?;
        Ok(())
    }

    fn device_still_approved(&self, id: &str) -> bool {
        self.devices(false).is_ok_and(|(_lock, document)| {
            document
                .devices
                .iter()
                .any(|device| device.id == id && device.status == "approved")
        })
    }
}

use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

struct ChannelBody {
    rx: mpsc::Receiver<std::result::Result<Frame<Bytes>, Infallible>>,
}

impl Body for ChannelBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Self::Data>, Self::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(frame)) => Poll::Ready(Some(frame)),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

fn boxed_full(body: impl Into<Bytes>) -> BoxBody {
    use http_body_util::BodyExt;
    http_body_util::Full::new(body.into())
        .map_err(|never: Infallible| match never {})
        .boxed()
}

fn json_response(status: StatusCode, value: Value) -> Resp {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(status)
        .header("content-type", "application/json; charset=utf-8")
        .header("cache-control", "no-store")
        .header("x-content-type-options", "nosniff")
        .body(boxed_full(body))
        .unwrap()
}

fn text_response(status: StatusCode, content_type: &str, body: &'static str) -> Resp {
    Response::builder()
        .status(status)
        .header("content-type", content_type)
        .header("cache-control", "no-cache")
        .header("x-content-type-options", "nosniff")
        .header(
            "content-security-policy",
            "default-src 'self'; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; img-src 'self' data:",
        )
        .body(boxed_full(body.as_bytes().to_vec()))
        .unwrap()
}

fn status_for(kind: &ErrorKind) -> StatusCode {
    match kind {
        ErrorKind::InvalidInput => StatusCode::BAD_REQUEST,
        ErrorKind::NotFound => StatusCode::NOT_FOUND,
        ErrorKind::Unsupported => StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ErrorKind::Cancelled => StatusCode::CONFLICT,
        ErrorKind::Transport => StatusCode::BAD_GATEWAY,
        ErrorKind::Storage => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn error_response(status: StatusCode, kind: &str, message: &str) -> Resp {
    json_response(
        status,
        json!({"error": {"kind": kind, "message": clean_text(message)}}),
    )
}

fn accord_error(error: AccordError) -> Resp {
    let status = status_for(&error.kind);
    let kind = serde_json::to_value(&error.kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "error".to_owned());
    error_response(status, &kind, &error.message)
}

fn harness_error(error: super::harness::HarnessError) -> Resp {
    use super::harness::HarnessError::*;
    match error {
        Unavailable => error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            "Optional harness manager is unavailable in this workspace",
        ),
        Invalid => bad_request("Invalid harness request"),
        Busy => error_response(
            StatusCode::CONFLICT,
            "busy",
            "A harness operation is already active or its input queue is full",
        ),
        Missing => error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            "Unknown or closed harness operation",
        ),
        Failed => error_response(
            StatusCode::BAD_GATEWAY,
            "harness_error",
            "The guest harness operation failed",
        ),
    }
}

fn bad_request(message: &str) -> Resp {
    error_response(StatusCode::BAD_REQUEST, "invalid_input", message)
}

fn unauthorized() -> Resp {
    error_response(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "Missing or invalid bearer token",
    )
}

fn forbidden(message: &str) -> Resp {
    error_response(StatusCode::FORBIDDEN, "forbidden", message)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hash_token(token: &str) -> [u8; 32] {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, token.as_bytes());
    let mut output = [0u8; 32];
    output.copy_from_slice(digest.as_ref());
    output
}

fn hash_token_hex(token: &str) -> String {
    hex(&hash_token(token))
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

enum Caller {
    Admin,
    Device(Role),
    PendingDevice(String),
}

fn authorize(headers: &hyper::HeaderMap, state: &AppState) -> std::result::Result<Caller, Resp> {
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .ok_or_else(unauthorized)?;
    let digest = hash_token(token);
    if constant_time_eq(&digest, &state.admin_token_hash) {
        return Ok(Caller::Admin);
    }
    if state.platform.config.access.full_access {
        // Reject before reading the paired registry: no paired token can see or
        // approve the owner's full-access run.
        return Err(unauthorized());
    }
    let (_lock, document) = state.devices(false).map_err(accord_error)?;
    let token_hex = hex(&digest);
    if let Some(device) = document
        .devices
        .iter()
        .find(|device| constant_time_eq(device.token_hash.as_bytes(), token_hex.as_bytes()))
    {
        if device.status != "approved" {
            return Ok(Caller::PendingDevice(device.id.clone()));
        }
        return Ok(Caller::Device(Role::Device {
            id: device.id.clone(),
            name: device.name.clone(),
            file_access: device.file_access,
        }));
    }
    Err(unauthorized())
}

impl Caller {
    fn role(&self) -> std::result::Result<Role, Resp> {
        match self {
            Caller::Admin => Ok(Role::Admin),
            Caller::Device(role) => Ok(role.clone()),
            Caller::PendingDevice(_) => Err(forbidden("Device authorization is pending approval")),
        }
    }

    fn require_admin(&self) -> std::result::Result<(), Resp> {
        match self {
            Caller::Admin => Ok(()),
            Caller::Device(_) => Err(forbidden("Administrator token required")),
            Caller::PendingDevice(_) => Err(forbidden("Device authorization is pending approval")),
        }
    }
}

struct NewConnection {
    name: String,
    base_url: String,
    protocol: ApiProtocol,
    model_ids: Vec<String>,
    key: Option<SecretValue>,
}

fn parse_connection(mut value: Value, editing: bool) -> std::result::Result<NewConnection, Resp> {
    let fields = value
        .as_object_mut()
        .ok_or_else(|| bad_request("Expected connection fields"))?;
    if !(fields.len() == 5 || (editing && fields.len() == 4))
        || fields.keys().any(|name| {
            !matches!(
                name.as_str(),
                "name" | "base_url" | "protocol" | "model_ids" | "api_key"
            )
        })
    {
        return Err(bad_request(
            "Expected name, base_url, protocol, model_ids and api_key",
        ));
    }
    // Take ownership directly, avoiding an additional copy of the secret.
    let secret = match fields.remove("api_key") {
        Some(Value::String(key)) if editing && key.is_empty() => None,
        Some(Value::String(key)) => Some(
            SecretValue::from_bytes(key.into_bytes())
                .map_err(|_| bad_request("API key must not be empty"))?,
        ),
        None if editing => None,
        _ => return Err(bad_request("Expected API key string")),
    };
    if secret.as_ref().is_some_and(|key| {
        key.expose().len() > 4096 || key.expose().iter().any(|b| !b.is_ascii_graphic())
    }) {
        return Err(bad_request(
            "Invalid API key format (printable ASCII without spaces)",
        ));
    }
    let string = |key: &str, limit: usize| -> std::result::Result<String, Resp> {
        let value = fields
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|x| !x.is_empty() && x.len() <= limit && !x.chars().any(char::is_control))
            .ok_or_else(|| bad_request("Invalid connection name or endpoint"))?;
        Ok(value.to_owned())
    };
    let name = string("name", 120)?;
    let base_url = string("base_url", 2048)?;
    let protocol = serde_json::from_value::<ApiProtocol>(
        fields
            .remove("protocol")
            .ok_or_else(|| bad_request("Missing protocol"))?,
    )
    .map_err(|_| bad_request("Unsupported connection protocol"))?;
    let model_ids = fields
        .get("model_ids")
        .and_then(Value::as_array)
        .filter(|models| !models.is_empty() && models.len() <= 32)
        .ok_or_else(|| bad_request("Provide 1–32 model IDs"))?
        .iter()
        .map(|model| {
            model
                .as_str()
                .map(str::trim)
                .filter(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
                .map(str::to_owned)
                .ok_or_else(|| bad_request("Invalid model ID"))
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(NewConnection {
        name,
        base_url,
        protocol,
        model_ids,
        key: secret,
    })
}

/// A preview is an explicit native/local operation, not a way for a page
/// or remote agent to cause an authenticated request to an arbitrary host.
fn parse_discovery(
    mut value: Value,
) -> std::result::Result<(NewConnection, Option<ConnectionId>), Resp> {
    let fields = value
        .as_object_mut()
        .ok_or_else(|| bad_request("Expected discovery fields"))?;
    if fields.keys().any(|k| {
        !matches!(
            k.as_str(),
            "name" | "base_url" | "protocol" | "api_key" | "profile_id"
        )
    }) {
        return Err(bad_request("Unexpected discovery fields"));
    }
    let id = match fields.remove("profile_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(connection_id(&id)?),
        _ => return Err(bad_request("Invalid profile ID")),
    };
    fields.insert("model_ids".into(), json!(["preview"]));
    Ok((parse_connection(value, true)?, id))
}

fn discovery_result(code: &'static str) -> Value {
    json!({"ok":false,"code":code})
}

fn clean_discovery_label(value: &str, secret: &SecretValue) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= 256
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        && !std::str::from_utf8(secret.expose())
            .ok()
            .is_some_and(|key| !key.is_empty() && value.contains(key))
}

async fn run_connection_discovery<S: accordcode_domain::SecretStore + 'static>(
    store: Arc<accordcode_connections::FileConnectionStore<S>>,
    input: NewConnection,
    id: Option<ConnectionId>,
) -> Value {
    use accordcode_domain::{Auth, ClientProfile, ConnectionProfile};
    let checked = ConnectionProfile {
        id: "preview".to_owned().try_into().expect("fixed ID"),
        name: input.name.clone(),
        base_url: input.base_url.clone(),
        protocol: input.protocol,
        client_profile: ClientProfile::Default,
        auth: Auth::ApiKey("preview-key".to_owned().try_into().expect("fixed ID")),
        model_ids: input.model_ids.clone(),
        headers: Default::default(),
        model_cache: None,
    };
    if accordcode_connections::validate_profile(&checked).is_err() {
        return discovery_result("invalid_endpoint");
    }
    let snapshot = if let Some(id) = &id {
        let s = store.clone();
        let id = id.clone();
        let old = match tokio::task::spawn_blocking(move || s.get(&id)).await {
            Ok(Ok(Some(old))) if matches!(old.auth, Auth::ApiKey(_)) => old,
            Ok(Ok(_)) => return discovery_result("invalid_profile"),
            _ => return discovery_result("secret_unavailable"),
        };
        Some(old)
    } else {
        None
    };
    let same = snapshot
        .as_ref()
        .is_some_and(|p| p.base_url == input.base_url && p.protocol == input.protocol);
    if input.key.is_none() && !same {
        return discovery_result("key_required");
    }
    let lease = if input.key.is_none() {
        let Some(id) = id else {
            return discovery_result("key_required");
        };
        let s = store.clone();
        match tokio::task::spawn_blocking(move || s.acquire(&id)).await {
            Ok(Ok(l)) if snapshot.as_ref() == Some(l.profile()) => Some(l),
            Ok(Ok(_)) => return discovery_result("profile_changed"),
            _ => return discovery_result("secret_unavailable"),
        }
    } else {
        None
    };
    // Headers and compatibility profile are bound to the reviewed saved
    // endpoint. Never forward old custom headers to another provider or path.
    let profile = if same {
        snapshot.as_ref().expect("same snapshot")
    } else {
        &checked
    };
    let key = match (&input.key, &lease) {
        (Some(k), _) => k,
        (_, Some(l)) => l.secret(),
        _ => return discovery_result("key_required"),
    };
    match accordcode_gateway::fetch_exact_catalog_with_key(
        &checked.base_url,
        checked.protocol,
        profile.client_profile,
        &profile.headers,
        key,
    )
    .await
    {
        Ok((fetch, _)) => {
            let models = fetch
                .models
                .into_iter()
                .filter(|m| clean_discovery_label(&m.id, key))
                .filter(|m| {
                    !profile
                        .headers
                        .values()
                        .any(|v| !v.is_empty() && m.id.contains(v))
                })
                .take(1024)
                .map(|m| {
                    let name = m.display_name.filter(|v| {
                        clean_discovery_label(v, key)
                            && !profile
                                .headers
                                .values()
                                .any(|h| !h.is_empty() && v.contains(h))
                    });
                    json!({"id":m.id,"display_name":name})
                })
                .collect::<Vec<_>>();
            if models.is_empty() {
                discovery_result("empty_catalog")
            } else {
                json!({"ok":true,"models":models})
            }
        }
        Err(e) => discovery_result(discovery_failure_code(&e)),
    }
}

fn connection_id(value: &str) -> std::result::Result<ConnectionId, Resp> {
    ConnectionId::try_from(value.to_owned()).map_err(accord_error)
}

fn discovery_failure_code(error: &AccordError) -> &'static str {
    let message = error.message.as_str();
    if message.starts_with("API key rejected") {
        "unauthorized"
    } else if message.starts_with("/models is not supported") {
        "models_unsupported"
    } else if message.starts_with("Provider endpoint path") {
        "invalid_endpoint"
    } else if message.starts_with("DNS lookup failed") {
        "dns"
    } else if message.starts_with("TLS connection failed") {
        "tls"
    } else if message.starts_with("Service request timed out") {
        "timeout"
    } else if message.starts_with("Service unavailable") {
        "unreachable"
    } else if message.starts_with("Service returned HTTP 429 ") {
        "rate_limited"
    } else if message.starts_with("Model list response contained no models") {
        "empty_catalog"
    } else if message.starts_with("Use an absolute HTTPS URL")
        || message.starts_with("Invalid connection URL")
    {
        "invalid_endpoint"
    } else if error.kind == ErrorKind::Storage {
        "secret_unavailable"
    } else {
        "provider_error"
    }
}

fn edit_connection_profile(
    old: &accordcode_domain::ConnectionProfile,
    input: &NewConnection,
) -> Result<accordcode_domain::ConnectionProfile> {
    if !matches!(&old.auth, accordcode_domain::Auth::ApiKey(_)) {
        return Err(AccordError::invalid(
            "This connection type cannot be edited here",
        ));
    }
    let new_url = url::Url::parse(&input.base_url)
        .map_err(|_| AccordError::invalid("Invalid endpoint URL"))?;
    let old_url = url::Url::parse(&old.base_url)
        .map_err(|_| AccordError::invalid("Existing endpoint is invalid"))?;
    if new_url.origin() != old_url.origin() {
        if input.key.is_none() {
            return Err(AccordError::invalid(
                "Enter a new API key when changing the provider origin",
            ));
        }
        if old.has_custom_headers() {
            return Err(AccordError::invalid(
                "Create a new connection instead of moving custom headers to a different provider",
            ));
        }
    }
    let mut edited = old.clone();
    edited.name = input.name.clone();
    edited.base_url = input.base_url.clone();
    edited.protocol = input.protocol;
    edited.model_ids = input.model_ids.clone();
    if old.protocol != edited.protocol {
        edited.client_profile = accordcode_domain::ClientProfile::Default;
    }
    accordcode_connections::validate_profile(&edited)?;
    Ok(edited)
}

async fn read_json(req: Request<Incoming>, max: usize) -> std::result::Result<Value, Resp> {
    use http_body_util::BodyExt;
    let limited = http_body_util::Limited::new(req.into_body(), max);
    let collected = tokio::time::timeout(REQUEST_TIMEOUT, limited.collect())
        .await
        .map_err(|_| {
            error_response(
                StatusCode::REQUEST_TIMEOUT,
                "timeout",
                "Request body timed out",
            )
        })?
        .map_err(|_| {
            error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "Request body exceeds the limit",
            )
        })?;
    let bytes = collected.to_bytes();
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&bytes).map_err(|_| bad_request("Request body must be valid JSON"))
}

fn query_param(query: Option<&str>, key: &str) -> Option<String> {
    query.and_then(|query| {
        query.split('&').find_map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (name == key).then(|| percent_decode(value))
        })
    })
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let high = (bytes[index + 1] as char).to_digit(16);
            let low = (bytes[index + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                output.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        output.push(if bytes[index] == b'+' {
            b' '
        } else {
            bytes[index]
        });
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn sse_response(
    hub: EventHub,
    since: u64,
    mut shutdown: watch::Receiver<bool>,
    active: Arc<AtomicUsize>,
    drained: Arc<Notify>,
    device: Option<(Arc<AppState>, String)>,
) -> Resp {
    let (tx, rx) = mpsc::channel::<std::result::Result<Frame<Bytes>, Infallible>>(64);
    tokio::spawn(async move {
        struct Guard(Arc<AtomicUsize>, Arc<Notify>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::AcqRel);
                self.1.notify_waiters();
            }
        }
        active.fetch_add(1, Ordering::AcqRel);
        let _guard = Guard(active, drained);
        let mut rx_events = hub.subscribe();
        let notify = hub.notify();
        let mut last = since;
        // WebKitGTK can hold the last SSE chunk until another frame arrives.
        let mut tick = tokio::time::interval(Duration::from_millis(300));
        tick.tick().await;
        let still_approved = || {
            device
                .as_ref()
                .is_none_or(|(state, id)| state.device_still_approved(id))
        };
        loop {
            if !still_approved() {
                return;
            }
            let events = hub.since(last);
            if !events.is_empty() {
                for event in events {
                    if !still_approved() {
                        return;
                    }
                    if event.id <= last {
                        continue;
                    }
                    last = event.id;
                    if device.is_some()
                        && (event.value["vendor_live_only"] == true
                            || event.value["owner_only"] == true)
                    {
                        continue;
                    }
                    let kind = event
                        .value
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("message");
                    let payload = format!(
                        "id: {}\nevent: {}\ndata: {}\n\n",
                        event.id, kind, event.value
                    );
                    if tx
                        .send(Ok(Frame::data(Bytes::from(payload))))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                continue;
            }
            tokio::select! {
                _ = shutdown.changed() => {
                    for event in hub.since(last) {
                        if !still_approved() {
                            return;
                        }
                        if event.id <= last {
                            continue;
                        }
                        last = event.id;
                        if device.is_some() && (event.value["vendor_live_only"] == true || event.value["owner_only"] == true) {
                            continue;
                        }
                        let kind = event
                            .value
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("message");
                        let payload = format!(
                            "id: {}\nevent: {}\ndata: {}\n\n",
                            event.id, kind, event.value
                        );
                        let _ = tx.send(Ok(Frame::data(Bytes::from(payload)))).await;
                    }
                    return;
                }
                _ = tick.tick() => {
                    if !still_approved() { return; }
                    if tx.send(Ok(Frame::data(Bytes::from_static(b": keep-alive\n\n")))).await.is_err() {
                        return;
                    }
                }
                _ = notify.notified() => {}
                received = rx_events.recv() => {
                    match received {
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    }
                }
            }
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream; charset=utf-8")
        .header("cache-control", "no-cache")
        .header("connection", "keep-alive")
        .header("x-accel-buffering", "no")
        .body(BoxBody::new(ChannelBody { rx }))
        .unwrap()
}

async fn handle(
    req: Request<Incoming>,
    state: Arc<AppState>,
) -> std::result::Result<Resp, Infallible> {
    state.active_requests.fetch_add(1, Ordering::AcqRel);
    struct Guard(Arc<AtomicUsize>, Arc<Notify>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::AcqRel);
            self.1.notify_waiters();
        }
    }
    let _guard = Guard(
        Arc::clone(&state.active_requests),
        Arc::clone(&state.drained),
    );
    let response = route(req, state).await.unwrap_or_else(|resp| resp);
    Ok(response)
}

async fn route(req: Request<Incoming>, state: Arc<AppState>) -> std::result::Result<Resp, Resp> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let path = uri.path().to_owned();
    let query = uri.query().map(str::to_owned);
    let headers = req.headers().clone();

    // The execution-only daemon does not expose a duplicated chat/UI.
    if !state.execution_only {
        match (method.as_str(), path.as_str()) {
            ("GET", "/") | ("GET", "/index.html") => {
                return Ok(text_response(
                    StatusCode::OK,
                    "text/html; charset=utf-8",
                    web::INDEX_HTML,
                ));
            }
            ("GET", "/app.js") => {
                return Ok(text_response(
                    StatusCode::OK,
                    "text/javascript; charset=utf-8",
                    web::APP_JS,
                ));
            }
            ("GET", "/styles.css") => {
                return Ok(text_response(
                    StatusCode::OK,
                    "text/css; charset=utf-8",
                    web::STYLES_CSS,
                ));
            }
            _ => {}
        }
    }
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    if state.execution_only
        && !matches!(
            segments.as_slice(),
            ["api", "v1", "execution", ..]
                | ["api", "v1", "health"]
                | ["api", "v1", "version"]
                | ["api", "v1", "openapi.json"]
                | ["api", "v1", "devices", ..]
                | ["api", "v1", "desktop", "workspace"]
                | ["api", "v1", "desktop", "mcp", ..]
                | ["api", "v1", "desktop", "permissions"]
                | ["api", "v1", "harnesses", ..]
        )
    {
        return Err(error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            "Execution-only daemon: route unavailable",
        ));
    }
    if segments.as_slice() == ["api", "v1", "health"] {
        if method != hyper::Method::GET {
            return Err(error_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Use GET",
            ));
        }
        return Ok(json_response(
            StatusCode::OK,
            json!({
                "status": "ok",
                "name": SERVER_NAME,
                "version": env!("CARGO_PKG_VERSION"),
                "api_version": API_VERSION,
                "execution_only":state.execution_only,
                "uptime_seconds": state.platform.uptime_seconds(),
            }),
        ));
    }
    if segments.as_slice() == ["api", "v1", "version"] {
        if method != hyper::Method::GET {
            return Err(error_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Use GET",
            ));
        }
        return Ok(json_response(
            StatusCode::OK,
            json!({
                "name": SERVER_NAME,
                "version": env!("CARGO_PKG_VERSION"),
                "contract_version": accordcode_domain::CONTRACT_VERSION,
                "api_version": API_VERSION,
            }),
        ));
    }
    if segments.as_slice() == ["api", "v1", "openapi.json"] && method == hyper::Method::GET {
        let mut spec = openapi_spec();
        if state.execution_only {
            if let Some(paths) = spec["paths"].as_object_mut() {
                paths.retain(|route, _| {
                    route.starts_with("/execution")
                        || route.starts_with("/devices")
                        || route.starts_with("/harnesses")
                        || route.starts_with("/desktop/mcp")
                        || matches!(
                            route.as_str(),
                            "/health" | "/version" | "/desktop/workspace" | "/desktop/permissions"
                        )
                });
            }
            spec["info"]["description"] =
                json!("Execution-only workspace API: no chat, model or provider endpoints.");
        }
        return Ok(json_response(StatusCode::OK, spec));
    }
    if segments.as_slice() == ["api", "v1", "devices", "pair"] && method == hyper::Method::POST {
        if state.platform.config.access.full_access {
            return Err(forbidden("Pairing is disabled in full-access mode"));
        }
        let body = read_json(req, state.max_body).await?;
        return handle_pair(body, &state);
    }

    let caller = authorize(&headers, &state)?;

    // Devices status poll is available to pending devices too.
    if segments.as_slice() == ["api", "v1", "devices", "me"] && method == hyper::Method::GET {
        return match &caller {
            Caller::Admin => Ok(json_response(
                StatusCode::OK,
                json!({"role": "admin", "status": "approved", "file_access": true}),
            )),
            Caller::PendingDevice(id) => {
                let status = {
                    let (_lock, document) = state.devices(false).map_err(accord_error)?;
                    document
                        .devices
                        .iter()
                        .find(|device| &device.id == id)
                        .map(|device| (device.status.clone(), device.file_access))
                };
                let (status, file_access) = status.unwrap_or_else(|| ("revoked".into(), false));
                Ok(json_response(
                    StatusCode::OK,
                    json!({"device_id": id, "role": "device", "status": status, "file_access": file_access}),
                ))
            }
            Caller::Device(Role::Device {
                id,
                name,
                file_access,
            }) => {
                let status = {
                    let (_lock, document) = state.devices(false).map_err(accord_error)?;
                    document
                        .devices
                        .iter()
                        .find(|device| &device.id == id)
                        .map_or("revoked".to_owned(), |device| device.status.clone())
                };
                Ok(json_response(
                    StatusCode::OK,
                    json!({
                        "device_id": id,
                        "name": name,
                        "role": "device",
                        "status": status,
                        "file_access": file_access,
                    }),
                ))
            }
            _ => Ok(forbidden("Unsupported caller")),
        };
    }

    let role = caller.role()?;
    if let ["api", "v1", "execution", ..] = segments.as_slice() {
        let broker = &state.execution;
        if segments.as_slice() == ["api", "v1", "execution", "capabilities"]
            && method == hyper::Method::GET
        {
            return Ok(json_response(
                StatusCode::OK,
                broker.capabilities(&state.platform, &role),
            ));
        }
        if !super::execution::allowed_owner(&role) {
            return Err(forbidden("Workspace file access consent required"));
        }
        if method != hyper::Method::POST {
            return Err(bad_request("Use POST for execution operations"));
        }
        let reply = match segments.as_slice() {
            ["api", "v1", "execution", "prepare"] => {
                let body = read_json(req, 512 * 1024).await?;
                broker.prepare(&state.platform, &role, body)
            }
            ["api", "v1", "execution", id, "run"] => {
                let body = read_json(req, 1024).await?;
                broker.run(&state.platform, &role, id, body).await
            }
            ["api", "v1", "execution", id, "cancel"] => {
                let body = read_json(req, 1024).await?;
                if body.as_object().is_none_or(|o| !o.is_empty()) {
                    return Err(bad_request("Cancel takes an empty JSON object"));
                }
                broker.cancel(&role, id)
            }
            _ => {
                return Err(error_response(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "Unknown execution route",
                ));
            }
        };
        return reply
            .map(|v| json_response(StatusCode::OK, v))
            .map_err(accord_error);
    }

    // All session-ID routes (including future endpoints) must pass the same
    // scope check before they can read data or obtain an event/run handle.
    if matches!(&role, Role::Device { .. })
        && let ["api", "v1", "sessions", id, ..] = segments.as_slice()
    {
        check_id(id)?;
        let is_own_session = state
            .platform
            .sessions
            .load(id)
            .is_ok_and(|(_, session)| Path::new(&session.cwd) == state.platform.cwd);
        if !is_own_session {
            return Err(error_response(
                StatusCode::NOT_FOUND,
                "not_found",
                "Unknown session",
            ));
        }
    }
    // OAuth is deliberately local admin only. The browser never receives an API
    // key or verifier, and an arbitrary endpoint cannot be selected here.
    if segments
        .as_slice()
        .starts_with(&["api", "v1", "desktop", "oauth"])
    {
        caller.require_admin()?;
        if !state.oauth_local {
            return Err(forbidden("OAuth requires a local administrator"));
        }
        if method != hyper::Method::POST {
            return Err(bad_request("Use POST"));
        }
        if segments
            .as_slice()
            .starts_with(&["api", "v1", "desktop", "oauth", "chatgpt"])
            && (headers
                .get("x-accordcode-native")
                .and_then(|v| v.to_str().ok())
                != Some("chatgpt-oauth")
                || headers.contains_key("origin")
                || headers.contains_key("referer")
                || headers.keys().any(|k| k.as_str().starts_with("sec-fetch-")))
        {
            return Err(forbidden(
                "ChatGPT sign-in requires the native Connections dialog",
            ));
        }
        let mut body = read_json(req, 16 * 1024).await?;
        let parts = segments.as_slice();
        match parts {
            ["api", "v1", "desktop", "oauth", "chatgpt", action] => {
                return plan_oauth(&state, action, body).await;
            }
            ["api", "v1", "desktop", "oauth", "openrouter", "begin"] => {
                let obj = body
                    .as_object_mut()
                    .ok_or_else(|| bad_request("Invalid OAuth form"))?;
                if obj.len() != 2 || !obj.contains_key("name") || !obj.contains_key("model_ids") {
                    return Err(bad_request("Expected name and model_ids"));
                }
                // Validate using the existing form contract with immutable provider identity.
                obj.insert("base_url".into(), json!("https://openrouter.ai/api/v1"));
                obj.insert("protocol".into(), json!("open_ai_chat_completions"));
                obj.insert("api_key".into(), json!("pending"));
                let input = parse_connection(body, false)?;
                let oauth = accordcode_gateway::OpenRouterOAuth::new().map_err(accord_error)?;
                let (url, pending) = oauth.begin_headless().map_err(accord_error)?;
                let mut random = [0u8; 32];
                aws_lc_rs::rand::fill(&mut random)
                    .map_err(|_| bad_request("Cannot start OAuth"))?;
                let id = hex(&random);
                let mut slot = state.oauth_pending.lock().await;
                *slot = Some(PendingProviderOAuth {
                    id: id.clone(),
                    expires: Instant::now() + Duration::from_secs(600),
                    pending,
                    name: input.name,
                    models: input.model_ids,
                });
                drop(slot);
                let weak = Arc::downgrade(&state);
                let expire_id = id.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(600)).await;
                    if let Some(state) = weak.upgrade() {
                        let mut slot = state.oauth_pending.lock().await;
                        if slot.as_ref().is_some_and(|p| p.id == expire_id) {
                            *slot = None;
                        }
                    }
                });
                return Ok(json_response(
                    StatusCode::OK,
                    json!({"id":id,"url":url,"expires_in":600}),
                ));
            }
            [
                "api",
                "v1",
                "desktop",
                "oauth",
                "openrouter",
                "finish" | "cancel",
            ] => {
                let finish = parts.last() == Some(&"finish");
                let obj = body
                    .as_object_mut()
                    .ok_or_else(|| bad_request("Invalid OAuth request"))?;
                if obj.len() != if finish { 2 } else { 1 } {
                    return Err(bad_request("Invalid OAuth request"));
                }
                let id = obj
                    .remove("id")
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or_else(|| bad_request("Invalid OAuth request"))?;
                let code = if finish {
                    Some(
                        obj.remove("code")
                            .and_then(|v| match v {
                                Value::String(s) => Some(s),
                                _ => None,
                            })
                            .and_then(|s| SecretValue::from_bytes(s.into_bytes()).ok())
                            .ok_or_else(|| bad_request("Invalid authorization code"))?,
                    )
                } else {
                    None
                };
                let pending = {
                    let mut slot = state.oauth_pending.lock().await;
                    if slot.as_ref().is_some_and(|p| p.expires <= Instant::now()) {
                        *slot = None;
                    }
                    if !slot.as_ref().is_some_and(|p| p.id == id) {
                        return Err(bad_request("Authorization expired or already used"));
                    }
                    slot.take().expect("checked")
                };
                if let Some(code) = code {
                    let oauth = accordcode_gateway::OpenRouterOAuth::new().map_err(accord_error)?;
                    let key = pending
                        .pending
                        .finish(&oauth, code)
                        .await
                        .map_err(accord_error)?;
                    let saved = accordcode_gateway::OpenRouterOAuth::create_connection(
                        Arc::clone(&state.platform.store), pending.name, pending.models, key,
                    ).await.map_err(|_| error_response(StatusCode::INTERNAL_SERVER_ERROR,"oauth_save",
                        "Authorization exchanged but key could not be saved; inspect OpenRouter keys"))?;
                    return Ok(json_response(
                        StatusCode::CREATED,
                        json!({
                            "id": saved.profile.id.as_str(), "name": saved.profile.name,
                            "cleanup_pending": saved.cleanup_pending
                        }),
                    ));
                }
                return Ok(json_response(StatusCode::OK, json!({"cancelled":true})));
            }
            _ => return Err(bad_request("Unknown OAuth operation")),
        }
    }
    // Original harness actions are available only to the embedded guest's
    // local administrator. Neither approved nor pending paired devices can use them.
    if segments.as_slice().starts_with(&["api", "v1", "harnesses"]) {
        caller.require_admin()?;
        let h = &state.harnesses;
        let project = h.available(&state.platform.cwd).map_err(harness_error)?;
        let value = match segments.as_slice() {
            ["api", "v1", "harnesses"] if method == hyper::Method::GET => h.status().await,
            ["api", "v1", "harnesses", "install"] if method == hyper::Method::POST => {
                h.install(read_json(req, 8192).await?)
            }
            ["api", "v1", "harnesses", "jobs", id] if method == hyper::Method::GET => {
                h.job_status(id)
            }
            ["api", "v1", "harnesses", "jobs", id, "cancel"] if method == hyper::Method::POST => {
                h.job_cancel(id)
            }
            ["api", "v1", "harnesses", "terminal"] if method == hyper::Method::POST => {
                h.start_terminal(&project, read_json(req, 8192).await?)
                    .await
            }
            ["api", "v1", "harnesses", "terminal", id, "poll"] if method == hyper::Method::GET => {
                h.poll(id)
            }
            ["api", "v1", "harnesses", "terminal", id, "input"]
                if method == hyper::Method::POST =>
            {
                h.input(id, read_json(req, 48 * 1024).await?)
            }
            _ => {
                return Err(error_response(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "Unknown harness route",
                ));
            }
        }
        .map_err(harness_error)?;
        return Ok(json_response(StatusCode::OK, value));
    }
    match segments.as_slice() {
        ["api", "v1", "desktop", "usage"] if method == hyper::Method::GET => {
            caller.require_admin()?;
            super::extensions::usage(&state.platform)
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "extensions"] if method == hyper::Method::GET => {
            caller.require_admin()?;
            super::extensions::snapshot(&state.platform)
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "extensions", "editor"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            let body = read_json(req, MAX_BODY_BYTES).await?;
            if body["action"] == "save" {
                super::extensions::writable(&state.platform).map_err(accord_error)?;
            }
            let home = super::extensions::home().map_err(accord_error)?;
            tokio::task::spawn_blocking(move || crate::commands::editor::handle(&home, body))
                .await
                .map_err(|_| {
                    error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "editor",
                        "Editor unavailable",
                    )
                })?
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "extensions", "plugins"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            let body = read_json(req, 8192).await?;
            super::extensions::plugins(&state.platform, body)
                .await
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "extensions", "skills"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            let body = read_json(req, 2048).await?;
            super::extensions::remove_skill(&state.platform, body)
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "extensions", "suggest"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            let body = read_json(req, 512 * 1024).await?;
            super::extensions::suggest(&state.platform, body)
                .await
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "extensions", "agent"] if method == hyper::Method::PUT => {
            caller.require_admin()?;
            let body = read_json(req, 8192).await?;
            super::extensions::agent(&state.platform, body)
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "extensions", "hooks"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            let body = read_json(req, 8192).await?;
            super::extensions::hooks(&state.platform, body)
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "git", "status"] if method == hyper::Method::GET => {
            caller.require_admin()?;
            if !state.oauth_local {
                return Err(forbidden(
                    "Git inspection is only available to the local desktop administrator",
                ));
            }
            super::workspace::git_status(&state.platform)
                .await
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "git", "compare"] if method == hyper::Method::GET => {
            caller.require_admin()?;
            if !state.oauth_local {
                return Err(forbidden(
                    "Git inspection is only available to the local desktop administrator",
                ));
            }
            super::workspace::git_compare(&state.platform)
                .await
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "git", "diff"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            if !state.oauth_local {
                return Err(forbidden(
                    "Git inspection is only available to the local desktop administrator",
                ));
            }
            let body = read_json(req, 8192).await?;
            super::workspace::git_diff(&state.platform, body)
                .await
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "workspace"]
            if method == hyper::Method::GET || method == hyper::Method::POST =>
        {
            caller.require_admin()?;
            if method == hyper::Method::POST {
                let body = read_json(req, 1024).await?;
                if body
                    .as_object()
                    .is_none_or(|o| o.len() != 1 || o.get("trust") != Some(&Value::Bool(true)))
                {
                    return Err(bad_request("Confirm trust for the current workspace"));
                }
                if state.platform.config.access.read_only() {
                    return Err(bad_request(
                        "Read-only workspace: cannot change trust settings",
                    ));
                }
                let _lock = super::extensions::config_lock(&state.platform.storage)
                    .map_err(accord_error)?;
                state
                    .platform
                    .config
                    .trust_and_load(&state.platform.cwd)
                    .map_err(accord_error)?;
            }
            super::workspace::get(&state.platform)
                .await
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "permissions"]
            if method == hyper::Method::GET || method == hyper::Method::POST =>
        {
            caller.require_admin()?;
            if !state.oauth_local {
                return Err(forbidden(
                    "Permission rules require the local desktop administrator",
                ));
            }
            let result = if method == hyper::Method::POST {
                let body = read_json(req, 65536).await?;
                super::permissions::update(&state.platform, body)
            } else {
                super::permissions::get(&state.platform)
            };
            result
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "settings-import", action] if method == hyper::Method::POST => {
            caller.require_admin()?;
            if !state.oauth_local {
                return Err(forbidden(
                    "Settings import requires the local desktop administrator",
                ));
            }
            let body = read_json(req, 8192).await?;
            match *action {
                "preview" => settings_import::preview(&state, body),
                "apply" => settings_import::apply(&state, body),
                _ => Err(bad_request("Unknown settings import action")),
            }
        }
        ["api", "v1", "desktop", "preferences"] => {
            caller.require_admin()?;
            let update = match method {
                hyper::Method::GET => None,
                hyper::Method::PUT => Some(read_json(req, 2048).await?),
                _ => {
                    return Err(error_response(
                        StatusCode::METHOD_NOT_ALLOWED,
                        "method_not_allowed",
                        "Expected GET or PUT",
                    ));
                }
            };
            state.desktop_preferences(update)
        }
        ["api", "v1", "desktop", "notification-status"] if method == hyper::Method::GET => {
            caller.require_admin()?;
            if !state.oauth_local || !state.platform.config.access.desktop_environment {
                return Err(forbidden(
                    "Notifications require the local desktop administrator",
                ));
            }
            Ok(json_response(
                StatusCode::OK,
                state.platform.notification_status(),
            ))
        }
        ["api", "v1", "desktop", "mcp"]
            if method == hyper::Method::GET || method == hyper::Method::PUT =>
        {
            caller.require_admin()?;
            let result = if method == hyper::Method::PUT {
                let body = read_json(req, 65536).await?;
                super::mcp::update(&state.platform, body)
            } else {
                super::mcp::snapshot(&state.platform)
            };
            result
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "mcp", "health"] if method == hyper::Method::GET => {
            caller.require_admin()?;
            super::mcp::health(&state.platform)
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "mcp", id] if method == hyper::Method::DELETE => {
            caller.require_admin()?;
            let body = read_json(req, 2048).await?;
            super::mcp::remove(&state.platform, id, body)
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "mcp", "import-preview"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            if !state.oauth_local {
                return Err(forbidden("MCP import requires local administrator"));
            }
            let body = read_json(req, 131072).await?;
            let format = body["format"]
                .as_str()
                .ok_or_else(|| bad_request("Expected import format"))?;
            let text = body["text"]
                .as_str()
                .ok_or_else(|| bad_request("Expected configuration text"))?;
            if body.as_object().is_none_or(|o| o.len() != 2) {
                return Err(bad_request("Expected only format and configuration text"));
            }
            crate::mcp::import_preview(format, text)
                .map(|v| json_response(StatusCode::OK, v))
                .map_err(accord_error)
        }
        ["api", "v1", "desktop", "mcp", "test", id, "cancel"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            if !state.oauth_local {
                return Err(forbidden("MCP tests require local administrator"));
            }
            let tests = state
                .mcp_tests
                .lock()
                .map_err(|_| bad_request("MCP test registry unavailable"))?;
            tests
                .get(*id)
                .ok_or_else(|| bad_request("MCP test is no longer running"))?
                .cancel();
            Ok(json_response(StatusCode::OK, json!({"cancelled":true})))
        }
        ["api", "v1", "desktop", "mcp", "test"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            if !state.oauth_local {
                return Err(forbidden("MCP tests require local administrator"));
            }
            let body = read_json(req, 2048).await?;
            let id = body
                .as_object()
                .filter(|v| v.len() == 3 || (v.len() == 4 && v.contains_key("request_id")))
                .and_then(|v| v.get("id"))
                .and_then(Value::as_str)
                .filter(|id| crate::mcp::valid_id(id))
                .filter(|id| body["confirm"].as_str() == Some(*id))
                .ok_or_else(|| bad_request("Confirm the configured MCP server ID"))?;
            let revision = body["revision"]
                .as_str()
                .ok_or_else(|| bad_request("Expected current MCP configuration revision"))?;
            let store = &state.platform.config;
            let servers = store.load_mcp().map_err(accord_error)?;
            if servers.revision().map_err(accord_error)? != revision {
                return Err(bad_request(
                    "MCP settings changed. Refresh and confirm again.",
                ));
            }
            if !state
                .platform
                .load_config()
                .map_err(accord_error)?
                .is_directory_trusted(&state.platform.cwd)
            {
                return Err(bad_request(
                    "Trust the workspace before testing MCP servers",
                ));
            }
            if let Some(reason) =
                crate::mcp::availability(&state.platform.cwd, &store.mcp_path(), &store.access)
            {
                return Err(bad_request(reason));
            }
            let server = servers
                .servers
                .iter()
                .find(|s| s.id == id)
                .ok_or_else(|| bad_request("Unknown MCP server"))?;
            let call = crate::mcp::Call {
                server: id.to_owned(),
                tool: None,
                kind: None,
                arguments: None,
            };
            let config = state.platform.load_config().map_err(accord_error)?;
            let input = json!({"server":id});
            if config.project_denies("mcp_list")
                || config
                    .permissions
                    .deny
                    .iter()
                    .any(|rule| crate::tools::rule_matches(rule, "mcp_list", &input))
            {
                return Err(bad_request("MCP discovery is denied by permissions"));
            }
            let request_id = match body.get("request_id") {
                Some(v) => v
                    .as_str()
                    .filter(|id| crate::mcp::valid_id(id))
                    .ok_or_else(|| bad_request("Invalid test request ID"))?
                    .to_owned(),
                None => super::runner::random_hex(),
            };
            let cancel = accordcode_domain::Cancellation::default();
            {
                let mut tests = state
                    .mcp_tests
                    .lock()
                    .map_err(|_| bad_request("MCP test registry unavailable"))?;
                if tests.len() >= 4 || tests.contains_key(&request_id) {
                    return Err(bad_request("MCP test already active or busy"));
                }
                tests.insert(request_id.clone(), cancel.clone());
            }
            struct TestGuard<'a> {
                registry: &'a std::sync::Mutex<
                    std::collections::HashMap<String, accordcode_domain::Cancellation>,
                >,
                id: String,
                cancel: accordcode_domain::Cancellation,
            }
            impl Drop for TestGuard<'_> {
                fn drop(&mut self) {
                    self.cancel.cancel();
                    if let Ok(mut tests) = self.registry.lock() {
                        tests.remove(&self.id);
                    }
                }
            }
            let _guard = TestGuard {
                registry: &state.mcp_tests,
                id: request_id,
                cancel: cancel.clone(),
            };
            let result = crate::mcp::run(
                server,
                &state.platform.cwd,
                &store.access,
                Some(&store.mcp_path()),
                &call,
                &cancel,
            )
            .await
            .map_err(bad_request)?;
            Ok(json_response(
                StatusCode::OK,
                json!({"id":id,"tools":result["tools"],"resources":result["resources"],"prompts":result["prompts"],"protocolVersion":result["protocolVersion"],"log":result["log"]}),
            ))
        }
        ["api", "v1", "desktop", "connections"] if method == hyper::Method::GET => {
            caller.require_admin()?;
            let store = Arc::clone(&state.platform.store);
            let output = tokio::task::spawn_blocking(move || {
                let active = store.selected_connection()?;
                let list = store.list()?.into_iter().map(|p| json!({
                    "id": p.id.as_str(), "name": p.name, "base_url": p.base_url, "protocol": p.protocol,
                    "model_ids": p.model_ids, "active": active.as_ref() == Some(&p.id),
                    "editable": matches!(p.auth,accordcode_domain::Auth::ApiKey(_)),
                    "auth_kind":accordcode_gateway::plan_lease::kind(&p.auth),
                    "signed_in":accordcode_gateway::plan_lease::signed_in(&p.auth)
                })).collect::<Vec<_>>();
                Ok::<Value, AccordError>(json!({"connections":list,"active_connection":active.map(|id|id.as_str().to_owned()),"cleanup_pending":store.cleanup_pending()?}))
            }).await.map_err(|_| error_response(StatusCode::INTERNAL_SERVER_ERROR,"storage","Could not load connections"))?.map_err(accord_error)?;
            Ok(json_response(StatusCode::OK, output))
        }
        ["api", "v1", "desktop", "connections", "discover"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            if !state.oauth_local
                || headers
                    .get("x-accordcode-native")
                    .and_then(|v| v.to_str().ok())
                    != Some("model-discovery")
                || headers.contains_key("origin")
                || headers.contains_key("referer")
                || headers.keys().any(|k| k.as_str().starts_with("sec-fetch-"))
            {
                return Err(forbidden(
                    "Model discovery requires the native Connections dialog on the local administrator server",
                ));
            }
            let (input, id) = parse_discovery(read_json(req, 20 * 1024).await?)?;
            let result = run_connection_discovery(state.platform.store.clone(), input, id).await;
            Ok(json_response(StatusCode::OK, result))
        }
        ["api", "v1", "desktop", "connections", id] if method == hyper::Method::PUT => {
            caller.require_admin()?;
            let id = connection_id(id)?;
            let input = parse_connection(read_json(req, 20 * 1024).await?, true)?;
            let store = Arc::clone(&state.platform.store);
            let output = tokio::task::spawn_blocking(move || {
                let old = store.get(&id)?.ok_or_else(|| AccordError::invalid("Unknown connection ID"))?;
                let edited = edit_connection_profile(&old,&input)?;
                let saved = store.edit_if_current(&old,&edited,input.key.as_ref())?;
                let active = store.select_connection(&saved.profile.id).is_ok();
                Ok::<Value, AccordError>(json!({"id":saved.profile.id.as_str(),"name":saved.profile.name,"active":active,"cleanup_pending":saved.cleanup_pending}))
            }).await.map_err(|_| error_response(StatusCode::INTERNAL_SERVER_ERROR,"storage","Could not update connection"))?.map_err(accord_error)?;
            Ok(json_response(StatusCode::OK, output))
        }
        ["api", "v1", "desktop", "connections", id] if method == hyper::Method::DELETE => {
            caller.require_admin()?;
            if !state.oauth_local || state.platform.config.access.read_only() {
                return Err(forbidden(
                    "Connection deletion requires the writable local desktop administrator",
                ));
            }
            let id = connection_id(id)?;
            let body = read_json(req, 8192).await?;
            let fields = body
                .as_object()
                .ok_or_else(|| bad_request("Review and confirm this exact connection"))?;
            if fields.len() != 4
                || fields.get("confirm") != Some(&Value::Bool(true))
                || fields.get("id").and_then(Value::as_str) != Some(id.as_str())
            {
                return Err(bad_request("Review and confirm this exact connection"));
            }
            let name = fields
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("Confirmed connection name required"))?
                .to_owned();
            let base_url = fields
                .get("base_url")
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("Confirmed connection destination required"))?
                .to_owned();
            let store = Arc::clone(&state.platform.store);
            let output = tokio::task::spawn_blocking(move || {
                let expected = store.get(&id)?.ok_or_else(||AccordError::invalid("Unknown connection ID; refresh Connections"))?;
                if !matches!(expected.auth,accordcode_domain::Auth::ApiKey(_)) {
                    return Err(AccordError::invalid("ChatGPT plan connections use Sign out; removing registered identities is not supported"));
                }
                if expected.name != name || expected.base_url != base_url {
                    return Err(AccordError::invalid("Connection changed; refresh and confirm its name and destination again"));
                }
                let removed=store.delete_if_current(&expected)?;
                Ok::<Value, AccordError>(json!({"id":id.as_str(),"deleted":true,"cleanup_pending":removed.cleanup_pending,"active_connection":removed.active_connection.map(|id|id.as_str().to_owned())}))
            }).await.map_err(|_|error_response(StatusCode::INTERNAL_SERVER_ERROR,"storage","Could not remove connection; refresh Connections before retrying"))?.map_err(accord_error)?;
            Ok(json_response(StatusCode::OK, output))
        }
        ["api", "v1", "desktop", "connections", id, "activate"]
            if method == hyper::Method::POST =>
        {
            caller.require_admin()?;
            let id = connection_id(id)?;
            let store = Arc::clone(&state.platform.store);
            if store
                .get(&id)
                .map_err(accord_error)?
                .is_some_and(|p| matches!(p.auth, accordcode_domain::Auth::ChatGptPlan(_)))
            {
                accordcode_gateway::refresh_catalog(store.clone(), &id)
                    .await
                    .map_err(accord_error)?;
            }
            let active_id = id.as_str().to_owned();
            tokio::task::spawn_blocking(move || store.select_connection(&id))
                .await
                .map_err(|_| {
                    error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "storage",
                        "Could not activate connection",
                    )
                })?
                .map_err(accord_error)?;
            Ok(json_response(
                StatusCode::OK,
                json!({"id":active_id,"active":true}),
            ))
        }
        ["api", "v1", "desktop", "connections", id, "test"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            let id = connection_id(id)?;
            let store = Arc::clone(&state.platform.store);
            if store
                .get(&id)
                .map_err(accord_error)?
                .is_some_and(|p| matches!(p.auth, accordcode_domain::Auth::ChatGptPlan(_)))
            {
                let output = match accordcode_gateway::refresh_catalog(store.clone(), &id).await {
                    Ok(f) => {
                        json!({"ok":true,"code":"ok","models":f.models.iter().map(|m|&m.id).collect::<Vec<_>>(),"missing_models":[]})
                    }
                    Err(e) => json!({"ok":false,"code":discovery_failure_code(&e)}),
                };
                return Ok(json_response(StatusCode::OK, output));
            }
            let lease = accordcode_gateway::plan_lease::acquire(&store, &id).await;
            let lease = match lease {
                Ok(lease) => lease,
                Err(error) => {
                    return Ok(json_response(
                        StatusCode::OK,
                        json!({"ok":false,"code":discovery_failure_code(&error)}),
                    ));
                }
            };
            let expected = lease.profile().model_ids.clone();
            let output = match accordcode_gateway::check_connection_detailed(&lease).await {
                Ok(result) => {
                    let key = std::str::from_utf8(lease.secret().expose()).ok();
                    let models = result
                        .models
                        .into_iter()
                        .map(|m| m.id)
                        .filter(|id| {
                            !id.is_empty()
                                && id.len() <= 256
                                && !id.chars().any(char::is_control)
                                && !key
                                    .is_some_and(|secret| !secret.is_empty() && id.contains(secret))
                        })
                        .take(512)
                        .collect::<Vec<_>>();
                    let missing = expected
                        .iter()
                        .filter(|id| !models.contains(id))
                        .cloned()
                        .collect::<Vec<_>>();
                    // A successful GET model discovery is not a promise that
                    // generation is supported or that the account has balance.
                    json!({"ok":missing.is_empty(),"code":if missing.is_empty(){"ok"}else{"missing_model"},"models":models,"missing_models":missing})
                }
                Err(error) => {
                    let mut result = json!({"ok":false,"code":discovery_failure_code(&error)});
                    if let Some(status) = error
                        .message
                        .strip_prefix("Service returned HTTP ")
                        .and_then(|s| s.split_whitespace().next())
                        .and_then(|s| s.parse::<u16>().ok())
                        .filter(|n| (100..=599).contains(n))
                    {
                        result["status"] = json!(status);
                    }
                    result
                }
            };
            Ok(json_response(StatusCode::OK, output))
        }
        ["api", "v1", "desktop", "connections"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            let input = parse_connection(read_json(req, 20 * 1024).await?, false)?;
            let store = Arc::clone(&state.platform.store);
            let output = tokio::task::spawn_blocking(move || {
                let saved = store.create(
                    input.name,
                    input.base_url,
                    input.protocol,
                    input.model_ids,
                    input
                        .key
                        .as_ref()
                        .ok_or_else(|| AccordError::invalid("API key must not be empty"))?,
                )?;
                let selected = store.select_connection(&saved.profile.id).is_ok();
                Ok::<Value, AccordError>(json!({
                    "id": saved.profile.id.as_str(), "name": saved.profile.name,
                    "active": selected, "cleanup_pending": saved.cleanup_pending
                }))
            })
            .await
            .map_err(|_| {
                error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage",
                    "Could not save connection",
                )
            })?
            .map_err(accord_error)?;
            Ok(json_response(StatusCode::CREATED, output))
        }
        ["api", "v1", "models"] if method == hyper::Method::GET => state
            .platform
            .connections_snapshot()
            .map(|value| json_response(StatusCode::OK, value))
            .map_err(accord_error),
        ["api", "v1", "sessions"] if method == hyper::Method::GET => {
            let archived = query_param(query.as_deref(), "archived").as_deref() == Some("true");
            let current = match query_param(query.as_deref(), "workspace").as_deref() {
                None => false,
                Some("current") => true,
                Some(_) => return Err(bad_request("Expected workspace=current or omit workspace")),
            };
            state
                .platform
                .list_sessions(archived, current || matches!(&role, Role::Device { .. }))
                .map(|mut sessions| {
                    // Device scope is the canonical path recorded when the
                    // session was created, not a mutable historical alias.
                    if matches!(&role, Role::Device { .. }) {
                        sessions.retain(|meta| Path::new(&meta.cwd) == state.platform.cwd);
                    }
                    json_response(
                        StatusCode::OK,
                        json!({"sessions":sessions.iter().map(|m|m.public_json()).collect::<Vec<_>>(), "archived": archived}),
                    )
                })
                .map_err(accord_error)
        }
        ["api", "v1", "sessions"] if method == hyper::Method::POST => {
            let body = read_json(req, state.max_body).await?;
            let name = body.get("name").and_then(Value::as_str);
            let connection_id = body.get("connection_id").and_then(Value::as_str);
            let model = body.get("model").and_then(Value::as_str);
            state
                .platform
                .create_session(name, connection_id, model)
                .map(|(id, meta)| {
                    json_response(
                        StatusCode::CREATED,
                        json!({"id": id, "session": meta.public_json()}),
                    )
                })
                .map_err(accord_error)
        }
        ["api", "v1", "sessions", id, "fork"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            check_id(id)?;
            let _existing = state
                .platform
                .sessions
                .open_existing(id)
                .map_err(accord_error)?;
            let hub = state.platform.hub(id);
            let _mutation = hub.mutation.lock().unwrap();
            if state.platform.running(id).is_some() {
                return Err(bad_request("Stop the active prompt before forking"));
            }
            let fork = state.platform.sessions.fork(id).map_err(accord_error)?;
            Ok(json_response(StatusCode::CREATED, json!({"id": fork})))
        }
        ["api", "v1", "sessions", id] if method == hyper::Method::PATCH => {
            caller.require_admin()?;
            check_id(id)?;
            let body = read_json(req, 2048).await?;
            let fields = body
                .as_object()
                .ok_or_else(|| bad_request("Expected session settings"))?;
            if fields.is_empty()
                || fields
                    .keys()
                    .any(|key| !matches!(key.as_str(), "name" | "pinned" | "archived"))
            {
                return Err(bad_request("Expected name, pinned or archived"));
            }
            let name = match fields.get("name") {
                Some(Value::Null) => Some(None),
                Some(Value::String(value)) => Some(Some(
                    super::runner::validate_session_name(value)
                        .map_err(accord_error)?
                        .to_owned(),
                )),
                Some(_) => return Err(bad_request("Expected a name string or null")),
                None => None,
            };
            let boolean = |key: &str| {
                fields
                    .get(key)
                    .map(|v| {
                        v.as_bool()
                            .ok_or_else(|| bad_request("Expected a boolean setting"))
                    })
                    .transpose()
            };
            let pinned = boolean("pinned")?;
            let archived = boolean("archived")?;
            let (_log, transcript) = state.platform.sessions.load(id).map_err(accord_error)?;
            let hub = state.platform.hub(id);
            let _mutation = hub.mutation.lock().unwrap();
            if archived == Some(true) && state.platform.running(id).is_some() {
                return Err(error_response(
                    StatusCode::CONFLICT,
                    "conflict",
                    "Stop the active prompt before archiving",
                ));
            }
            state
                .platform
                .sessions
                .patch_preferences(id, name, pinned, archived)
                .map_err(accord_error)?;
            let meta = state
                .platform
                .sessions
                .metadata(&transcript)
                .map_err(accord_error)?;
            Ok(json_response(
                StatusCode::OK,
                json!({"session":meta.public_json()}),
            ))
        }
        ["api", "v1", "sessions", id] if method == hyper::Method::GET => {
            check_id(id)?;
            state
                .platform
                .session_detail(id)
                .map(|mut value| {
                    if !matches!(&role, Role::Admin)
                        && let Some(running) =
                            value.get_mut("running").and_then(Value::as_object_mut)
                    {
                        running.remove("pending_question");
                    }
                    json_response(StatusCode::OK, value)
                })
                .map_err(accord_error)
        }
        ["api", "v1", "sessions", id, "messages"] if method == hyper::Method::GET => {
            check_id(id)?;
            state
                .platform
                .messages(id)
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "sessions", id, "messages"] if method == hyper::Method::POST => {
            check_id(id)?;
            let body = read_json(req, state.max_body).await?;
            let text = body
                .get("text")
                .or_else(|| body.get("prompt"))
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("Expected text field"))?
                .to_owned();
            let mode = match body.get("mode").and_then(Value::as_str) {
                Some(value) => RunMode::parse(value).map_err(accord_error)?,
                None => RunMode::Write,
            };
            #[cfg(feature = "council")]
            if matches!(mode, RunMode::Council | RunMode::CouncilWrite) {
                caller.require_admin()?;
            }
            let budget = match body.get("budget") {
                Some(value) => crate::agent::Budget::parse(
                    value
                        .as_str()
                        .ok_or_else(|| bad_request("Expected a budget string"))?,
                )
                .map_err(accord_error)?,
                None => crate::agent::Budget::empty(),
            };
            let question_ui = match body.get("question_ui") {
                Some(value) => value
                    .as_bool()
                    .ok_or_else(|| bad_request("question_ui must be a boolean"))?,
                None => false,
            };
            let reasoning_effort = body
                .get("reasoning_effort")
                .map(|value| {
                    serde_json::from_value::<accordcode_domain::ReasoningEffort>(value.clone())
                        .map_err(|_| bad_request("Invalid reasoning_effort"))
                })
                .transpose()?;
            let model = body.get("model").and_then(Value::as_str).map(str::to_owned);
            let connection_id = body
                .get("connection_id")
                .and_then(Value::as_str)
                .map(str::to_owned);
            state
                .platform
                .start_prompt(
                    id,
                    text,
                    role,
                    PromptOptions {
                        mode,
                        model,
                        connection_id,
                        budget,
                        question_ui,
                        reasoning_effort,
                    },
                )
                .await
                .map(|value| json_response(StatusCode::ACCEPTED, value))
                .map_err(accord_error)
        }
        ["api", "v1", "sessions", id, "compact"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            check_id(id)?;
            state
                .platform
                .compact_session(id)
                .await
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "sessions", id, "cancel"] if method == hyper::Method::POST => {
            check_id(id)?;
            let terminals_stopped = crate::tools::cancel_session_terminals(id);
            let cancelled = match state.platform.running(id) {
                Some(run) => {
                    run.cancel_and_deny();
                    true
                }
                None => terminals_stopped,
            };
            Ok(json_response(
                StatusCode::OK,
                json!({"session_id": id, "cancelled": cancelled}),
            ))
        }
        ["api", "v1", "sessions", id, "events"] if method == hyper::Method::GET => {
            check_id(id)?;
            let _ = state
                .platform
                .sessions
                .open_existing(id)
                .map_err(accord_error)?;
            let since = query_param(query.as_deref(), "since")
                .and_then(|value| value.parse::<u64>().ok())
                .or_else(|| {
                    headers
                        .get("last-event-id")
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.trim().parse::<u64>().ok())
                })
                .unwrap_or(0);
            Ok(sse_response(
                state.platform.hub(id),
                since,
                state.shutdown.subscribe(),
                Arc::clone(&state.active_requests),
                Arc::clone(&state.drained),
                match &role {
                    Role::Device { id, .. } => Some((Arc::clone(&state), id.clone())),
                    Role::Admin => None,
                },
            ))
        }
        ["api", "v1", "sessions", id, "questions", request_id] if method == hyper::Method::POST => {
            // A paired device or approval ticket cannot answer the owner's
            // clarification. Re-resolve the exact active run after body read.
            caller.require_admin()?;
            check_id(id)?;
            check_id(request_id)?;
            let body = read_json(req, state.max_body.min(16 * 1024)).await?;
            let closed = || {
                error_response(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "Question is no longer pending in this run",
                )
            };
            let run = state.platform.running(id).ok_or_else(closed)?;
            let questions = run.questions.as_ref().ok_or_else(closed)?;
            match questions.answer(request_id, body) {
                Ok(()) => Ok(json_response(
                    StatusCode::OK,
                    json!({"ok":true,"request_id":request_id}),
                )),
                Err(crate::question::AnswerError::Invalid) => Err(bad_request(
                    "Expected prompt_id and exactly one valid option_index or nonempty text (1–2000 characters)",
                )),
                Err(crate::question::AnswerError::Closed) => Err(closed()),
            }
        }
        ["api", "v1", "sessions", id, "permissions", request_id]
            if method == hyper::Method::POST =>
        {
            check_id(id)?;
            let body = read_json(req, state.max_body).await?;
            let decision = body
                .get("decision")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    bad_request("Expected decision: allow, deny, allow_always or deny_always")
                })?;
            let reply = match decision {
                "allow" => PermissionReply::Allow,
                "deny" => PermissionReply::Deny,
                "allow_always" => PermissionReply::AllowAlways,
                "deny_always" => PermissionReply::DenyAlways,
                _ => {
                    return Err(bad_request(
                        "Decision must be allow, deny, allow_always or deny_always",
                    ));
                }
            };
            let run = state.platform.running(id).ok_or_else(|| {
                error_response(StatusCode::NOT_FOUND, "not_found", "No active generation")
            })?;
            if matches!(
                &role,
                Role::Device {
                    file_access: false,
                    ..
                }
            ) {
                return Err(forbidden("This device has no file access consent"));
            }
            #[cfg(feature = "council")]
            if matches!(run.mode, RunMode::Council | RunMode::CouncilWrite) {
                caller.require_admin()?;
            }
            let ok = run.resolve_permission(request_id, reply);
            if ok {
                Ok(json_response(
                    StatusCode::OK,
                    json!({"ok": true, "request_id": request_id, "decision": decision}),
                ))
            } else {
                Err(error_response(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "Unknown or already resolved permission request",
                ))
            }
        }
        ["api", "v1", "sessions", id, "tools"] if method == hyper::Method::GET => {
            check_id(id)?;
            let _ = state.platform.sessions.load(id).map_err(accord_error)?;
            state
                .platform
                .tools_status(id)
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "sessions", id, "model"] if method == hyper::Method::POST => {
            check_id(id)?;
            let body = read_json(req, state.max_body).await?;
            let model = body
                .get("model")
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("Expected model field"))?;
            let connection_id = body.get("connection_id").and_then(Value::as_str);
            let _existing = state
                .platform
                .sessions
                .open_existing(id)
                .map_err(accord_error)?;
            let hub = state.platform.hub(id);
            let _mutation = hub.mutation.lock().unwrap();
            if state.platform.running(id).is_some() {
                return Err(error_response(
                    StatusCode::CONFLICT,
                    "conflict",
                    "Cannot change model while a generation is running",
                ));
            }
            state
                .platform
                .set_session_model(id, connection_id, model)
                .map(|value| json_response(StatusCode::OK, value))
                .map_err(accord_error)
        }
        ["api", "v1", "tasks"] if method == hyper::Method::GET => {
            caller.require_admin()?;
            list_tasks(&state.platform.storage)
                .map(|tasks| json_response(StatusCode::OK, json!({"tasks": tasks})))
        }
        ["api", "v1", "tasks"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            let body = read_json(req, state.max_body).await?;
            let prompt = body
                .get("prompt")
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("Expected prompt field"))?;
            if prompt.trim().is_empty() || prompt.len() > 32 * 1024 {
                return Err(bad_request("Prompt must contain 1–32 KiB"));
            }
            let mode = body.get("mode").and_then(Value::as_str).unwrap_or("plan");
            if !matches!(mode, "plan" | "auto") {
                return Err(bad_request("Background mode must be plan or auto"));
            }
            spawn_task(&state.platform.storage, prompt, mode).map(|id| {
                json_response(StatusCode::ACCEPTED, json!({"id": id, "status": "running"}))
            })
        }
        ["api", "v1", "tasks", id, "logs"] if method == hyper::Method::GET => {
            caller.require_admin()?;
            task_dir(&state.platform.storage, id)?;
            let path = state.platform.storage.join("tasks").join(id).join("log");
            let bytes = fs::read(&path).map_err(|_| {
                error_response(StatusCode::NOT_FOUND, "not_found", "Task log not found")
            })?;
            let start = bytes.len().saturating_sub(MAX_TASK_LOG_BYTES);
            let text = clean_text(&String::from_utf8_lossy(&bytes[start..]));
            list_tasks(&state.platform.storage).map(|tasks| {
                let status = tasks
                    .iter()
                    .find(|task| task["id"].as_str() == Some(*id))
                    .and_then(|task| task.get("status"))
                    .cloned()
                    .unwrap_or(Value::Null);
                json_response(
                    StatusCode::OK,
                    json!({"id": id, "status": status, "log": text}),
                )
            })
        }
        ["api", "v1", "tasks", id, "stop"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            task_command(&state.platform.storage, &["stop", id])
                .map(|value| json_response(StatusCode::OK, value))
        }
        ["api", "v1", "tasks", id, "queue"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            let body = read_json(req, state.max_body).await?;
            let text = body
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| bad_request("Expected text field"))?;
            if text.trim().is_empty() || text.len() > 32 * 1024 {
                return Err(bad_request("Queued text must contain 1–32 KiB"));
            }
            task_command(&state.platform.storage, &["queue", id, text])
                .map(|value| json_response(StatusCode::OK, value))
        }
        ["api", "v1", "devices"] if method == hyper::Method::GET => {
            caller.require_admin()?;
            let (_lock, document) = state.devices(false).map_err(accord_error)?;
            let devices: Vec<_> = document
                .devices
                .iter()
                .map(|device| {
                    json!({
                        "id": device.id,
                        "name": device.name,
                        "status": device.status,
                        "file_access": device.file_access,
                        "created_at": device.created_at,
                        "approved_at": device.approved_at,
                    })
                })
                .collect();
            Ok(json_response(StatusCode::OK, json!({"devices": devices})))
        }
        ["api", "v1", "devices", "pairing"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            if state.platform.config.access.full_access {
                return Err(forbidden("Pairing is disabled in full-access mode"));
            }
            let code = random_hex()[..8].to_owned();
            let expires_at = unix_seconds() + PAIRING_TTL_SECONDS;
            let (_lock, mut document) = state.devices(true).map_err(accord_error)?;
            let now = unix_seconds();
            document
                .pairings
                .retain(|pairing| pairing.expires_at > now && !pairing.used);
            document.pairings.push(Pairing {
                code_hash: hash_token_hex(&code),
                expires_at,
                used: false,
            });
            state.save_devices(&document).map_err(accord_error)?;
            Ok(json_response(
                StatusCode::CREATED,
                json!({"code": code, "expires_at": expires_at, "ttl_seconds": PAIRING_TTL_SECONDS}),
            ))
        }
        ["api", "v1", "devices", id, "approve"] if method == hyper::Method::POST => {
            caller.require_admin()?;
            let body = read_json(req, state.max_body).await?;
            let file_access = body
                .get("allow_files")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (_lock, mut document) = state.devices(true).map_err(accord_error)?;
            let device = document
                .devices
                .iter_mut()
                .find(|device| device.id == *id)
                .ok_or_else(|| {
                    error_response(StatusCode::NOT_FOUND, "not_found", "Unknown device")
                })?;
            device.status = "approved".to_owned();
            device.file_access = file_access;
            if !file_access {
                state.execution.revoke(id);
            }
            device.approved_at = Some(unix_seconds());
            let result = json!({
                "id": device.id,
                "status": device.status,
                "file_access": device.file_access,
            });
            state.save_devices(&document).map_err(accord_error)?;
            Ok(json_response(StatusCode::OK, result))
        }
        ["api", "v1", "devices", id] if method == hyper::Method::DELETE => {
            caller.require_admin()?;
            let (_lock, mut document) = state.devices(true).map_err(accord_error)?;
            let before = document.devices.len();
            document.devices.retain(|device| device.id != *id);
            if document.devices.len() == before {
                return Err(error_response(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "Unknown device",
                ));
            }
            state.save_devices(&document).map_err(accord_error)?;
            state.execution.revoke(id);
            Ok(json_response(StatusCode::OK, json!({"deleted": id})))
        }
        _ => Err(error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            "Unknown API route",
        )),
    }
}

fn check_id(id: &str) -> std::result::Result<(), Resp> {
    validate_id(id)
        .map_err(|error| error_response(StatusCode::BAD_REQUEST, "invalid_input", &error.message))
}

fn handle_pair(body: Value, state: &Arc<AppState>) -> std::result::Result<Resp, Resp> {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| {
            !name.is_empty() && name.chars().count() <= 120 && !name.chars().any(char::is_control)
        })
        .ok_or_else(|| bad_request("Expected device name (1–120 printable characters)"))?;
    let code = body
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .ok_or_else(|| bad_request("Expected pairing code"))?;
    let code_hash = hash_token_hex(code);
    let (_lock, mut document) = state.devices(true).map_err(accord_error)?;
    let now = unix_seconds();
    let pairing = document
        .pairings
        .iter_mut()
        .find(|pairing| {
            !pairing.used
                && pairing.expires_at > now
                && constant_time_eq(pairing.code_hash.as_bytes(), code_hash.as_bytes())
        })
        .ok_or_else(|| forbidden("Invalid or expired pairing code"))?;
    pairing.used = true;
    let token = format!("{}{}", random_hex(), random_hex());
    let device_id = format!("dev-{}", &random_hex()[..12]);
    document.devices.push(Device {
        id: device_id.clone(),
        name: name.to_owned(),
        token_hash: hash_token_hex(&token),
        status: "pending".to_owned(),
        file_access: false,
        created_at: now,
        approved_at: None,
    });
    state.save_devices(&document).map_err(accord_error)?;
    Ok(json_response(
        StatusCode::CREATED,
        json!({
            "device_id": device_id,
            "token": token,
            "status": "pending",
        }),
    ))
}

fn task_dir(storage: &Path, id: &str) -> std::result::Result<PathBuf, Resp> {
    if !id.starts_with("task-")
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(bad_request("Invalid task ID"));
    }
    let dir = storage.join("tasks").join(id);
    match fs::symlink_metadata(&dir) {
        Ok(metadata) if metadata.is_dir() => Ok(dir),
        _ => Err(error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            "Unknown task ID",
        )),
    }
}

fn list_tasks(storage: &Path) -> std::result::Result<Vec<Value>, Resp> {
    let root = storage.join("tasks");
    let mut tasks = Vec::new();
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(tasks),
        Err(_) => {
            return Err(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage",
                "Cannot list tasks",
            ));
        }
    };
    for entry in entries.flatten().take(256) {
        let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !id.starts_with("task-") {
            continue;
        }
        let state_path = entry.path().join("state");
        let state: Value = match fs::read(&state_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        {
            Some(value) => value,
            None => continue,
        };
        tasks.push(json!({
            "id": id,
            "status": state.get("status").cloned().unwrap_or(Value::Null),
            "queued": state.get("queue").and_then(Value::as_array).map_or(0, Vec::len),
        }));
    }
    Ok(tasks)
}

fn spawn_task(storage: &Path, prompt: &str, mode: &str) -> std::result::Result<String, Resp> {
    let exe = std::env::current_exe().map_err(|_| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage",
            "Cannot locate AccordCode executable",
        )
    })?;
    let mut command = std::process::Command::new(exe);
    command
        .arg("--bg")
        .arg(prompt)
        .arg("--storage")
        .arg(storage);
    if mode == "plan" {
        command.arg("--plan");
    } else {
        command.arg("--permission-mode=auto");
    }
    let output = command.output().map_err(|_| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage",
            "Cannot start background task",
        )
    })?;
    let id = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || !id.starts_with("task-") {
        return Err(error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage",
            &format!(
                "Cannot start background task: {}",
                clean_text(&String::from_utf8_lossy(&output.stderr))
            ),
        ));
    }
    Ok(id)
}

fn task_command(storage: &Path, args: &[&str]) -> std::result::Result<Value, Resp> {
    let exe = std::env::current_exe().map_err(|_| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage",
            "Cannot locate AccordCode executable",
        )
    })?;
    let output = std::process::Command::new(exe)
        .arg("tasks")
        .args(args)
        .arg("--storage")
        .arg(storage)
        .output()
        .map_err(|_| {
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage",
                "Cannot run task command",
            )
        })?;
    if !output.status.success() {
        return Err(error_response(
            StatusCode::CONFLICT,
            "conflict",
            &clean_text(&String::from_utf8_lossy(&output.stderr)),
        ));
    }
    Ok(json!({"ok": true}))
}

fn openapi_spec() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "AccordCode Local API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Loopback HTTP API for AccordCode sessions, streaming events, tool permissions and background tasks."
        },
        "servers": [{"url": "/api/v1"}],
        "security": [{"bearerAuth": []}],
        "components": {
            "securitySchemes": {
                "bearerAuth": {"type": "http", "scheme": "bearer"}
            },
            "schemas": {
                "Error": {
                    "type": "object",
                    "properties": {
                        "error": {
                            "type": "object",
                            "properties": {
                                "kind": {"type": "string"},
                                "message": {"type": "string"}
                            },
                            "required": ["kind", "message"]
                        }
                    },
                    "required": ["error"]
                },
                "SessionMeta": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string"},
                        "updated_at": {"type": "integer"},
                        "created_at": {"type": "integer"},
                        "cwd": {"type": "string"},
                        "model": {"type": "string"},
                        "turns": {"type": "integer"},
                        "first_message": {"type": "string"},
                        "input_tokens": {"type": ["integer","null"]},
                        "output_tokens": {"type": ["integer","null"]},
                        "cost_usd": {"type": ["number","null"], "description":"Authoritative monetary charge. Null when not reported by provider."},
                        "calculated_cost_usd": {"type": ["number","null"], "description":"Calculated from provider-reported usage and explicit price; not a provider bill."},
                        "local_input_bytes": {"type": ["integer","null"]},
                        "local_output_chars": {"type": ["integer","null"]},
                        "cost_known": {"type": "boolean"},
                        "has_council": {"type": "boolean"},
                        "pinned": {"type": "boolean"},
                        "archived": {"type": "boolean"},
                        "name": {"type": ["string","null"]}
                    }
                },
                "PromptRequest": {
                    "type": "object",
                    "properties": {
                        "text": {"type": "string", "maxLength": 32768, "description": "At most 32768 UTF-8 bytes"},
                        "mode": {"type": "string", "enum": ["plan", "write", "auto"]},
                        "budget": {"type": "string", "description": "Token count or dollar limit, e.g. 20000 or $2.50"},
                        "question_ui": {"type": "boolean", "default": false, "description": "Authenticated desktop supports interactive ask_user cards"},
                        "reasoning_effort": {"type":"string","enum":["auto","low","medium","high","xhigh","max"],"description":"Optional per-prompt selection; must be supported by selected model"},
                        "model": {"type": "string"},
                        "connection_id": {"type": "string"}
                    },
                    "required": ["text"]
                },
                "PermissionDecision": {
                    "type": "object",
                    "properties": {
                        "decision": {"type": "string", "enum": ["allow", "deny", "allow_always", "deny_always"]}
                    },
                    "required": ["decision"]
                }
            }
        },
        "paths": {
            "/execution/capabilities":{"get":{"summary":"Describe the actual restricted workspace tool capabilities","responses":{"200":{"description":"Workspace, availability, reason and tool schemas"}}}},
            "/execution/prepare":{"post":{"summary":"Freeze exact tool input for this caller and workspace; no execution","responses":{"200":{"description":"One-use operation ID and approval metadata"}}}},
            "/execution/{id}/run":{"post":{"summary":"Execute the exact unexpired frozen operation with explicit approve:true","responses":{"200":{"description":"Tool output, error flag, diff and changed files"}}}},
            "/execution/{id}/cancel":{"post":{"summary":"Cancel the exact caller-owned operation","responses":{"200":{"description":"Cancelled"}}}},
            "/health": {"get": {"summary": "Health check", "security": [], "responses": {"200": {"description": "OK"}}}},
            "/version": {"get": {"summary": "Server version", "security": [], "responses": {"200": {"description": "OK"}}}},
            "/openapi.json": {"get": {"summary": "OpenAPI description", "security": [], "responses": {"200": {"description": "OK"}}}},
            "/desktop/extensions/editor": {"post":{"summary":"List, read or update installed Markdown (administrator only)","responses":{"200":{"description":"Editor result"}}}},
            "/desktop/extensions": {"get":{"summary":"Plugin, skill, command and hook metadata (admin)","responses":{"200":{"description":"Extension settings"}}}},
            "/desktop/extensions/suggest": {"post":{"summary":"Request a tool-free Markdown draft from the selected API model (admin)","responses":{"200":{"description":"Draft only, no file changes"}}}},
            "/desktop/extensions/plugins": {"post":{"summary":"Browse, import disabled Markdown, enable, disable or confirm uninstall (admin)","responses":{"200":{"description":"Plugin operation result"},"400":{"description":"Invalid, busy or stale request"}}}},
            "/desktop/extensions/skills": {"post":{"summary":"Delete standalone SKILL.md with id, confirm and revision (admin); adjacent resources are preserved","responses":{"200":{"description":"Skill document deleted"},"400":{"description":"Invalid, busy or stale request"}}}},
            "/desktop/extensions/agent": {"put":{"summary":"Update global reasoning and context preferences (admin)","responses":{"200":{"description":"Saved settings"},"400":{"description":"Invalid request"}}}},
            "/desktop/extensions/hooks": {"post":{"summary":"Remove an existing hook after explicit confirmation (admin)","responses":{"200":{"description":"Saved settings"},"400":{"description":"Invalid or stale request"}}}},
            "/desktop/git/status": {"get":{"summary":"Read-only local desktop Git status, exact changed-file counts; admin loopback only","responses":{"200":{"description":"Branch and changed files"},"400":{"description":"Repository unavailable"},"403":{"description":"Local administrator required"}}}},
            "/desktop/git/compare": {"get":{"summary":"Compare committed HEAD against the existing local origin/main ref; never fetches","responses":{"200":{"description":"Changed files since local merge base"},"400":{"description":"Local base unavailable"}}}},
            "/desktop/git/diff": {"post":{"summary":"Read-only changed-file Git diff page (staged, working, untracked or local base); admin loopback only","responses":{"200":{"description":"Bounded unified diff page"},"400":{"description":"Invalid or unavailable changed path"},"403":{"description":"Local administrator required"}}}},
            "/desktop/usage": {"get":{"summary":"Retained local API usage metrics, not provider quota (admin)","responses":{"200":{"description":"Local counters"}}}},
            "/desktop/settings-import/preview": {"post":{"summary":"Preview allowlisted local Claude Code, Codex or Antigravity CLI settings; owner loopback only","responses":{"200":{"description":"Reviewable migration items and revision"},"403":{"description":"Local administrator required"}}}},
            "/desktop/settings-import/apply": {"post":{"summary":"Apply explicitly selected settings from an unchanged reviewed local preview","responses":{"200":{"description":"Per-item result"},"400":{"description":"Invalid or stale selection"},"403":{"description":"Local administrator required"}}}},
            "/desktop/notification-status": {"get":{"summary":"Local desktop notification metadata only (admin)","responses":{"200":{"description":"Opaque run IDs for current attention and completed tasks"},"403":{"description":"Local desktop admin required"}}}},
            "/desktop/preferences": {
                "get": {"summary":"Desktop preferences and workspace metadata (admin)", "responses":{"200":{"description":"Preferences"}}},
                "put": {"summary":"Replace desktop preferences (admin)", "responses":{"200":{"description":"Saved preferences"}}}
            },
            "/desktop/mcp": {
                "get":{"summary":"Read private local MCP stdio settings and revision (admin)","responses":{"200":{"description":"Server configurations and workspace availability"}}},
                "put":{"summary":"Replace MCP settings with current revision and exact confirmed_removals IDs (admin)","responses":{"200":{"description":"Saved settings"},"400":{"description":"Invalid, busy, unconfirmed or stale configuration"}}}
            },
            "/desktop/mcp/health":{"get":{"summary":"Inspect MCP availability without executing any process (admin)","responses":{"200":{"description":"Static server health; executed is false"}}}},
            "/desktop/mcp/{id}":{"delete":{"summary":"Remove MCP configuration with confirm=id and current revision (admin)","responses":{"200":{"description":"Remaining configuration"},"400":{"description":"Invalid, unconfirmed or stale request"}}}},
            "/desktop/mcp/import-preview":{"post":{"summary":"Preview pasted Claude Code JSON or Codex TOML without execution (local admin)","responses":{"200":{"description":"Disabled candidates and skipped entry IDs"}}}},
            "/desktop/mcp/test/{id}/cancel":{"post":{"summary":"Cancel the exact active discovery request (local admin)","responses":{"200":{"description":"Cancellation requested"}}}},
            "/desktop/mcp/test":{"post":{"summary":"Explicitly discover tools, resources and prompts from the confirmed saved MCP server (local admin)","responses":{"200":{"description":"Discovered tools"},"400":{"description":"Configuration or discovery failed"}}}},
            "/models": {"get": {"summary": "Configured models without secrets", "responses": {"200": {"description": "OK"}, "401": {"description": "Unauthorized"}}}},
            "/desktop/connections": {"get":{"summary":"List editable connection metadata (administrator only; no secrets)","responses":{"200":{"description":"OK"}}},"post": {"summary": "Create API connection in secure local vault (administrator only; never returns credentials)", "responses": {"201": {"description":"Created"}, "400": {"description":"Invalid request"}, "403":{"description":"Administrator required"}}}},
            "/desktop/connections/discover": {"post":{"summary":"Preview provider models without saving credentials or connection metadata (native local administrator only)","responses":{"200":{"description":"Sanitized list of model IDs and optional display names, or failure code"},"400":{"description":"Invalid discovery form"},"401":{"description":"Unauthorized"},"403":{"description":"Local native administrator required"}}}},
            "/desktop/connections/{id}": {"put":{"summary":"Edit connection metadata and optionally replace API key (administrator only)","responses":{"200":{"description":"Updated"}}},"delete":{"summary":"Remove exact confirmed API-key connection only (writable local administrator); preserve sessions, no automatic alternate account","responses":{"200":{"description":"Removed; cleanup_pending reports keyring cleanup"},"400":{"description":"Invalid confirmation, changed profile, active lease or unsupported account"},"403":{"description":"Writable local administrator required"}}}},
            "/desktop/connections/{id}/activate": {"post":{"summary":"Activate saved connection (administrator only)","responses":{"200":{"description":"OK"}}}},
            "/desktop/connections/{id}/test": {"post":{"summary":"Read-only provider model discovery (no inference; administrator only)","responses":{"200":{"description":"Sanitized verification result"}}}},
            "/sessions": {
                "get": {
                    "summary": "List sessions",
                    "parameters": [
                        {"name": "archived", "in": "query", "schema": {"type": "boolean"}},
                        {"name": "workspace","in":"query","schema":{"type":"string","enum":["current"]}}
                    ],
                    "responses": {"200": {"description": "OK"}}
                },
                "post": {
                    "summary": "Create session",
                    "requestBody": {"required": false, "content": {"application/json": {"schema": {"type": "object", "properties": {"name": {"type": "string"}, "model": {"type": "string"}, "connection_id": {"type": "string"}}}}}},
                    "responses": {"201": {"description": "Created"}, "400": {"description": "Invalid"}}
                }
            },
            "/sessions/{id}": {
                "patch": {
                    "summary":"Rename, pin, archive or restore a session (admin)",
                    "parameters":[{"name":"id","in":"path","required":true,"schema":{"type":"string"}}],
                    "requestBody":{"required":true,"content":{"application/json":{"schema":{"type":"object","additionalProperties":false,"minProperties":1,"properties":{"name":{"type":["string","null"],"maxLength":120},"pinned":{"type":"boolean"},"archived":{"type":"boolean"}}}}}},
                    "responses":{"200":{"description":"Updated session metadata"},"400":{"description":"Invalid settings"},"403":{"description":"Admin required"},"404":{"description":"Not found"},"409":{"description":"Session running"}}
                },
                "get": {
                    "summary": "Session detail with messages, cost and context",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "responses": {"200": {"description": "OK"}, "404": {"description": "Not found"}}
                }
            },
            "/sessions/{id}/fork": {
                "post": {
                    "summary": "Fork an idle session (admin)",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "responses": {"201": {"description": "Created"}, "400": {"description": "Session busy"}, "403": {"description": "Admin required"}}
                }
            },
            "/sessions/{id}/messages": {
                "get": {
                    "summary": "Message history",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "responses": {"200": {"description": "OK"}}
                },
                "post": {
                    "summary": "Send a prompt",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "requestBody": {"required": true, "content": {"application/json": {"schema": {"$ref": "#/components/schemas/PromptRequest"}}}},
                    "responses": {"202": {"description": "Accepted"}, "409": {"description": "Already running"}}
                }
            },
            "/sessions/{id}/compact": {"post":{"summary":"Compact active context; preserve transcript (admin)","responses":{"200":{"description":"Compacted message count"},"400":{"description":"Session busy or unavailable"}}}},
            "/sessions/{id}/cancel": {
                "post": {
                    "summary": "Cancel the active generation",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "responses": {"200": {"description": "OK"}}
                }
            },
            "/sessions/{id}/events": {
                "get": {
                    "summary": "Server-Sent Events stream",
                    "description": "Events: text_delta, reasoning_delta, tool_start, tool_output, tool_result, permission_request, question_request, question_resolved, metrics, message_complete, notice, error, finished. Supports Last-Event-ID or ?since=N.",
                    "parameters": [
                        {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}},
                        {"name": "since", "in": "query", "schema": {"type": "integer"}}
                    ],
                    "responses": {"200": {"description": "text/event-stream"}}
                }
            },
            "/sessions/{id}/tools": {
                "get": {
                    "summary": "Tool state, permission rules and access limits",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "responses": {"200": {"description": "OK"}}
                }
            },
            "/sessions/{id}/model": {
                "post": {
                    "summary": "Select the session model",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "properties": {"model": {"type": "string"}, "connection_id": {"type": "string"}}, "required": ["model"]}}}},
                    "responses": {"200": {"description": "OK"}}
                }
            },
            "/sessions/{id}/questions/{request_id}": {
                "post": {
                    "summary": "Answer one pending clarification (desktop administrator only; not a permission grant)",
                    "parameters": [
                        {"name":"id","in":"path","required":true,"schema":{"type":"string"}},
                        {"name":"request_id","in":"path","required":true,"schema":{"type":"string"}}
                    ],
                    "requestBody":{"required":true,"content":{"application/json":{"schema":{"type":"object","additionalProperties":false,"required":["prompt_id"],"properties":{
                        "prompt_id":{"type":"string"},"option_index":{"type":"integer","minimum":0,"maximum":4},"text":{"type":"string","minLength":1,"maxLength":2000}
                    },"oneOf":[{"required":["option_index"]},{"required":["text"]}]}}}},
                    "responses":{"200":{"description":"Answer accepted once"},"400":{"description":"Invalid answer"},"403":{"description":"Administrator required"},"404":{"description":"Question not pending in this run"}}
                }
            },
            "/sessions/{id}/permissions/{request_id}": {
                "post": {
                    "summary": "Resolve a pending tool permission request",
                    "parameters": [
                        {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}},
                        {"name": "request_id", "in": "path", "required": true, "schema": {"type": "string"}}
                    ],
                    "requestBody": {"required": true, "content": {"application/json": {"schema": {"$ref": "#/components/schemas/PermissionDecision"}}}},
                    "responses": {"200": {"description": "OK"}, "403": {"description": "Device lacks consent or administrator access"}, "404": {"description": "Unknown request"}}
                }
            },
            "/tasks": {
                "get": {"summary": "List background tasks (admin)", "responses": {"200": {"description": "OK"}}},
                "post": {
                    "summary": "Start a background task (admin)",
                    "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "properties": {"prompt": {"type": "string"}, "mode": {"type": "string", "enum": ["plan", "auto"]}}, "required": ["prompt"]}}}},
                    "responses": {"202": {"description": "Accepted"}}
                }
            },
            "/tasks/{id}/logs": {
                "get": {
                    "summary": "Read background task logs (admin)",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "responses": {"200": {"description": "OK"}}
                }
            },
            "/tasks/{id}/stop": {
                "post": {
                    "summary": "Stop a background task (admin)",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "responses": {"200": {"description": "OK"}}
                }
            },
            "/tasks/{id}/queue": {
                "post": {
                    "summary": "Queue a follow-up background task message (admin)",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}}}},
                    "responses": {"200": {"description": "OK"}}
                }
            },
            "/devices": {
                "get": {"summary": "List paired devices (admin)", "responses": {"200": {"description": "OK"}}}
            },
            "/devices/pairing": {
                "post": {"summary": "Create a one-time pairing code (admin)", "responses": {"201": {"description": "Created"}}}
            },
            "/devices/pair": {
                "post": {
                    "summary": "Pair a device with a one-time code (public)",
                    "security": [],
                    "requestBody": {"required": true, "content": {"application/json": {"schema": {"type": "object", "properties": {"name": {"type": "string"}, "code": {"type": "string"}}, "required": ["name", "code"]}}}},
                    "responses": {"201": {"description": "Pending approval"}}
                }
            },
            "/devices/me": {
                "get": {"summary": "Device approval status", "responses": {"200": {"description": "OK"}}}
            },
            "/devices/{id}/approve": {
                "post": {
                    "summary": "Approve a pending device (admin)",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "requestBody": {"required": false, "content": {"application/json": {"schema": {"type": "object", "properties": {"allow_files": {"type": "boolean"}}}}}},
                    "responses": {"200": {"description": "OK"}}
                }
            },
            "/devices/{id}": {
                "delete": {
                    "summary": "Revoke a device (admin)",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "responses": {"200": {"description": "OK"}}
                }
            }
        }
    })
}

/// Runs the local HTTP API until interrupted.
pub async fn run(options: ServerOptions) -> Result<()> {
    if !options.host.is_loopback() {
        return Err(AccordError::invalid(
            "The API binds only to loopback addresses (127.0.0.1 or ::1)",
        ));
    }
    let token = options
        .token
        .filter(|token| !token.trim().is_empty())
        .unwrap_or_else(|| format!("{}{}", random_hex(), random_hex()));
    if token.len() < 16 {
        return Err(AccordError::invalid(
            "API token must contain at least 16 characters",
        ));
    }
    let platform =
        Arc::new(Platform::open(options.storage.clone(), options.cwd, options.access).await?);
    // The path is canonicalized by Platform::open. Never import the legacy
    // global devices.json because its tokens/codes have no workspace consent.
    let workspace = aws_lc_rs::digest::digest(
        &aws_lc_rs::digest::SHA256,
        platform.cwd.as_os_str().as_encoded_bytes(),
    );
    let devices_path = platform.storage.join(format!(
        "devices-workspace-{}.json",
        hex(workspace.as_ref())
    ));
    let (shutdown, _) = watch::channel(false);
    let state = Arc::new(AppState {
        execution_only: options.execution_only,
        execution: Default::default(),
        mcp_tests: Default::default(),
        oauth_local: options.host.is_loopback(),
        oauth_pending: tokio::sync::Mutex::new(None),
        plan_pending: tokio::sync::Mutex::new(None),
        harnesses: super::harness::Harnesses::new(options.host.is_loopback()),
        platform,
        admin_token_hash: hash_token(&token),
        devices_path,
        max_body: MAX_BODY_BYTES,
        shutdown,
        active_requests: Arc::new(AtomicUsize::new(0)),
        drained: Arc::new(Notify::new()),
    });
    let address = SocketAddr::new(options.host, options.port);
    let listener = TcpListener::bind(address)
        .await
        .map_err(|error| AccordError::invalid(format!("Cannot bind API server: {error}")))?;
    let local = listener
        .local_addr()
        .map_err(|_| AccordError::invalid("Cannot read server address"))?;
    println!("ACCORDCODE_SERVER_URL=http://{local}");
    println!("ACCORDCODE_SERVER_TOKEN={token}");
    let _ = std::io::stdout().flush();

    let accept_state = Arc::clone(&state);
    let mut shutdown_rx = state.shutdown.subscribe();
    let mut tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    loop {
        tokio::select! {
            _ = shutdown_signal() => {
                break;
            }
            _ = shutdown_rx.changed() => {
                break;
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _peer)) => {
                        let state = Arc::clone(&accept_state);
                        tasks.retain(|task| !task.is_finished());
                        tasks.push(tokio::spawn(async move {
                            let io = TokioIo::new(stream);
                            let service = service_fn(move |req| handle(req, Arc::clone(&state)));
                            let _ = http1::Builder::new()
                                .keep_alive(true)
                                .serve_connection(io, service)
                                .await;
                        }));
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                }
            }
        }
    }
    state.harnesses.shutdown().await;
    state.platform.shutdown().await;
    let _ = state.shutdown.send(true);
    let deadline = Instant::now() + Duration::from_secs(3);
    while state.active_requests.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
        let notified = state.drained.notified();
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
    for task in tasks {
        task.abort();
    }
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                match terminate.as_mut() {
                    Some(signal) => { signal.recv().await; }
                    None => std::future::pending::<()>().await,
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

pub fn parse_options(args: &[String]) -> Result<ServerOptions> {
    let mut storage = None;
    let mut cwd = None;
    let mut host = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut port = 8787u16;
    let mut token = std::env::var("ACCORDCODE_API_TOKEN").ok();
    let mut access = ToolAccess {
        sandbox: Some(crate::tools::Sandbox::WorkspaceWrite),
        ..Default::default()
    };
    let mut sandbox_explicit = false;
    let mut execution_only = false;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        let (key, inline) = match arg.split_once('=') {
            Some((key, value)) => (key, Some(value.to_owned())),
            None => (arg, None),
        };
        let mut value = || -> Result<String> {
            if let Some(value) = inline.clone() {
                return Ok(value);
            }
            index += 1;
            args.get(index)
                .cloned()
                .ok_or_else(|| AccordError::invalid(format!("{key} requires a value")))
        };
        match key {
            "--help" | "-h" => {
                println!("{}", usage());
                return Err(AccordError::invalid("__help__"));
            }
            "--host" => {
                let raw = value()?;
                host = match raw.as_str() {
                    "localhost" => IpAddr::V4(Ipv4Addr::LOCALHOST),
                    _ => raw
                        .parse::<IpAddr>()
                        .map_err(|_| AccordError::invalid("--host expects an IP address"))?,
                };
            }
            "--port" => {
                port = value()?
                    .parse::<u16>()
                    .map_err(|_| AccordError::invalid("--port expects 0–65535"))?;
            }
            "--token" => token = Some(value()?),
            "--token-file" => {
                let path = value()?;
                let text = fs::read_to_string(&path)
                    .map_err(|_| AccordError::invalid("Cannot read --token-file"))?;
                token = Some(text.trim().to_owned());
            }
            "--storage" => storage = Some(PathBuf::from(value()?)),
            "--cwd" => cwd = Some(PathBuf::from(value()?)),
            "--sandbox" => {
                sandbox_explicit = true;
                access.sandbox = Some(match value()?.as_str() {
                    "read-only" => crate::tools::Sandbox::ReadOnly,
                    "workspace-write" => crate::tools::Sandbox::WorkspaceWrite,
                    _ => {
                        return Err(AccordError::invalid(
                            "--sandbox expects read-only or workspace-write",
                        ));
                    }
                });
            }
            "--full-access" if inline.is_none() => access.full_access = true,
            "--execution-only" if inline.is_none() => execution_only = true,
            "--no-network" => access.no_network = true,
            "--desktop-environment" => access.desktop_environment = true,
            "--host-environment" => access.host_environment = true,
            "--add-dir" => {
                let raw = value()?;
                access.extra_dirs.push(PathBuf::from(raw));
            }
            other => {
                return Err(AccordError::invalid(format!(
                    "Unknown serve option: {other}. Use --help"
                )));
            }
        }
        index += 1;
    }
    if (access.host_environment || access.desktop_environment) && !host.is_loopback() {
        return Err(AccordError::invalid(
            "Local desktop/host environment requires loopback server binding",
        ));
    }
    if access.full_access {
        if sandbox_explicit
            || access.no_network
            || !access.extra_dirs.is_empty()
            || !host.is_loopback()
        {
            return Err(AccordError::invalid(
                "--full-access is local owner only and conflicts with --sandbox, --no-network and --add-dir",
            ));
        }
        access.sandbox = None;
    }
    if execution_only
        && (access.full_access
            || access.host_environment
            || access.desktop_environment
            || !access.extra_dirs.is_empty())
    {
        return Err(AccordError::invalid(
            "Execution-only mode cannot expose full access, host environment or extra directories",
        ));
    }
    Ok(ServerOptions {
        execution_only,
        storage: storage.unwrap_or(crate::terminal::default_storage()?),
        cwd: cwd.unwrap_or(
            std::env::current_dir()
                .map_err(|_| AccordError::invalid("Cannot resolve current directory"))?,
        ),
        host,
        port,
        token,
        access,
    })
}

pub fn usage() -> &'static str {
    "Usage: accordcode serve [options]
Starts the local HTTP API on loopback (default 127.0.0.1:8787).
Options:
  --host 127.0.0.1|::1       Loopback bind address (non-loopback rejected)
  --port PORT                Port (0 selects an ephemeral port)
  --token TOKEN              Bearer token (or ACCORDCODE_API_TOKEN; generated if omitted)
  --token-file PATH          Read bearer token from a private file
  --storage DIR              Storage directory (default ACCORDCODE_STORAGE)
  --cwd DIR                  Workspace directory (isolated default workspace)
  --sandbox read-only|workspace-write  Tool sandbox (default workspace-write)
  --full-access              DANGER: local owner opt-in, all user files/network; routine local inspection/edits run directly; risky, unknown and outside-project actions require one-time confirmation. Separate private history; pairing disabled.
  --add-dir DIR              Additional authorized directory (repeatable)
  --execution-only          No chat/provider/UI routes; local workspace tool broker and owner management only
  --no-network               Disable web tools and isolate shell networking
  --desktop-environment      Local Desktop user PATH (no credentials)
  --host-environment         Explicit owner grant for compatible shell environment and SSH-agent
Endpoints: /api/v1/health, /api/v1/version, /api/v1/openapi.json, /api/v1/models,
  /api/v1/sessions, /api/v1/sessions/{id}/messages, /events, /cancel, /tools,
  /permissions/{request_id}, /api/v1/tasks, /api/v1/devices, and the Web UI at /."
}

/// CLI entrypoint for `accordcode serve`.
pub async fn command(args: &[String]) -> Result<()> {
    let options = match parse_options(args) {
        Ok(options) => options,
        Err(error) if error.message == "__help__" => return Ok(()),
        Err(error) => return Err(error),
    };
    run(options).await
}

#[cfg(test)]
mod connection_edit_tests {
    use super::*;
    use accordcode_domain::{Auth, ClientProfile, ConnectionProfile, SecretRef};
    use std::collections::BTreeMap;

    fn example_profile() -> ConnectionProfile {
        ConnectionProfile {
            id: "fixture".to_owned().try_into().unwrap(),
            name: "DeepSeek".into(),
            base_url: "https://api.deepseek.com".into(),
            protocol: ApiProtocol::OpenAiChatCompletions,
            client_profile: ClientProfile::Default,
            auth: Auth::ApiKey(SecretRef::try_from("fixture".to_owned()).unwrap()),
            model_ids: vec!["deepseek-flash".into()],
            headers: BTreeMap::new(),
            model_cache: None,
        }
    }
    fn form(url: &str, key: Option<&str>) -> Value {
        let mut value = json!({"name":"DeepSeek updated","base_url":url,"protocol":"open_ai_chat_completions","model_ids":["deepseek-flash"]});
        if let Some(key) = key {
            value["api_key"] = json!(key);
        }
        value
    }
    #[test]
    fn edit_form_key_origin_and_validation() {
        let old = example_profile();
        let input = parse_connection(form("https://api.deepseek.com/v1", None), true)
            .ok()
            .unwrap();
        let edited = edit_connection_profile(&old, &input).unwrap();
        assert_eq!(edited.id, old.id);
        assert_eq!(edited.auth, old.auth);
        assert_eq!(edited.base_url, "https://api.deepseek.com/v1");
        let input = parse_connection(form("https://api.deepseek.com/v1", Some("")), true)
            .ok()
            .unwrap();
        assert!(input.key.is_none());
        assert!(parse_connection(form("https://api.deepseek.com", None), false).is_err());
        assert!(parse_connection(form("https://api.deepseek.com", Some("bad key")), true).is_err());
        let moved = parse_connection(form("https://other.invalid/v1", None), true)
            .ok()
            .unwrap();
        assert!(edit_connection_profile(&old, &moved).is_err());
        let moved = parse_connection(
            form("https://other.invalid/v1", Some("dummy-test-only-key")),
            true,
        )
        .ok()
        .unwrap();
        assert!(edit_connection_profile(&old, &moved).is_ok());
        let mut custom = old.clone();
        custom
            .headers
            .insert("x-custom".into(), "dummy-private".into());
        assert!(edit_connection_profile(&custom, &moved).is_err());
        assert!(connection_id("../secret").is_err());
        assert!(connection_id("test_123").is_ok());
    }
    #[derive(Default)]
    struct PreviewVault(std::sync::Mutex<std::collections::HashMap<SecretRef, SecretValue>>);
    impl accordcode_domain::SecretStore for PreviewVault {
        fn read(&self, id: &SecretRef) -> Result<Option<SecretValue>> {
            self.0
                .lock()
                .unwrap()
                .get(id)
                .map(|key| SecretValue::from_bytes(key.expose().to_vec()))
                .transpose()
        }
        fn write(&self, id: &SecretRef, key: &SecretValue) -> Result<()> {
            self.0
                .lock()
                .unwrap()
                .insert(id.clone(), SecretValue::from_bytes(key.expose().to_vec())?);
            Ok(())
        }
        fn delete(&self, id: &SecretRef) -> Result<()> {
            self.0.lock().unwrap().remove(id);
            Ok(())
        }
    }

    #[tokio::test]
    async fn preview_stored_credentials_are_bound_to_exact_saved_endpoint_and_protocol() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // Isolated fixture keyring, no OS/user credentials.
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(
            accordcode_connections::FileConnectionStore::open(
                temp.path().join("store"),
                PreviewVault::default(),
            )
            .unwrap(),
        );
        let provider = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/tenant/v1", provider.local_addr().unwrap());
        let other = format!("http://{}/other/v1", provider.local_addr().unwrap());
        let key = SecretValue::from_bytes(b"saved-preview-key".to_vec()).unwrap();
        let saved = store
            .create(
                "Saved".into(),
                base.clone(),
                ApiProtocol::OpenAiChatCompletions,
                vec!["saved-model".into()],
                &key,
            )
            .unwrap();
        let mut profile = saved.profile;
        profile
            .headers
            .insert("X-Custom".into(), "stored-secret-header".into());
        store
            .edit_if_current(&store.get(&profile.id).unwrap().unwrap(), &profile, None)
            .unwrap();
        let id = profile.id.clone();
        let form = |url: &str, protocol: &str, key: Option<&str>| {
            let mut value = json!({"name":"Preview","base_url":url,"protocol":protocol,"profile_id":id.as_str()});
            if let Some(key) = key {
                value["api_key"] = json!(key);
            }
            parse_discovery(value).ok().unwrap()
        };
        let (input, idarg) = form(&other, "open_ai_chat_completions", None);
        assert_eq!(
            run_connection_discovery(store.clone(), input, idarg).await,
            discovery_result("key_required")
        );
        let (input, idarg) = form(&base, "anthropic_messages", None);
        assert_eq!(
            run_connection_discovery(store.clone(), input, idarg).await,
            discovery_result("key_required")
        );
        let worker = tokio::spawn(async move {
            for (path, key, custom) in [
                ("/tenant/v1/models", "saved-preview-key", true),
                ("/other/v1/models", "new-preview-key", false),
            ] {
                let (mut sock, _) = provider.accept().await.unwrap();
                let mut bytes = Vec::new();
                while !bytes.ends_with(b"\r\n\r\n") {
                    bytes.push(sock.read_u8().await.unwrap());
                    assert!(bytes.len() < 8192);
                }
                let data = String::from_utf8(bytes).unwrap();
                assert!(data.starts_with(&format!("GET {path} ")));
                assert!(
                    data.to_ascii_lowercase()
                        .contains(&format!("authorization: bearer {key}\r\n"))
                );
                assert_eq!(
                    data.to_ascii_lowercase()
                        .contains("x-custom: stored-secret-header"),
                    custom
                );
                let body = r#"{"data":[{"id":"model","display_name":"stored-secret-header"}]}"#;
                sock.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            }
        });
        let (input, idarg) = form(&base, "open_ai_chat_completions", None);
        let actual = run_connection_discovery(store.clone(), input, idarg).await;
        assert_eq!(
            actual,
            json!({"ok":true,"models":[{"id":"model","display_name":null}]})
        );
        let (input, idarg) = form(&other, "open_ai_chat_completions", Some("new-preview-key"));
        assert_eq!(
            run_connection_discovery(store.clone(), input, idarg).await["ok"],
            true
        );
        worker.await.unwrap();
        let lease = store.acquire(&id).unwrap();
        assert_eq!(lease.profile().base_url, base);
        assert_eq!(lease.profile().model_ids, ["saved-model"]);
        assert_eq!(lease.secret().expose(), b"saved-preview-key");
    }

    #[test]
    fn discovery_diagnostics_do_not_forward_untrusted_message() {
        for (message, code) in [
            ("API key rejected (ключ отклонён)", "unauthorized"),
            ("/models is not supported here", "models_unsupported"),
            (
                "Provider endpoint path does not match the selected API protocol",
                "invalid_endpoint",
            ),
            ("DNS lookup failed for provider", "dns"),
            ("TLS connection failed during model discovery", "tls"),
            (
                "Service request timed out during model discovery",
                "timeout",
            ),
            ("Service unavailable during model discovery", "unreachable"),
            ("arbitrary provider secret text", "provider_error"),
        ] {
            assert_eq!(
                discovery_failure_code(&AccordError {
                    kind: ErrorKind::Transport,
                    message: message.to_owned()
                }),
                code
            );
        }
    }
}

#[cfg(test)]
mod full_access_launch_tests {
    use super::*;
    #[test]
    fn full_access_requires_owner_launch_flag_and_is_order_independent() {
        let parse =
            |args: &[&str]| parse_options(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let normal = parse(&[]).unwrap();
        assert!(!normal.access.full_access && normal.access.sandbox.is_some());
        let full = parse(&["--full-access"]).unwrap();
        assert!(full.access.full_access && full.access.sandbox.is_none());
        for forbidden in [
            vec!["--full-access", "--no-network"],
            vec!["--no-network", "--full-access"],
            vec!["--full-access", "--sandbox=read-only"],
            vec!["--sandbox=workspace-write", "--full-access"],
            vec!["--full-access", "--host=0.0.0.0"],
            vec!["--full-access", "--add-dir=/tmp/project"],
            vec!["--full-access=false"],
            vec!["--desktop-environment", "--host=0.0.0.0"],
            vec!["--host-environment", "--host=0.0.0.0"],
        ] {
            assert!(parse(&forbidden).is_err(), "{forbidden:?}");
        }
        let remote = full.access.restricted_for_remote_or_plan(false);
        let plan = full.access.restricted_for_remote_or_plan(true);
        assert!(!remote.full_access && remote.no_network && remote.sandbox.is_some());
        assert!(!plan.full_access && plan.no_network && plan.read_only());
    }
}
