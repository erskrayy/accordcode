//! Explicitly approved MCP operations. Fresh isolated sessions; never retry an uncertain call.
use std::{
    collections::HashSet,
    fs::File,
    io::Read,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use accordcode_domain::{AccordError, Cancellation, ErrorKind, Result};
use nix::{
    fcntl::{OFlag, openat, renameat},
    sys::stat::Mode,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

const MAX_FRAME: usize = 256 * 1024;
const MAX_CONFIG: usize = 64 * 1024;
static OPERATIONS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub id: String,
    #[serde(default)]
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_ref: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Servers {
    pub servers: Vec<Server>,
}

fn invalid() -> AccordError {
    AccordError::invalid(
        "Invalid MCP configuration: up to 16 unique IDs, absolute executable paths or HTTPS/loopback HTTP endpoints, bounded arguments, no credential values",
    )
}

fn storage_error() -> AccordError {
    AccordError {
        kind: ErrorKind::Storage,
        message: "Cannot read or save private MCP configuration".into(),
    }
}

pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn endpoint(raw: &str) -> Option<url::Url> {
    if raw.len() > 4096 || raw.chars().any(char::is_control) {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let loopback = match url.host()? {
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
        url::Host::Domain(name) => name == "localhost",
    };
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return None;
    }
    Some(url)
}

fn credential_arg(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    [
        "--token",
        "--api-key",
        "--apikey",
        "--password",
        "--secret",
        "authorization:",
        "bearer ",
        "api_key=",
        "token=",
        "password=",
        "secret=",
        "${",
        "$(",
    ]
    .iter()
    .any(|v| lower.contains(v))
        || ["sk-", "ghp_", "github_pat_", "xoxb-"]
            .iter()
            .any(|v| lower.starts_with(v))
}

impl Server {
    pub fn target(&self) -> &str {
        self.url.as_deref().unwrap_or(&self.command)
    }
}

fn private_directory(path: &Path) -> Result<File> {
    let parent = path.parent().ok_or_else(storage_error)?;
    let mut dir =
        File::open(if parent.is_absolute() { "/" } else { "." }).map_err(|_| storage_error())?;
    for part in parent.components() {
        match part {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => {
                dir = openat(
                    &dir,
                    name,
                    OFlag::O_RDONLY
                        | OFlag::O_DIRECTORY
                        | OFlag::O_NOFOLLOW
                        | OFlag::O_NONBLOCK
                        | OFlag::O_CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|_| storage_error())?
                .into();
            }
            _ => return Err(storage_error()),
        }
    }
    let meta = dir.metadata().map_err(|_| storage_error())?;
    if !meta.is_dir() || meta.uid() != nix::unistd::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
        return Err(storage_error());
    }
    Ok(dir)
}

impl Servers {
    pub fn validate(&self) -> Result<()> {
        let mut ids = HashSet::new();
        if self.servers.len() > 16
            || self.servers.iter().any(|s| {
                !valid_id(&s.id)
                    || !ids.insert(&s.id)
                    || match &s.url {
                        Some(url) => {
                            !s.command.is_empty()
                                || !s.args.is_empty()
                                || endpoint(url).is_none()
                                || s.bearer_ref
                                    .as_ref()
                                    .is_some_and(|r| !r.starts_with("mcp-") || !valid_id(r))
                        }
                        None => {
                            s.bearer_ref.is_some()
                                || !Path::new(&s.command).is_absolute()
                                || Path::new(&s.command).components().any(|part| {
                                    matches!(
                                        part,
                                        std::path::Component::ParentDir
                                            | std::path::Component::CurDir
                                    )
                                })
                                || crate::tools::requests_privilege_escalation(&s.command)
                                || s.args
                                    .iter()
                                    .any(|a| crate::tools::requests_privilege_escalation(a))
                                || s.command.len() > 4096
                                || s.command.chars().any(char::is_control)
                                || s.args.len() > 32
                                || s.args.iter().any(|arg| {
                                    arg.len() > 2048 || arg.chars().any(char::is_control)
                                })
                                || s.args.iter().any(|arg| credential_arg(arg))
                        }
                    }
            })
            || serde_json::to_vec(self).map_err(|_| invalid())?.len() > MAX_CONFIG
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::load_from(
            &private_directory(path)?,
            path.file_name().ok_or_else(storage_error)?,
        )
    }

    fn load_from(dir: &File, name: &std::ffi::OsStr) -> Result<Self> {
        let file: File = match openat(
            dir,
            name,
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
            Mode::empty(),
        ) {
            Ok(file) => file.into(),
            Err(nix::errno::Errno::ENOENT) => return Ok(Self::default()),
            Err(_) => return Err(storage_error()),
        };
        let meta = file.metadata().map_err(|_| storage_error())?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != nix::unistd::geteuid().as_raw()
            || meta.mode() & 0o077 != 0
            || meta.len() > MAX_CONFIG as u64
        {
            return Err(storage_error());
        }
        let mut bytes = vec![];
        file.take(MAX_CONFIG as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| storage_error())?;
        if bytes.len() > MAX_CONFIG {
            return Err(storage_error());
        }
        let doc: Self = serde_json::from_slice(&bytes).map_err(|_| storage_error())?;
        doc.validate()?;
        Ok(doc)
    }

    #[cfg(test)]
    pub fn save(&self, path: &Path) -> Result<()> {
        self.save_checked(path, None, &[])
    }

    pub fn revision(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self).map_err(|_| invalid())?;
        Ok(
            aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &bytes)
                .as_ref()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        )
    }

    pub fn save_checked(
        &self,
        path: &Path,
        expected_revision: Option<&str>,
        confirmed_removals: &[String],
    ) -> Result<()> {
        self.validate()?;
        let tx = LockedMcp::lock(path)?;
        let previous = tx.load()?;
        let revision = previous.revision()?;
        if expected_revision.is_some_and(|value| value != revision)
            || (expected_revision.is_none() && !previous.servers.is_empty() && previous != *self)
        {
            return Err(AccordError::invalid(
                "MCP settings changed. Refresh and retry with the current revision.",
            ));
        }
        let removed: HashSet<&str> = previous
            .servers
            .iter()
            .filter(|old| !self.servers.iter().any(|new| new.id == old.id))
            .map(|s| s.id.as_str())
            .collect();
        let confirmed: HashSet<&str> = confirmed_removals.iter().map(String::as_str).collect();
        if removed != confirmed || confirmed.len() != confirmed_removals.len() {
            return Err(AccordError::invalid(
                "Explicitly confirm every MCP server removal by ID.",
            ));
        }
        for old in &previous.servers {
            if old.url.is_some()
                && !self
                    .servers
                    .iter()
                    .any(|new| new.id == old.id && new.url == old.url)
                && crate::mcp_auth::has_pending_for(&tx, &previous, old)?
            {
                return Err(AccordError::invalid(
                    "Clean inactive keyring entries in native Settings before editing or deleting this server",
                ));
            }
            if old.bearer_ref.is_some()
                && !self.servers.iter().any(|new| {
                    new.id == old.id && new.url == old.url && new.bearer_ref == old.bearer_ref
                })
            {
                return Err(AccordError::invalid(
                    "Remove authentication in native Settings before editing or deleting this server",
                ));
            }
        }
        for new in &self.servers {
            if new.bearer_ref.is_some()
                && !previous.servers.iter().any(|old| {
                    old.id == new.id && old.url == new.url && old.bearer_ref == new.bearer_ref
                })
            {
                return Err(AccordError::invalid(
                    "MCP authentication can only be changed in native Settings",
                ));
            }
            if new.enabled
                && !previous.servers.iter().any(|old| {
                    let mut old = old.clone();
                    old.enabled = true;
                    old == *new
                })
            {
                return Err(AccordError::invalid(
                    "Save new or edited MCP servers disabled before enabling",
                ));
            }
        }
        if previous == *self {
            return Ok(());
        }
        tx.write(self)
    }
}

