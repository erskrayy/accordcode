//! Explicitly configured, one-operation local MCP stdio sessions. No project imports.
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub id: String,
    pub command: String,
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
        "Invalid MCP configuration: up to 16 unique IDs, absolute executable paths, up to 32 bounded arguments per server, no environment or secret fields",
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
                    || !Path::new(&s.command).is_absolute()
                    || Path::new(&s.command).components().any(|part| {
                        matches!(
                            part,
                            std::path::Component::ParentDir | std::path::Component::CurDir
                        )
                    })
                    || crate::tools::requests_privilege_escalation(&s.command)
                    || s.args
                        .iter()
                        .any(|a| crate::tools::requests_privilege_escalation(a))
                    || s.command.len() > 4096
                    || s.command.chars().any(char::is_control)
                    || s.args.len() > 32
                    || s.args
                        .iter()
                        .any(|arg| arg.len() > 2048 || arg.chars().any(char::is_control))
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
        let dir = private_directory(path)?;
        let name = path.file_name().ok_or_else(storage_error)?;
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
        let _lock = nix::fcntl::Flock::lock(file, nix::fcntl::FlockArg::LockExclusiveNonblock)
            .map_err(|_| AccordError::invalid("MCP settings are busy. Refresh and retry."))?;
        let previous = Self::load_from(&dir, name)?;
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
            .map(|server| server.id.as_str())
            .collect();
        let confirmed: HashSet<&str> = confirmed_removals.iter().map(String::as_str).collect();
        if removed != confirmed || confirmed.len() != confirmed_removals.len() {
            return Err(AccordError::invalid(
                "Explicitly confirm every MCP server removal by ID.",
            ));
        }
        if previous == *self {
            return Ok(());
        }
        let pinned = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
        let mut tmp = tempfile::NamedTempFile::new_in(pinned).map_err(|_| storage_error())?;
        serde_json::to_writer(&mut tmp, self).map_err(|_| storage_error())?;
        tmp.as_file().sync_all().map_err(|_| storage_error())?;
        renameat(
            &dir,
            tmp.path().file_name().ok_or_else(storage_error)?,
            &dir,
            name,
        )
        .map_err(|_| storage_error())?;
        dir.sync_all().map_err(|_| storage_error())?;
        Ok(())
    }
}

/// Keep global configuration outside any model-writable directory.
pub fn availability(
    root: &Path,
    config: &Path,
    access: &crate::tools::ToolAccess,
) -> Option<&'static str> {
    if access.no_network || access.read_only() {
        return Some("MCP is disabled in read-only and no-network workspaces");
    }
    if !Path::new("/usr/bin/bwrap").is_file() || !crate::tools::safe_workspace(root) {
        return Some("MCP requires Bubblewrap and a non-system workspace");
    }
    if std::iter::once(root)
        .chain(access.extra_dirs.iter().map(PathBuf::as_path))
        .any(|dir| config.starts_with(dir))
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
                match sandbox_command(server, root, access) {
                    Ok(_) => ("ready", None),
                    Err(reason) => ("unavailable", Some(reason)),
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
    pub arguments: Option<Value>,
}