/// One pinned, owner-private directory and lock for both config and auth journal.
/// No path-based re-open between revision validation and atomic commit.
pub(crate) struct LockedMcp {
    dir: File,
    name: std::ffi::OsString,
    _lock: nix::fcntl::Flock<File>,
}
impl LockedMcp {
    pub(crate) fn lock(path: &Path) -> Result<Self> {
        let dir = private_directory(path)?;
        let name = path.file_name().ok_or_else(storage_error)?.to_owned();
        let lock = path.with_extension("lock");
        let file: File = openat(
            &dir,
            lock.file_name().ok_or_else(storage_error)?,
            OFlag::O_CREAT
                | OFlag::O_WRONLY
                | OFlag::O_NOFOLLOW
                | OFlag::O_NONBLOCK
                | OFlag::O_CLOEXEC,
            Mode::S_IRUSR | Mode::S_IWUSR,
        )
        .map_err(|_| storage_error())?
        .into();
        let meta = file.metadata().map_err(|_| storage_error())?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != nix::unistd::geteuid().as_raw()
            || meta.mode() & 0o077 != 0
        {
            return Err(storage_error());
        }
        let lock = nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusiveNonblock)
            .map_err(|_| AccordError::invalid("MCP settings are busy. Refresh and retry."))?;
        Ok(Self {
            dir,
            name,
            _lock: lock,
        })
    }
    pub(crate) fn directory_path(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.dir.as_raw_fd()))
    }
    pub(crate) fn identity(&self) -> Result<[u8; 16]> {
        let m = self.dir.metadata().map_err(|_| storage_error())?;
        let mut key = [0; 16];
        key[..8].copy_from_slice(&m.dev().to_be_bytes());
        key[8..].copy_from_slice(&m.ino().to_be_bytes());
        Ok(key)
    }
    pub(crate) fn load(&self) -> Result<Servers> {
        Servers::load_from(&self.dir, &self.name)
    }
    pub(crate) fn write(&self, doc: &Servers) -> Result<()> {
        doc.validate()?;
        self.write_json(&self.name, doc)
    }
    pub(crate) fn read_journal<T: serde::de::DeserializeOwned>(&self) -> Result<Option<T>> {
        let file: File = match openat(
            &self.dir,
            "mcp-auth-cleanup.json",
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
            Mode::empty(),
        ) {
            Ok(f) => f.into(),
            Err(nix::errno::Errno::ENOENT) => return Ok(None),
            Err(_) => return Err(storage_error()),
        };
        let m = file.metadata().map_err(|_| storage_error())?;
        if !m.is_file()
            || m.nlink() != 1
            || m.uid() != nix::unistd::geteuid().as_raw()
            || m.mode() & 0o077 != 0
            || m.len() > MAX_CONFIG as u64
        {
            return Err(storage_error());
        }
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| storage_error())?;
        if bytes.len() > MAX_CONFIG {
            return Err(storage_error());
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| storage_error())
    }
    pub(crate) fn write_journal<T: Serialize + ?Sized>(&self, value: &T) -> Result<()> {
        self.write_json(std::ffi::OsStr::new("mcp-auth-cleanup.json"), value)
    }
    fn write_json<T: Serialize + ?Sized>(&self, name: &std::ffi::OsStr, value: &T) -> Result<()> {
        let pinned = PathBuf::from(format!("/proc/self/fd/{}", self.dir.as_raw_fd()));
        let mut tmp = tempfile::NamedTempFile::new_in(pinned).map_err(|_| storage_error())?;
        serde_json::to_writer(&mut tmp, value).map_err(|_| storage_error())?;
        tmp.as_file().sync_all().map_err(|_| storage_error())?;
        renameat(
            &self.dir,
            tmp.path().file_name().ok_or_else(storage_error)?,
            &self.dir,
            name,
        )
        .map_err(|_| storage_error())?;
        self.dir.sync_all().map_err(|_| storage_error())?;
        Ok(())
    }
}

/// Parse only user-supplied configuration. Never load project files, expand variables,
/// run commands or echo rejected entries. Imported servers are always disabled.
pub fn import_preview(format: &str, text: &str) -> Result<Value> {
    if text.len() > MAX_CONFIG {
        return Err(invalid());
    }
    let doc: Value = match format {
        "claude" => serde_json::from_str(text).map_err(|_| invalid())?,
        "codex" => {
            let parsed: toml::Value = toml::from_str(text).map_err(|_| invalid())?;
            serde_json::to_value(parsed).map_err(|_| invalid())?
        }
        _ => return Err(invalid()),
    };
    let entries = doc[if format == "claude" {
        "mcpServers"
    } else {
        "mcp_servers"
    }]
    .as_object()
    .ok_or_else(invalid)?;
    if entries.len() > 16 {
        return Err(invalid());
    }
    let mut servers = Vec::new();
    let mut skipped = Vec::new();
    for (id, value) in entries {
        let server = (|| {
            if !valid_id(id) {
                return None;
            }
            let cfg = value.as_object()?;
            if cfg
                .keys()
                .any(|k| !matches!(k.as_str(), "type" | "command" | "args" | "url" | "enabled"))
            {
                return None;
            }
            let url = match cfg.get("url") {
                None => None,
                Some(v) => Some(v.as_str()?.to_owned()),
            };
            let transport = cfg.get("type").and_then(Value::as_str);
            if !matches!(
                (url.is_some(), transport),
                (true, None | Some("http" | "streamable-http")) | (false, None | Some("stdio"))
            ) {
                return None;
            }
            let command = cfg.get("command").map(|v| v.as_str()).unwrap_or(Some(""))?;
            let command = if !command.is_empty() && !Path::new(command).is_absolute() {
                if command.contains('/')
                    || command
                        .chars()
                        .any(|c| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_' | '.'))
                {
                    return None;
                }
                ["/usr/bin", "/usr/local/bin", "/bin"]
                    .iter()
                    .map(|dir| Path::new(dir).join(command))
                    .find(|p| p.is_file())?
                    .to_str()?
                    .to_owned()
            } else {
                command.to_owned()
            };
            let args = match cfg.get("args") {
                None => vec![],
                Some(v) => serde_json::from_value::<Vec<String>>(v.clone()).ok()?,
            };
            // Reject URL-shaped arguments that can carry credentials, assignments,
            // and credential-looking options. Arbitrary opaque arguments still require owner review.
            if args
                .iter()
                .any(|a| a.contains('=') || a.contains("://") || credential_arg(a))
            {
                return None;
            }
            let server = Server {
                id: id.clone(),
                command,
                url,
                bearer_ref: None,
                args,
                enabled: false,
            };
            Servers {
                servers: vec![server.clone()],
            }
            .validate()
            .ok()?;
            Some(server)
        })();
        if let Some(server) = server {
            servers.push(server);
        } else {
            skipped.push(if valid_id(id) {
                id.clone()
            } else {
                "Invalid server ID".into()
            });
        }
    }
    Ok(
        json!({"servers":servers,"skipped":skipped,"note":"Imported entries remain disabled. Unsupported fields, credentials and unresolved executables are skipped."}),
    )
}

/// Keep global configuration outside any model-writable directory.
pub fn availability(
    root: &Path,
    config: &Path,
    access: &crate::tools::ToolAccess,
) -> Option<&'static str> {
    if access.no_network || access.read_only() || access.full_access {
        return Some("MCP requires a restricted network-enabled workspace");
    }
    if !Path::new("/usr/bin/bwrap").is_file() || !crate::tools::safe_workspace(root) {
        return Some("MCP requires Bubblewrap and a non-system workspace");
    }
    let canonical_config = config.parent().and_then(|dir| dir.canonicalize().ok());
    if canonical_config.is_none()
        || std::iter::once(root)
            .chain(access.extra_dirs.iter().map(PathBuf::as_path))
            .any(|dir| {
                config.starts_with(dir)
                    || dir.canonicalize().map_or(true, |dir| {
                        canonical_config
                            .as_ref()
                            .is_some_and(|config| config.starts_with(dir))
                    })
            })
    {
        return Some("Move MCP settings outside model-writable workspace directories");
    }
    None
}

/// Inspect configuration and executable metadata without starting any process.
pub fn health(
    servers: &Servers,
    root: &Path,
    config: &Path,
    access: &crate::tools::ToolAccess,
    trusted: bool,
) -> Value {
    let reason = availability(root, config, access)
        .or_else(|| (!trusted).then_some("Trust the workspace before enabling MCP tools"));
    let states: Vec<Value> = servers
        .servers
        .iter()
        .map(|server| {
            let (status, detail) = if !server.enabled {
                ("disabled", None)
            } else if let Some(reason) = reason {
                ("blocked", Some(reason))
            } else {
                if server.url.is_some() {
                    ("ready", None)
                } else {
                    match sandbox_command(server, root, access) {
                        Ok(_) => ("ready", None),
                        Err(reason) => ("unavailable", Some(reason)),
                    }
                }
            };
            json!({"id":server.id,"enabled":server.enabled,"status":status,"reason":detail})
        })
        .collect();
    json!({"available":reason.is_none(),"reason":reason,"servers":states,"executed":false})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub server: String,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub arguments: Option<Value>,
}

pub fn parse_call(name: &str, input: &Value) -> std::result::Result<Call, &'static str> {
    let parsed: Call =
        serde_json::from_value(input.clone()).map_err(|_| "Invalid MCP arguments")?;
    if !valid_id(&parsed.server)
        || (name == "mcp_list"
            && (parsed.tool.is_some() || parsed.arguments.is_some() || parsed.kind.is_some()))
        || (name == "mcp_call"
            && !matches!(
                parsed.kind.as_deref(),
                None | Some("tool" | "resource" | "prompt")
            ))
        || (parsed.kind.as_deref() == Some("resource") && parsed.arguments.is_some())
        || (parsed.kind.as_deref() == Some("prompt")
            && parsed.arguments.as_ref().is_some_and(|v| {
                !v.as_object()
                    .is_some_and(|args| args.values().all(Value::is_string))
            }))
        || (name == "mcp_call"
            && !parsed.tool.as_ref().is_some_and(|t| {
                !t.is_empty()
                    && t.len()
                        <= (if parsed.kind.as_deref() == Some("resource") {
                            2048
                        } else {
                            256
                        })
                    && !t.chars().any(char::is_control)
            }))
        || parsed
            .arguments
            .as_ref()
            .is_some_and(|v| !v.is_object() || v.to_string().len() > 16 * 1024)
    {
        return Err("Invalid MCP arguments");
    }
    Ok(parsed)
}

fn sandbox_command(
    server: &Server,
    root: &Path,
    access: &crate::tools::ToolAccess,
) -> std::result::Result<Command, &'static str> {
    let exe = Path::new(&server.command)
        .canonicalize()
        .map_err(|_| "MCP executable not found")?;
    if crate::tools::requests_privilege_escalation(&exe.to_string_lossy())
        || server
            .args
            .iter()
            .any(|arg| crate::tools::requests_privilege_escalation(arg))
    {
        return Err("Privilege escalation prohibited");
    }
    let meta = exe.metadata().map_err(|_| "MCP executable not found")?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Err("MCP executable is not executable");
    }
    // Match the existing workspace sandbox's runtime and network mounts; never execute outside it.
    let mut command = Command::new("/usr/bin/bwrap");
    command
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", "/tmp")
        .env("LANG", "C.UTF-8");
    for dir in [
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/etc/ld.so.cache",
        "/etc/hosts",
        "/etc/resolv.conf",
        "/etc/nsswitch.conf",
    ] {
        command.args(["--ro-bind-try", dir, dir]);
    }
    crate::shell_terminal::bind_network_trust(&mut command);
    command.args(["--tmpfs", "/tmp", "--tmpfs", "/run"]);
    for dir in std::iter::once(root).chain(access.extra_dirs.iter().map(PathBuf::as_path)) {
        if !crate::tools::safe_workspace(dir)
            || dir.canonicalize().as_deref().ok() != Some(dir)
            || exe.starts_with(dir)
        {
            // An executable writable by the model cannot be a trusted configured server.
            return Err("MCP executable must be outside all writable workspaces");
        }
        command.arg("--bind").arg(dir).arg(dir);
    }
    // Dependencies outside runtime mounts are unsupported; bind only the exact executable.
    command.arg("--ro-bind").arg(&exe).arg(&exe);
    command
        .args([
            "--unshare-all",
            "--share-net",
            "--die-with-parent",
            "--new-session",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--chdir",
        ])
        .arg(root)
        .arg("--")
        .arg(&exe)
        .args(&server.args);
    Ok(command)
}

struct Group(Option<u32>);
impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }
}

async fn send(
    out: &mut (impl AsyncWriteExt + Unpin),
    value: Value,
) -> std::result::Result<(), &'static str> {
    let mut bytes = serde_json::to_vec(&value).map_err(|_| "Invalid MCP request")?;
    if bytes.len() >= MAX_FRAME {
        return Err("MCP request too large");
    }
    bytes.push(b'\n');
    out.write_all(&bytes)
        .await
        .map_err(|_| "MCP transport closed")?;
    out.flush().await.map_err(|_| "MCP transport closed")
}