pub fn parse_call(name: &str, input: &Value) -> std::result::Result<Call, &'static str> {
    let parsed: Call =
        serde_json::from_value(input.clone()).map_err(|_| "Invalid MCP arguments")?;
    if !valid_id(&parsed.server)
        || (name == "mcp_list" && (parsed.tool.is_some() || parsed.arguments.is_some()))
        || (name == "mcp_call"
            && !parsed.tool.as_ref().is_some_and(|t| {
                !t.is_empty() && t.len() <= 256 && !t.chars().any(char::is_control)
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

async fn receive(
    input: &mut BufReader<impl AsyncReadExt + Unpin>,
    id: u64,
) -> std::result::Result<Value, &'static str> {
    for _ in 0..64 {
        let mut bytes = Vec::new();
        input
            .take(MAX_FRAME as u64 + 1)
            .read_until(b'\n', &mut bytes)
            .await
            .map_err(|_| "MCP read failed")?;
        if bytes.last() != Some(&b'\n') || bytes.len() > MAX_FRAME {
            return Err("MCP response absent or oversized");
        }
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid MCP JSON response")?;
        if value["jsonrpc"] != "2.0" {
            return Err("Invalid MCP protocol version");
        }
        if value.get("method").is_some() && value.get("id").is_none() {
            continue;
        }
        if value.get("method").is_some() || value["id"] != id || value.get("error").is_some() {
            return Err("MCP server rejected the request or returned an unexpected response");
        }
        return value
            .get("result")
            .filter(|v| v.is_object())
            .cloned()
            .ok_or("Missing MCP result");
    }
    Err("Too many MCP notifications")
}

async fn exchange(
    command: Command,
    call: &Call,
    cancel: &Cancellation,
) -> std::result::Result<Value, &'static str> {
    if cancel.is_cancelled() {
        return Err("MCP cancelled");
    }
    let mut command = command;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .process_group(0)
        .spawn()
        .map_err(|_| "Cannot start MCP server")?;
    let group = Group(child.id());
    let mut out = child.stdin.take().ok_or("Missing MCP stdin")?;
    let mut input = BufReader::new(child.stdout.take().ok_or("Missing MCP stdout")?);
    let operation = async {
        send(&mut out,json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"AccordCode","version":env!("CARGO_PKG_VERSION")}}})).await?;
        let response = receive(&mut input, 1).await?;
        if !matches!(
            response["protocolVersion"].as_str(),
            Some("2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25")
        ) || !response["capabilities"]["tools"].is_object()
        {
            return Err("MCP server does not support a compatible tools protocol");
        }
        send(
            &mut out,
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        )
        .await?;
        if let Some(tool) = &call.tool {
            send(&mut out,json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":tool,"arguments":call.arguments.clone().unwrap_or_else(||json!({}))}})).await?;
            return receive(&mut input, 2).await;
        }
        let mut tools = Vec::new();
        let mut cursor = Value::Null;
        let mut seen = HashSet::new();
        for id in 2..=9 {
            let params = if cursor.is_null() {
                json!({})
            } else {
                json!({"cursor":cursor})
            };
            send(
                &mut out,
                json!({"jsonrpc":"2.0","id":id,"method":"tools/list","params":params}),
            )
            .await?;
            let page = receive(&mut input, id).await?;
            let items = page["tools"].as_array().ok_or("Missing MCP tools")?;
            tools.extend(items.iter().cloned());
            if tools.len() > 128
                || serde_json::to_vec(&tools)
                    .map_err(|_| "Invalid MCP list")?
                    .len()
                    > MAX_FRAME
            {
                return Err("MCP tool catalog exceeds the limit");
            }
            cursor = page["nextCursor"].clone();
            if cursor.is_null() {
                return Ok(json!({"tools":tools}));
            }
            if !cursor.is_string() || !seen.insert(cursor.to_string()) {
                return Err("Invalid MCP pagination");
            }
        }
        Err("MCP catalog has too many pages")
    };
    let result = tokio::select! {
        result = tokio::time::timeout(Duration::from_secs(15), operation) => result.unwrap_or(Err("MCP request timed out")),
        () = async { while !cancel.is_cancelled() {tokio::time::sleep(Duration::from_millis(50)).await;} } => Err("MCP cancelled"),
    };
    drop(group);
    let _ = child.start_kill();
    let _ = child.wait().await;
    result
}

pub async fn run(
    server: &Server,
    root: &Path,
    access: &crate::tools::ToolAccess,
    call: &Call,
    cancel: &Cancellation,
) -> std::result::Result<Value, &'static str> {
    if !server.enabled {
        return Err("MCP server is disabled");
    }
    if call.server != server.id
        || (Servers {
            servers: vec![server.clone()],
        })
        .validate()
        .is_err()
    {
        return Err("Invalid MCP server configuration");
    }
    if access.no_network || access.read_only() {
        return Err("MCP is disabled in read-only and no-network workspaces");
    }
    exchange(sandbox_command(server, root, access)?, call, cancel).await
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
                &list(),
                &Cancellation::default()
            )
            .await,
            Err("MCP server is disabled")
        );
        assert!(!marker.exists());
    }
}