const PROTOCOL: &str = "2025-11-25";
type WireResult<T> = std::result::Result<T, &'static str>;

fn result_for(value: &Value, id: u64) -> WireResult<Option<Value>> {
    if value["jsonrpc"] != "2.0" {
        return Err("Invalid MCP protocol version");
    }
    if value.get("method").is_some() && value.get("id").is_none() {
        return Ok(None);
    }
    if value["id"] != id || value.get("error").is_some() || value.get("method").is_some() {
        return Err("MCP rejected the request or returned an unexpected response");
    }
    value
        .get("result")
        .filter(|v| v.is_object())
        .cloned()
        .map(Some)
        .ok_or("Missing MCP result")
}

trait Wire {
    async fn notify(&mut self, value: Value) -> WireResult<()>;
    async fn request(&mut self, id: u64, method: &str, params: Value) -> WireResult<Value>;
    fn set_version(&mut self, _v: &str) {}
    fn last_id(&self) -> u64;
}

struct StdioWire {
    out: tokio::process::ChildStdin,
    input: BufReader<tokio::process::ChildStdout>,
    id: u64,
}
impl Wire for StdioWire {
    async fn notify(&mut self, value: Value) -> WireResult<()> {
        send(&mut self.out, value).await
    }
    async fn request(&mut self, id: u64, method: &str, params: Value) -> WireResult<Value> {
        self.id = id;
        self.notify(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        for _ in 0..64 {
            let mut bytes = Vec::new();
            (&mut self.input)
                .take(MAX_FRAME as u64 + 1)
                .read_until(b'\n', &mut bytes)
                .await
                .map_err(|_| "MCP read failed")?;
            if bytes.last() != Some(&b'\n') || bytes.len() > MAX_FRAME {
                return Err("MCP response absent or oversized");
            }
            let value: Value =
                serde_json::from_slice(&bytes).map_err(|_| "Invalid MCP JSON response")?;
            if value["jsonrpc"] == "2.0"
                && value.get("id").is_some()
                && value.get("method").is_some()
            {
                // No sampling, elicitation, roots, or other server-initiated authority.
                let server_id = &value["id"];
                let reply = if value["method"] == "ping" {
                    json!({"jsonrpc":"2.0","id":server_id,"result":{}})
                } else {
                    json!({"jsonrpc":"2.0","id":server_id,"error":{"code":-32601,"message":"Unsupported client method"}})
                };
                self.notify(reply).await?;
                continue;
            }
            if let Some(result) = result_for(&value, id)? {
                return Ok(result);
            }
        }
        Err("Too many MCP notifications")
    }
    fn last_id(&self) -> u64 {
        self.id
    }
}

struct HttpWire {
    client: reqwest::Client,
    url: url::Url,
    session: Option<reqwest::header::HeaderValue>,
    auth: Option<reqwest::header::HeaderValue>,
    version: Option<String>,
    id: u64,
}
impl HttpWire {
    fn new(raw: &str) -> WireResult<Self> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .retry(reqwest::retry::never())
            .resolve("localhost", std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| "Cannot create MCP HTTP client")?;
        Ok(Self {
            client,
            url: endpoint(raw).ok_or("Invalid MCP endpoint")?,
            session: None,
            auth: None,
            version: None,
            id: 0,
        })
    }
    fn builder(&self, method: reqwest::Method) -> reqwest::RequestBuilder {
        let mut req = self
            .client
            .request(method, self.url.clone())
            .header("Accept", "application/json, text/event-stream");
        if let Some(auth) = &self.auth {
            req = req.header(reqwest::header::AUTHORIZATION, auth.clone());
        }
        if let Some(session) = &self.session {
            req = req.header("Mcp-Session-Id", session.clone());
        }
        if let Some(version) = &self.version {
            req = req.header("MCP-Protocol-Version", version);
        }
        req
    }
    async fn post(&mut self, value: Value, init: bool) -> WireResult<reqwest::Response> {
        if serde_json::to_vec(&value)
            .map_err(|_| "Invalid MCP request")?
            .len()
            > MAX_FRAME
        {
            return Err("MCP request too large");
        }
        let response=self.builder(reqwest::Method::POST).json(&value).send().await.map_err(|_| "MCP HTTP connection failed; check DNS, TLS and endpoint; operation not retried")?;
        if response.status() == reqwest::StatusCode::NOT_FOUND && self.session.is_some() {
            return Err("MCP session expired; reconnect explicitly, operation not retried");
        }
        if response.status() == reqwest::StatusCode::UNAUTHORIZED
            || response.status() == reqwest::StatusCode::FORBIDDEN
        {
            return Err("MCP HTTP authorization required or denied");
        }
        if !response.status().is_success() {
            return Err("MCP HTTP request rejected; operation not retried");
        }
        if init && let Some(session) = response.headers().get("Mcp-Session-Id") {
            if session.as_bytes().is_empty()
                || session.as_bytes().len() > 256
                || !session.as_bytes().iter().all(|b| (0x21..=0x7e).contains(b))
            {
                return Err("Invalid MCP HTTP session ID");
            }
            self.session = Some(session.clone());
        }
        Ok(response)
    }
    async fn close(&self) {
        if self.session.is_some() {
            let _ = tokio::time::timeout(
                Duration::from_millis(750),
                self.builder(reqwest::Method::DELETE).send(),
            )
            .await;
        }
    }
}
impl Wire for HttpWire {
    async fn notify(&mut self, value: Value) -> WireResult<()> {
        let response = self.post(value, false).await?;
        if response.status() != reqwest::StatusCode::ACCEPTED
            && response.status() != reqwest::StatusCode::NO_CONTENT
        {
            return Err("Unexpected MCP notification HTTP response");
        }
        Ok(())
    }
    async fn request(&mut self, id: u64, method: &str, params: Value) -> WireResult<Value> {
        self.id = id;
        let response = self
            .post(
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
                method == "initialize",
            )
            .await?;
        http_result(response, id).await
    }
    fn set_version(&mut self, v: &str) {
        self.version = Some(v.to_owned());
    }
    fn last_id(&self) -> u64 {
        self.id
    }
}

async fn http_result(mut response: reqwest::Response, id: u64) -> WireResult<Value> {
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if content_type == "application/json" {
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "MCP HTTP response interrupted")?
        {
            if bytes.len() + chunk.len() > MAX_FRAME {
                return Err("MCP response oversized");
            }
            bytes.extend_from_slice(&chunk);
        }
        let value = serde_json::from_slice(&bytes).map_err(|_| "Invalid MCP JSON response")?;
        return result_for(&value, id)?.ok_or("Missing MCP HTTP result");
    }
    if content_type != "text/event-stream" {
        return Err("Unsupported MCP HTTP content type");
    }
    let (mut line, mut data) = (Vec::new(), Vec::new());
    let mut total = 0usize;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "MCP HTTP stream interrupted; operation not retried")?
    {
        for b in chunk {
            total += 1;
            if total > MAX_FRAME * 4 || line.len() > MAX_FRAME || data.len() > MAX_FRAME {
                return Err("MCP stream oversized");
            }
            if b != b'\n' {
                line.push(b);
                continue;
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.is_empty() {
                if !data.is_empty() {
                    let value: Value =
                        serde_json::from_slice(&data).map_err(|_| "Invalid MCP SSE response")?;
                    if let Some(result) = result_for(&value, id)? {
                        return Ok(result);
                    }
                    data.clear();
                }
            } else if let Some(rest) = line.strip_prefix(b"data:") {
                let rest = rest.strip_prefix(b" ").unwrap_or(rest);
                if !data.is_empty() {
                    data.push(b'\n');
                }
                data.extend_from_slice(rest);
            }
            line.clear();
        }
    }
    Err("MCP HTTP stream ended before result; operation not retried")
}

async fn catalog(
    wire: &mut impl Wire,
    method: &str,
    key: &str,
    id: &mut u64,
) -> WireResult<Vec<Value>> {
    let mut items = Vec::new();
    let mut cursor = Value::Null;
    let mut seen = HashSet::new();
    for _ in 0..8 {
        *id += 1;
        let page = wire
            .request(
                *id,
                method,
                if cursor.is_null() {
                    json!({})
                } else {
                    json!({"cursor":cursor})
                },
            )
            .await?;
        items.extend(
            page[key]
                .as_array()
                .ok_or("Missing MCP catalog")?
                .iter()
                .cloned(),
        );
        if items.len() > 128
            || serde_json::to_vec(&items)
                .map_err(|_| "Invalid MCP catalog")?
                .len()
                > MAX_FRAME
        {
            return Err("MCP catalog exceeds the limit");
        }
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            return Ok(items);
        }
        if !cursor.is_string() || !seen.insert(cursor.to_string()) {
            return Err("Invalid MCP pagination");
        }
    }
    Err("MCP catalog has too many pages")
}

async fn operation(wire: &mut impl Wire, call: &Call) -> WireResult<Value> {
    let init=wire.request(1,"initialize",json!({"protocolVersion":PROTOCOL,"capabilities":{},"clientInfo":{"name":"AccordCode","version":env!("CARGO_PKG_VERSION")}})).await?;
    let version = init["protocolVersion"]
        .as_str()
        .filter(|v| {
            matches!(
                *v,
                "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
            )
        })
        .ok_or("Incompatible MCP protocol version")?;
    let capabilities = &init["capabilities"];
    if !capabilities.is_object() {
        return Err("Invalid MCP capabilities");
    }
    wire.set_version(version);
    wire.notify(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await?;
    if let Some(name) = &call.tool {
        let args = call.arguments.clone().unwrap_or_else(|| json!({}));
        let (cap, method, params) = match call.kind.as_deref() {
            Some("resource") => ("resources", "resources/read", json!({"uri":name})),
            Some("prompt") => (
                "prompts",
                "prompts/get",
                json!({"name":name,"arguments":args}),
            ),
            _ => ("tools", "tools/call", json!({"name":name,"arguments":args})),
        };
        if !capabilities[cap].is_object() {
            return Err("MCP capability not advertised");
        }
        return wire.request(2, method, params).await;
    }
    let mut output = json!({"protocolVersion":version,"capabilities":capabilities,"tools":[],"resources":[],"prompts":[],"log":["Transport connected","Protocol negotiated"]});
    let mut id = 1;
    for (cap, method, key) in [
        ("tools", "tools/list", "tools"),
        ("resources", "resources/list", "resources"),
        ("prompts", "prompts/list", "prompts"),
    ] {
        if capabilities[cap].is_object() {
            output[key] = json!(catalog(wire, method, key, &mut id).await?);
        }
    }
    if serde_json::to_vec(&output)
        .map_err(|_| "Invalid MCP catalog")?
        .len()
        > MAX_FRAME
    {
        return Err("MCP combined catalog exceeds the limit");
    }
    output["log"] = json!([
        "Transport connected",
        "Protocol negotiated",
        "Catalog retrieved"
    ]);
    Ok(output)
}

async fn bounded(wire: &mut impl Wire, call: &Call, cancel: &Cancellation) -> WireResult<Value> {
    if cancel.is_cancelled() {
        return Err("MCP cancelled");
    }
    let result = tokio::select! {
        result=tokio::time::timeout(Duration::from_secs(15), operation(wire,call))=>result.unwrap_or(Err("MCP request timed out; operation not retried")),
        ()=async{while !cancel.is_cancelled(){tokio::time::sleep(Duration::from_millis(25)).await;}}=>Err("MCP cancelled"),
    };
    if matches!(
        result,
        Err("MCP cancelled" | "MCP request timed out; operation not retried")
    ) && wire.last_id() > 1
    {
        let id = wire.last_id();
        let _=tokio::time::timeout(Duration::from_millis(500),wire.notify(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id,"reason":"Client cancelled or timed out"}}))).await;
    }
    result
}

async fn exchange(mut command: Command, call: &Call, cancel: &Cancellation) -> WireResult<Value> {
    if cancel.is_cancelled() {
        return Err("MCP cancelled");
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .process_group(0)
        .spawn()
        .map_err(|_| "Cannot start MCP server")?;
    let group = Group(child.id());
    let mut wire = StdioWire {
        out: child.stdin.take().ok_or("Missing MCP stdin")?,
        input: BufReader::new(child.stdout.take().ok_or("Missing MCP stdout")?),
        id: 0,
    };
    let result = bounded(&mut wire, call, cancel).await;
    drop(wire);
    drop(group);
    let _ = child.start_kill();
    let _ = child.wait().await;
    result
}

fn check_live_config(path: Option<&Path>, server: &Server) -> WireResult<()> {
    if let Some(path) = path {
        let tx =
            LockedMcp::lock(path).map_err(|_| "MCP configuration unavailable; approve again")?;
        let doc = tx
            .load()
            .map_err(|_| "MCP configuration unavailable; approve again")?;
        if !doc.servers.iter().any(|saved| saved == server) {
            return Err("MCP configuration changed; approve again");
        }
    }
    Ok(())
}
pub async fn run(
    server: &Server,
    root: &Path,
    access: &crate::tools::ToolAccess,
    config_path: Option<&Path>,
    call: &Call,
    cancel: &Cancellation,
) -> WireResult<Value> {
    if !server.enabled {
        return Err("MCP server is disabled");
    }
    if access.no_network || access.read_only() || access.full_access {
        return Err("MCP requires a restricted network-enabled workspace");
    }
    Servers {
        servers: vec![server.clone()],
    }
    .validate()
    .map_err(|_| "Invalid MCP server configuration")?;
    if call.server != server.id {
        return Err("MCP call targets a different server");
    }
    check_live_config(config_path, server)?;
    let _slot = OPERATIONS
        .try_acquire()
        .map_err(|_| "MCP is busy; retry explicitly after an operation finishes")?;
    if let Some(url) = &server.url {
        let mut wire = HttpWire::new(url)?;
        let secret = if server.bearer_ref.is_some() {
            let path = config_path
                .ok_or("MCP credential requires exact private configuration")?
                .to_owned();
            let server = server.clone();
            Some(
                tokio::task::spawn_blocking(move || crate::mcp_auth::load_active(&path, &server))
                    .await
                    .map_err(|_| "MCP secure credential unavailable")?
                    .map_err(|e| match e.message.as_str() {
                        "MCP OAuth credential expired; sign in again in native Settings" => {
                            "MCP OAuth credential expired; sign in again in native Settings"
                        }
                        "Unbound legacy MCP credential; re-enter in native Settings" => {
                            "Unbound legacy MCP credential; re-enter in native Settings"
                        }
                        _ => "MCP secure credential unavailable; check native Settings",
                    })?,
            )
        } else {
            None
        };
        if let Some(secret) = &secret {
            wire.client =
                crate::mcp_auth::oauth_client(&secret.resource, url, Duration::from_secs(20))
                    .await
                    .map_err(|_| "MCP authenticated destination rejected by HTTPS/DNS policy")?;
            if cancel.is_cancelled() {
                return Err("MCP cancelled");
            }
            let mut auth = zeroize::Zeroizing::new(b"Bearer ".to_vec());
            auth.extend_from_slice(secret.access_token.as_bytes());
            let mut header = reqwest::header::HeaderValue::from_bytes(&auth)
                .map_err(|_| "Invalid MCP credential")?;
            header.set_sensitive(true);
            wire.auth = Some(header);
        }
        check_live_config(config_path, server)?;
        let result = bounded(&mut wire, call, cancel).await;
        wire.close().await;
        if let (Ok(result), Some(secret)) = (&result, &secret)
            && secret.contains_secret(result)
        {
            return Err("MCP response contained credential material and was withheld");
        }
        result
    } else {
        exchange(sandbox_command(server, root, access)?, call, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn fixture(script: &str) -> Command {
        let mut command = Command::new("/usr/bin/python3");
        command.env_clear().args(["-u", "-c", script]);
        command
    }

    const MOCK: &str = r#"
import json, sys
def read(): return json.loads(sys.stdin.readline())
def send(id, result): print(json.dumps(dict(jsonrpc="2.0", id=id, result=result)),flush=True)
init=read()
assert init["method"]=="initialize"
send(init["id"],{"protocolVersion":"2025-03-26","capabilities":{"tools":{}}})
assert read()["method"]=="notifications/initialized"
req=read()
if req["method"]=="tools/list":
    send(req["id"],{"tools":[{"name":"fixture","inputSchema":{"type":"object"}}],"nextCursor":"more"})
    req=read()
    assert req["params"]["cursor"]=="more"
    send(req["id"],{"tools":[{"name":"other","inputSchema":{"type":"object"}}]})
else:
    assert req["method"]=="tools/call" and req["params"]["name"]=="fixture"
    send(req["id"],{"content":[{"type":"text","text":req["params"]["arguments"]["message"]}]})
"#;

    fn list() -> Call {
        Call {
            server: "fixture".into(),
            tool: None,
            kind: None,
            arguments: None,
        }
    }

    #[tokio::test]
    async fn actual_stdio_initialize_paginate_and_call() {
        let cancel = Cancellation::default();
        let result = exchange(fixture(MOCK), &list(), &cancel).await.unwrap();
        assert_eq!(result["tools"].as_array().unwrap().len(), 2);
        let call = Call {
            tool: Some("fixture".into()),
            arguments: Some(json!({"message":"literal ; $HOME"})),
            ..list()
        };
        let result = exchange(fixture(MOCK), &call, &cancel).await.unwrap();
        assert_eq!(result["content"][0]["text"], "literal ; $HOME");
    }

    #[tokio::test]
    #[ignore = "requires Linux Bubblewrap with working nested namespaces"]
    async fn sandboxed_stdio_fixture() {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().canonicalize().unwrap();
        let script = root_path.join("fixture.py");
        fs::write(&script, format!("import os\nassert os.environ.get('HOME')=='/tmp'\nassert 'OPENAI_API_KEY' not in os.environ\nassert 'ANTHROPIC_API_KEY' not in os.environ\n{MOCK}")).unwrap();
        let server = Server {
            id: "fixture".into(),
            command: "/usr/bin/python3".into(),
            url: None,
            bearer_ref: None,
            args: vec![script.to_string_lossy().into_owned()],
            enabled: true,
        };
        let access = crate::tools::ToolAccess {
            sandbox: Some(crate::tools::Sandbox::WorkspaceWrite),
            ..Default::default()
        };
        let result = run(
            &server,
            &root_path,
            &access,
            None,
            &list(),
            &Cancellation::default(),
        )
        .await
        .unwrap();
        assert_eq!(result["tools"].as_array().unwrap().len(), 2);
        let call = Call {
            tool: Some("fixture".into()),
            arguments: Some(json!({"message":"sandboxed"})),
            ..list()
        };
        let result = run(
            &server,
            &root_path,
            &access,
            None,
            &call,
            &Cancellation::default(),
        )
        .await
        .unwrap();
        assert_eq!(result["content"][0]["text"], "sandboxed");
    }

    #[tokio::test]
    async fn malformed_oversized_and_cancellation() {
        for script in ["print('not json')", "print('x' * 300000)"] {
            assert!(
                exchange(fixture(script), &list(), &Cancellation::default())
                    .await
                    .is_err()
            );
        }
        let cancel = Cancellation::default();
        let c = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            c.cancel();
        });
        let start = std::time::Instant::now();
        assert_eq!(
            exchange(fixture("import time; time.sleep(30)"), &list(), &cancel).await,
            Err("MCP cancelled")
        );
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[tokio::test]
    async fn stdio_resources_prompts_and_untrusted_server_requests() {
        let script = r#"
import json,sys
r=lambda:json.loads(sys.stdin.readline())
def out(v):print(json.dumps(v),flush=True)
def result(id,v):out(dict(jsonrpc='2.0',id=id,result=v))
init=r();result(init['id'],{'protocolVersion':'2025-11-25','capabilities':{'tools':{},'resources':{},'prompts':{}}})
assert r()['method']=='notifications/initialized'
while True:
 try: req=r()
 except Exception: break
 method=req['method']; id=req['id']
 out({'jsonrpc':'2.0','id':'server-ping','method':'ping'}); assert r()['result']=={}
 out({'jsonrpc':'2.0','id':'server-sampling','method':'sampling/createMessage'}); assert r()['error']['code']==-32601
 if method=='tools/list': result(id,{'tools':[{'name':'echo'}]})
 elif method=='resources/list': result(id,{'resources':[{'uri':'fixture://note'}]})
 elif method=='prompts/list': result(id,{'prompts':[{'name':'brief'}]})
 elif method=='resources/read': result(id,{'contents':[{'uri':req['params']['uri'],'text':'local'}]})
 elif method=='prompts/get': result(id,{'messages':[{'role':'user','content':{'type':'text','text':req['params']['arguments']['topic']}}]})
"#;
        let cancel = Cancellation::default();
        let out = exchange(fixture(script), &list(), &cancel).await.unwrap();
        assert_eq!(out["resources"][0]["uri"], "fixture://note");
        assert_eq!(out["prompts"][0]["name"], "brief");
        let read = named("fixture://note", "resource", None);
        let prompt = named("brief", "prompt", Some(json!({"topic":"offline"})));
        let (a, b) = tokio::join!(
            exchange(fixture(script), &read, &cancel),
            exchange(fixture(script), &prompt, &cancel)
        );
        assert_eq!(a.unwrap()["contents"][0]["text"], "local");
        assert_eq!(b.unwrap()["messages"][0]["content"]["text"], "offline");
    }

    async fn http_fixture() -> (tokio::process::Child, String) {
        let mut child = Command::new("/usr/bin/python3")
            .arg("-u")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/mcp_http.py"
            ))
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .await
            .unwrap();
        (child, format!("http://127.0.0.1:{}/mcp", line.trim()))
    }
    async fn local_http(url: &str, call: &Call, cancel: &Cancellation) -> WireResult<Value> {
        let mut wire = HttpWire::new(url)?;
        let result = bounded(&mut wire, call, cancel).await;
        wire.close().await;
        result
    }
    fn named(name: &str, kind: &str, args: Option<Value>) -> Call {
        Call {
            tool: Some(name.into()),
            kind: Some(kind.into()),
            arguments: args,
            ..list()
        }
    }
    #[tokio::test]
    async fn actual_http_sse_json_concurrent_reconnect_and_cancellation() {
        let (_server, url) = http_fixture().await;
        let cancel = Cancellation::default();
        let discovered = local_http(&url, &list(), &cancel).await.unwrap();
        assert_eq!(discovered["tools"].as_array().unwrap().len(), 2);
        assert_eq!(discovered["resources"][0]["uri"], "fixture://note");
        assert_eq!(discovered["prompts"][0]["name"], "brief");
        let a = named("echo", "tool", Some(json!({"message":"one"})));
        let b = named("echo", "tool", Some(json!({"message":"два"})));
        let (a, b) = tokio::join!(local_http(&url, &a, &cancel), local_http(&url, &b, &cancel));
        assert_eq!(a.unwrap()["content"][0]["text"], "one");
        assert_eq!(b.unwrap()["content"][0]["text"], "два");
        let resource = local_http(&url, &named("fixture://note", "resource", None), &cancel)
            .await
            .unwrap();
        assert_eq!(resource["contents"][0]["text"], "fixture note");
        let prompt = local_http(
            &url,
            &named("brief", "prompt", Some(json!({"topic":"local"}))),
            &cancel,
        )
        .await
        .unwrap();
        assert_eq!(prompt["messages"][0]["content"]["text"], "local");
        for name in ["expire", "broken", "oversized", "wrong_id"] {
            assert!(
                local_http(&url, &named(name, "tool", None), &cancel)
                    .await
                    .is_err(),
                "{name}"
            );
        }
        assert!(
            local_http(&url.replace("/mcp", "/redirect"), &list(), &cancel)
                .await
                .is_err()
        );
        let cancellation = Cancellation::default();
        let trigger = cancellation.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            trigger.cancel();
        });
        assert_eq!(
            local_http(&url, &named("slow", "tool", None), &cancellation).await,
            Err("MCP cancelled")
        );
        assert!(local_http(&url, &list(), &cancel).await.is_ok());
        let events: Value = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(url.replace("/mcp", "/events"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let events = events.as_array().unwrap();
        for name in ["expire", "broken", "oversized", "wrong_id", "slow"] {
            assert_eq!(
                events
                    .iter()
                    .filter(|v| v[0] == "tools/call" && v[2]["name"] == name)
                    .count(),
                1,
                "no replay: {name}"
            );
        }
        assert_eq!(
            events
                .iter()
                .filter(|v| v[0] == "notifications/cancelled")
                .count(),
            1
        );
        let ids: HashSet<_> = events
            .iter()
            .filter(|v| v[0] == "tools/call" && v[2]["name"] == "echo")
            .map(|v| v[1].as_str().unwrap())
            .collect();
        assert_eq!(ids.len(), 2);
    }
    #[tokio::test]
    async fn actual_http_timeout_never_replays() {
        let (_server, url) = http_fixture().await;
        let start = std::time::Instant::now();
        let res = local_http(
            &url,
            &named("timeout", "tool", None),
            &Cancellation::default(),
        )
        .await;
        assert!(res.is_err());
        assert!(start.elapsed() < Duration::from_secs(18));
        let events: Value = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(url.replace("/mcp", "/events"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            events
                .as_array()
                .unwrap()
                .iter()
                .filter(|v| v[0] == "tools/call")
                .count(),
            1
        );
    }
    #[test]
    fn import_preview_is_disabled_and_never_echoes_credentials() {
        let preview=import_preview("claude",r#"{"mcpServers":{"safe":{"command":"/usr/bin/python3","args":["script.py"],"enabled":true},"private":{"command":"/bin/echo","env":{"TOKEN":"secret-should-not-leak"}},"remote":{"type":"http","url":"https://example.test/mcp"},"credential":{"url":"https://name:password@example.test/mcp"},"args":{"command":"/bin/echo","args":["--token","never-echo"]}}}"#).unwrap();
        assert_eq!(preview["servers"].as_array().unwrap().len(), 2);
        assert_eq!(preview["skipped"].as_array().unwrap().len(), 3);
        assert!(
            preview["servers"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v["enabled"] == false)
        );
        for secret in ["secret-should-not-leak", "never-echo", "password@example"] {
            assert!(!preview.to_string().contains(secret));
        }
        let preview=import_preview("codex","[mcp_servers.local]\ncommand = \"/usr/bin/python3\"\nargs = [\"script.py\"]\n[mcp_servers.remote]\nurl = \"https://example.test/mcp\"\n[mcp_servers.auth]\nurl = \"https://example.test/mcp\"\nbearer_token_env_var = \"PRIVATE_TOKEN\"\n").unwrap();
        assert_eq!(preview["servers"].as_array().unwrap().len(), 2);
        assert!(!preview.to_string().contains("PRIVATE_TOKEN"));
        for url in [
            "http://example.test/mcp",
            "file:///etc/passwd",
            "https://foo:bar@localhost/mcp",
            "https://example.test/mcp?token=abc",
            "https://example.test/mcp#fragment",
        ] {
            assert!(endpoint(url).is_none());
        }
        for url in [
            "http://127.0.0.1:8080/mcp",
            "http://localhost:3000/mcp",
            "https://example.test/mcp",
        ] {
            assert!(endpoint(url).is_some());
        }
    }

    #[test]
    fn config_defaults_validation_and_private_storage() {
        let tmp = tempfile::tempdir().unwrap();
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let path = tmp.path().join("mcp-servers.json");
        assert!(Servers::load(&path).unwrap().servers.is_empty());
        let doc: Servers = serde_json::from_value(
            json!({"servers":[{"id":"fixture","command":"/usr/bin/python3","args":["script.py"]}]}),
        )
        .unwrap();
        assert!(!doc.servers[0].enabled);
        doc.save(&path).unwrap();
        assert_eq!(Servers::load(&path).unwrap().servers, doc.servers);
        let mut dup = doc.clone();
        dup.servers.extend(doc.servers.clone());
        assert!(dup.save(&path).is_err());
        assert!(
            serde_json::from_value::<Servers>(
                json!({"servers":[{"id":"fixture","command":"/bin/echo","env":{"TOKEN":"secret"}}]})
            )
            .is_err()
        );
        assert!(
            parse_call(
                "mcp_call",
                &json!({"server":"fixture","tool":"x","command":"bad"})
            )
            .is_err()
        );
        assert!(parse_call("mcp_list", &json!({"server":"fixture","arguments":{}})).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Servers::load(&path).is_err());
        assert!(availability(tmp.path(), &path, &crate::tools::ToolAccess::default()).is_some());
        let no_net = crate::tools::ToolAccess {
            no_network: true,
            ..Default::default()
        };
        assert!(availability(tmp.path(), Path::new("/not-writable/test"), &no_net).is_some());
    }

    #[test]
    fn configuration_revisions_confirmation_and_failure_preserve_previous_document() {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.path().join("mcp.json");
        let document: Servers =
            serde_json::from_value(json!({"servers":[{"id":"one","command":"/bin/true"}]}))
                .unwrap();
        document.save(&path).unwrap();
        let revision = document.revision().unwrap();
        let empty = Servers::default();
        assert!(empty.save_checked(&path, Some(&revision), &[]).is_err());
        assert!(
            empty
                .save_checked(&path, Some("stale"), &["one".into()])
                .is_err()
        );
        assert!(empty.save_checked(&path, None, &["one".into()]).is_err());
        assert_eq!(Servers::load(&path).unwrap(), document);
        fs::write(dir.path().join(".tmp-interrupted"), b"partial config").unwrap();
        assert_eq!(Servers::load(&path).unwrap(), document);
        let mut changed = document.clone();
        changed.servers[0].enabled = true;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
        assert!(changed.save_checked(&path, Some(&revision), &[]).is_err());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(Servers::load(&path).unwrap(), document);
        empty
            .save_checked(&path, Some(&revision), &["one".into()])
            .unwrap();
        assert_eq!(Servers::load(&path).unwrap(), empty);
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    }

    #[test]
    fn configuration_rejects_links_unsafe_permissions_and_traversal() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.path().join("mcp.json");
        let sentinel = dir.path().join("sentinel");
        fs::write(&sentinel, "unchanged").unwrap();
        symlink(&sentinel, &path).unwrap();
        assert!(Servers::default().save(&path).is_err());
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "unchanged");
        fs::remove_file(&path).unwrap();
        fs::hard_link(&sentinel, &path).unwrap();
        assert!(Servers::default().save(&path).is_err());
        fs::remove_file(&path).unwrap();
        let linked_dir = dir.path().join("linked");
        symlink(dir.path(), &linked_dir).unwrap();
        assert!(Servers::load(&linked_dir.join("mcp.json")).is_err());
        assert!(
            Servers::default()
                .save(&linked_dir.join("mcp.json"))
                .is_err()
        );
        symlink(&sentinel, path.with_extension("lock")).unwrap_err();
        fs::remove_file(path.with_extension("lock")).unwrap();
        symlink(&sentinel, path.with_extension("lock")).unwrap();
        assert!(Servers::default().save(&path).is_err());
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "unchanged");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Servers::default().save(&path).is_err());
        for command in ["../bin/server", "/usr/bin/../bin/server", "/bin/echo\n"] {
            let document: Servers =
                serde_json::from_value(json!({"servers":[{"id":"one","command":command}]}))
                    .unwrap();
            assert!(document.validate().is_err());
        }
    }

    #[test]
    fn simultaneous_configuration_edits_cannot_overwrite_a_newer_revision() {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.path().join("mcp.json");
        let original: Servers =
            serde_json::from_value(json!({"servers":[{"id":"one","command":"/bin/true"}]}))
                .unwrap();
        original.save(&path).unwrap();
        let revision = original.revision().unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
        let threads: Vec<_> = ["/bin/false", "/bin/echo"]
            .into_iter()
            .map(|command| {
                let barrier = barrier.clone();
                let path = path.clone();
                let revision = revision.clone();
                let mut document = original.clone();
                document.servers[0].command = command.into();
                std::thread::spawn(move || {
                    barrier.wait();
                    document.save_checked(&path, Some(&revision), &[]).is_ok()
                })
            })
            .collect();
        barrier.wait();
        assert_eq!(
            threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .filter(|success| *success)
                .count(),
            1
        );
        assert_ne!(Servers::load(&path).unwrap(), original);
    }

    #[test]
    fn pinned_directory_cannot_follow_a_replaced_storage_path() {
        let root = tempfile::tempdir().unwrap();
        let storage = root.path().join("storage");
        fs::create_dir(&storage).unwrap();
        fs::set_permissions(&storage, fs::Permissions::from_mode(0o700)).unwrap();
        let path = storage.join("mcp.json");
        let document: Servers =
            serde_json::from_value(json!({"servers":[{"id":"one","command":"/bin/true"}]}))
                .unwrap();
        document.save(&path).unwrap();
        let dir = private_directory(&path).unwrap();
        fs::rename(&storage, root.path().join("original")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), &storage).unwrap();
        assert_eq!(
            Servers::load_from(&dir, std::ffi::OsStr::new("mcp.json")).unwrap(),
            document
        );
        assert!(Servers::load(&path).is_err());
        assert!(document.save(&path).is_err());
        assert!(!outside.path().join("mcp.json").exists());
    }

    #[tokio::test]
    async fn stale_approved_server_does_not_execute() {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.path().join("mcp.json");
        let old: Servers = serde_json::from_value(
            json!({"servers":[{"id":"fixture","command":"/usr/bin/python3","enabled":true}]}),
        )
        .unwrap();
        let tx = LockedMcp::lock(&path).unwrap();
        let mut changed = old.clone();
        changed.servers[0].enabled = false;
        tx.write(&changed).unwrap();
        drop(tx);
        assert_eq!(
            run(
                &old.servers[0],
                dir.path(),
                &Default::default(),
                Some(&path),
                &list(),
                &Cancellation::default()
            )
            .await,
            Err("MCP configuration changed; approve again")
        );
    }

    #[tokio::test]
    async fn health_never_executes_and_disabled_servers_cannot_run() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("executed");
        let executable = dir.path().join("server");
        fs::write(
            &executable,
            format!("#!/bin/sh\ntouch {}\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let document: Servers = serde_json::from_value(
            json!({"servers":[{"id":"fixture","command":executable,"enabled":true}]}),
        )
        .unwrap();
        let result = health(
            &document,
            dir.path(),
            Path::new("/private/mcp.json"),
            &Default::default(),
            true,
        );
        assert_eq!(result["executed"], false);
        assert!(!marker.exists());
        let mut server = document.servers[0].clone();
        server.enabled = false;
        assert_eq!(
            run(
                &server,
                dir.path(),
                &Default::default(),
                None,
                &list(),
                &Cancellation::default()
            )
            .await,
            Err("MCP server is disabled")
        );
        assert!(!marker.exists());
    }
}
