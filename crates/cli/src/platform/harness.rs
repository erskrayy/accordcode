//! Embedded Debian-only, admin-owned original harness lifecycle. No terminal
//! output or input is persisted or emitted to the platform session/event log.
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{Semaphore, mpsc, watch},
    time::{sleep, timeout},
};

const GUEST_HOME: &str = "/home/accord";
const SCRIPTS: &str = "/usr/local/lib/accordcode";
const PYTHON: &str = "/usr/bin/python3";
const JOB_LIMIT: Duration = Duration::from_secs(40 * 60);
const TERM_IDLE: Duration = Duration::from_secs(30);
const LOGIN_IDLE: Duration = Duration::from_secs(10 * 60);
const LOGIN_MAX: Duration = Duration::from_secs(15 * 60);
const TERM_MAX: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_FRAME: usize = 16 * 1024;
const MAX_INPUT: usize = 32 * 1024;
const FRAME_QUEUE: usize = 64;
const POLL_FRAMES: usize = 4;

#[derive(Clone, Copy, Debug)]
pub enum HarnessError {
    Unavailable,
    Invalid,
    Busy,
    Missing,
    Failed,
}
type Result<T> = std::result::Result<T, HarnessError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Client {
    Codex,
    Claude,
    #[serde(rename = "opencode")]
    OpenCode,
}
impl Client {
    fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::OpenCode => "opencode",
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum InstallAction {
    Install,
    Update,
}
impl InstallAction {
    fn name(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Update => "update",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum TerminalAction {
    Login,
    Run,
}
impl TerminalAction {
    fn name(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Run => "run",
        }
    }
    fn lifetime(self) -> (Duration, Duration) {
        match self {
            Self::Login => (LOGIN_IDLE, LOGIN_MAX),
            Self::Run => (TERM_IDLE, TERM_MAX),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallRequest {
    client: Client,
    action: InstallAction,
    #[serde(default)]
    version: String,
    confirm: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TerminalRequest {
    client: Client,
    action: TerminalAction,
    rows: u16,
    cols: u16,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Input {
    #[serde(rename = "input")]
    Data {
        data: String,
    },
    Resize {
        rows: u16,
        cols: u16,
    },
    Cancel,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Frame {
    Ready {
        client: Client,
        action: TerminalAction,
    },
    Output {
        data: String,
    },
    Exit {
        code: u16,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    client: Client,
    version: String,
    sha256: String,
    provenance: String,
    state: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum InstallOutcome {
    Receipt(Receipt),
    Failure(InstallFailure),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallFailure {
    failure: FailureCode,
}
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FailureCode {
    Preflight,
    DiskSpace,
    Dns,
    Connect,
    Tls,
    Timeout,
    Network,
    Http,
    Release,
    Download,
    Checksum,
    Archive,
    Probe,
    ProbeTimeout,
    Activate,
}
impl InstallFailure {
    fn message(&self) -> &'static str {
        match self.failure {
            FailureCode::Preflight => {
                "Install prerequisites failed. Check existing client and storage."
            }
            FailureCode::DiskSpace => "Not enough free space inside Debian.",
            FailureCode::Dns => "Debian could not resolve the download host (DNS).",
            FailureCode::Connect => "Debian resolved the host but could not open a TCP connection.",
            FailureCode::Tls => "HTTPS certificate or TLS handshake failed in Debian.",
            FailureCode::Timeout => "Debian download timed out.",
            FailureCode::Network => "Debian network or TLS connection interrupted.",
            FailureCode::Http => "Official download server returned an HTTP error.",
            FailureCode::Release => "Could not verify official release metadata or signature.",
            FailureCode::Download => "Package download did not complete.",
            FailureCode::Checksum => "Official package verification failed.",
            FailureCode::Archive => "Official package could not be unpacked or is incomplete.",
            FailureCode::Probe => "Verified client failed its startup/version check.",
            FailureCode::ProbeTimeout => "Verified client startup timed out.",
            FailureCode::Activate => "Could not activate the verified installation.",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HarnessStatus {
    client: Client,
    state: String,
    memory_ok: bool,
    launch_ready: bool,
    minimum_guest_mib: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provenance: Option<String>,
}

fn safe_version(s: &str) -> bool {
    let parts = s.split('.').collect::<Vec<_>>();
    s.len() <= 32
        && parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}
fn sha(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn provenance(client: Client, s: &str) -> bool {
    s == if client == Client::Claude {
        "anthropic_signed_manifest"
    } else {
        "github_release_sha256"
    }
}
fn valid_receipt(r: &Receipt, client: Client) -> bool {
    r.client == client
        && r.state == "managed"
        && safe_version(&r.version)
        && sha(&r.sha256)
        && provenance(client, &r.provenance)
}
fn valid_status(r: &HarnessStatus) -> bool {
    let managed = r.state == "managed";
    matches!(r.state.as_str(), "managed" | "external" | "not_installed")
        && r.launch_ready == (managed && r.memory_ok)
        && r.minimum_guest_mib
            == if r.client == Client::Claude {
                Some(2048)
            } else {
                None
            }
        && if managed {
            r.version.as_deref().is_some_and(safe_version)
                && r.sha256.as_deref().is_some_and(sha)
                && r.provenance
                    .as_deref()
                    .is_some_and(|p| provenance(r.client, p))
        } else {
            r.version.is_none() && r.sha256.is_none() && r.provenance.is_none()
        }
}
fn validate_input(body: Value) -> Result<Input> {
    // Serde's internally tagged unit variant can accept extra properties;
    // explicitly enforce the exact shape of every control frame.
    let object = body.as_object().ok_or(HarnessError::Invalid)?;
    let expected: &[&str] = match object.get("type").and_then(Value::as_str) {
        Some("input") => &["type", "data"],
        Some("resize") => &["type", "rows", "cols"],
        Some("cancel") => &["type"],
        _ => return Err(HarnessError::Invalid),
    };
    if object.len() != expected.len() || !expected.iter().all(|key| object.contains_key(*key)) {
        return Err(HarnessError::Invalid);
    }
    let input: Input = serde_json::from_value(body).map_err(|_| HarnessError::Invalid)?;
    let valid = match &input {
        Input::Data { data } => {
            data.len() <= (MAX_INPUT.div_ceil(3) * 4)
                && STANDARD
                    .decode(data)
                    .is_ok_and(|bytes| !bytes.is_empty() && bytes.len() <= MAX_INPUT)
        }
        Input::Resize { rows, cols } => dimensions(*rows, *cols),
        Input::Cancel => true,
    };
    valid.then_some(input).ok_or(HarnessError::Invalid)
}
fn dimensions(rows: u16, cols: u16) -> bool {
    (1..=500).contains(&rows) && (1..=500).contains(&cols)
}
fn project_name(cwd: &Path) -> Option<String> {
    let root = Path::new(GUEST_HOME).join("Projects");
    let name = cwd.strip_prefix(&root).ok()?.to_str()?;
    if name.is_empty()
        || name.len() > 64
        || !name.as_bytes()[0].is_ascii_alphanumeric()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || fs::canonicalize(cwd).ok().as_deref() != Some(cwd)
    {
        return None;
    }
    Some(name.to_owned())
}
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}
fn random_id() -> Result<String> {
    // No clock-derived fallback for a terminal handle.
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|_| HarnessError::Failed)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn owned(path: &Path, directory: bool) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| {
        !m.file_type().is_symlink()
            && m.uid() == 0
            && m.permissions().mode() & 0o022 == 0
            && if directory { m.is_dir() } else { m.is_file() }
    })
}

#[derive(Clone)]
struct Runtime {
    python: PathBuf,
    scripts: PathBuf,
    home: PathBuf,
}
impl Runtime {
    fn guest() -> Self {
        Self {
            python: PYTHON.into(),
            scripts: SCRIPTS.into(),
            home: GUEST_HOME.into(),
        }
    }
    fn command(&self, script: &str) -> Command {
        let mut cmd = Command::new(&self.python);
        cmd.args(["-E", "-s", "-B"])
            .arg(self.scripts.join(script))
            .current_dir(&self.home)
            .env_clear()
            .env("HOME", &self.home)
            .env("USER", "accord")
            .env("LOGNAME", "accord")
            .env("LANG", "C.UTF-8")
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .process_group(0);
        // Preserve the guest's own unlocked Secret Service, not API keys or
        // credentials in process launch arguments.
        for key in ["DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR"] {
            if let Some(v) = std::env::var_os(key) {
                cmd.env(key, v);
            }
        }
        cmd
    }
}

struct Job {
    id: String,
    created: Instant,
    state: Mutex<JobState>,
    cancel: watch::Sender<bool>,
}
enum JobState {
    Running,
    Done(Receipt),
    Error(&'static str),
}
impl Job {
    fn running(&self) -> bool {
        matches!(*lock(&self.state), JobState::Running)
    }
    fn snapshot(&self) -> Value {
        let state = lock(&self.state);
        match &*state {
            JobState::Running => {
                json!({"id":self.id,"state":"running","progress":"Downloading and verifying the official release"})
            }
            JobState::Done(r) => {
                json!({"id":self.id,"state":"done","progress":"Installed and verified","receipt":r})
            }
            JobState::Error(msg) => json!({"id":self.id,"state":"error","progress":msg}),
        }
    }
}

struct Terminal {
    id: String,
    input: mpsc::Sender<Input>,
    cancel: watch::Sender<bool>,
    data: Mutex<TerminalData>,
}
struct TerminalData {
    frames: VecDeque<Frame>,
    closed: bool,
    last_seen: Instant,
}
impl Terminal {
    fn closed(&self) -> bool {
        lock(&self.data).closed
    }
    fn clear(&self) {
        let mut data = lock(&self.data);
        data.frames.clear();
        data.closed = true;
    }
    fn poll(&self) -> Value {
        let mut data = lock(&self.data);
        data.last_seen = Instant::now();
        let count = data.frames.len().min(POLL_FRAMES);
        let frames: Vec<_> = data.frames.drain(..count).collect();
        json!({"frames":frames,"closed":data.closed && data.frames.is_empty()})
    }
}

#[derive(Default)]
struct State {
    job: Option<Arc<Job>>,
    terminal: Option<Arc<Terminal>>,
}

pub struct Harnesses {
    local: bool,
    runtime: Runtime,
    state: Mutex<State>,
    status_slot: Semaphore,
}
impl Harnesses {
    pub fn new(local: bool) -> Self {
        Self {
            local,
            runtime: Runtime::guest(),
            state: Mutex::new(State::default()),
            status_slot: Semaphore::new(1),
        }
    }
    pub fn available(&self, cwd: &Path) -> Result<String> {
        // No route on ordinary desktop or remotely-bound engine. Only the
        // actual root-owned embedded guest package can enable this feature.
        let scripts = &self.runtime.scripts;
        let guest = nix::unistd::User::from_name("accord").ok().flatten();
        if !self.local
            || nix::unistd::geteuid().is_root()
            || !guest
                .is_some_and(|u| u.uid == nix::unistd::geteuid() && u.dir == Path::new(GUEST_HOME))
            || std::env::var_os("HOME").as_deref() != Some(self.runtime.home.as_os_str())
            || !owned(Path::new("/usr/local"), true)
            || !owned(Path::new("/usr/local/lib"), true)
            || !owned(scripts, true)
            || !owned(&scripts.join("harness.py"), false)
            || !owned(&scripts.join("harness_pty.py"), false)
            || !fs::canonicalize(&self.runtime.python)
                .is_ok_and(|p| p.starts_with("/usr/bin") && owned(&p, false))
        {
            return Err(HarnessError::Unavailable);
        }
        project_name(cwd).ok_or(HarnessError::Unavailable)
    }
    pub async fn status(&self) -> Result<Value> {
        let _slot = self
            .status_slot
            .try_acquire()
            .map_err(|_| HarnessError::Busy)?;
        let mut cmd = self.runtime.command("harness.py");
        cmd.arg("status");
        let bytes = collect(cmd, Duration::from_secs(5), None).await?;
        let statuses: Vec<HarnessStatus> =
            serde_json::from_slice(&bytes).map_err(|_| HarnessError::Failed)?;
        if statuses.len() != 3
            || !statuses.iter().all(valid_status)
            || ![Client::Codex, Client::Claude, Client::OpenCode]
                .iter()
                .all(|c| statuses.iter().filter(|s| s.client == *c).count() == 1)
        {
            return Err(HarnessError::Failed);
        }
        Ok(json!({"harnesses": statuses}))
    }
    pub fn install(&self, body: Value) -> Result<Value> {
        let request: InstallRequest =
            serde_json::from_value(body).map_err(|_| HarnessError::Invalid)?;
        if !request.confirm || (!request.version.is_empty() && !safe_version(&request.version)) {
            return Err(HarnessError::Invalid);
        }
        let mut state = lock(&self.state);
        if state.job.as_ref().is_some_and(|j| j.running())
            || state.terminal.as_ref().is_some_and(|t| !t.closed())
        {
            return Err(HarnessError::Busy);
        }
        let id = random_id()?;
        let (cancel, rx) = watch::channel(false);
        let job = Arc::new(Job {
            id: id.clone(),
            created: Instant::now(),
            state: Mutex::new(JobState::Running),
            cancel,
        });
        state.job = Some(job.clone());
        let mut cmd = self.runtime.command("harness.py");
        cmd.args([
            request.action.name(),
            request.client.name(),
            "--yes",
            "--json-errors",
        ]);
        if !request.version.is_empty() {
            cmd.args(["--version", &request.version]);
        }
        tokio::spawn(async move {
            let result = collect(cmd, JOB_LIMIT, Some(rx)).await;
            let outcome = match result {
                Ok(bytes) => match serde_json::from_slice::<InstallOutcome>(&bytes) {
                    Ok(InstallOutcome::Receipt(receipt))
                        if valid_receipt(&receipt, request.client) =>
                    {
                        JobState::Done(receipt)
                    }
                    Ok(InstallOutcome::Failure(failure)) => JobState::Error(failure.message()),
                    _ => JobState::Error(
                        "Invalid installer result; no verified release was reported.",
                    ),
                },
                Err(_) if *job.cancel.borrow() => JobState::Error("Installation cancelled"),
                Err(_) => {
                    JobState::Error("Installer exited or timed out before reporting a result.")
                }
            };
            *lock(&job.state) = outcome;
        });
        Ok(json!({"id": id}))
    }
    fn job(&self, id: &str) -> Result<Arc<Job>> {
        lock(&self.state)
            .job
            .as_ref()
            .filter(|j| j.id == id && j.created.elapsed() <= JOB_LIMIT + Duration::from_secs(300))
            .cloned()
            .ok_or(HarnessError::Missing)
    }
    pub fn job_status(&self, id: &str) -> Result<Value> {
        Ok(self.job(id)?.snapshot())
    }
    pub fn job_cancel(&self, id: &str) -> Result<Value> {
        let job = self.job(id)?;
        let _ = job.cancel.send(true);
        Ok(json!({"ok":true}))
    }
    pub async fn start_terminal(&self, project: &str, body: Value) -> Result<Value> {
        let req: TerminalRequest =
            serde_json::from_value(body).map_err(|_| HarnessError::Invalid)?;
        if !dimensions(req.rows, req.cols) {
            return Err(HarnessError::Invalid);
        }
        let available = self.status().await?;
        let ready = available["harnesses"].as_array().is_some_and(|items| {
            items.iter().any(|item| {
                item["client"].as_str() == Some(req.client.name()) && item["launch_ready"] == true
            })
        });
        if !ready {
            return Err(HarnessError::Invalid);
        }
        let mut state = lock(&self.state);
        if state.job.as_ref().is_some_and(|j| j.running())
            || state.terminal.as_ref().is_some_and(|t| !t.closed())
        {
            return Err(HarnessError::Busy);
        }
        let id = random_id()?;
        let (cancel, rx) = watch::channel(false);
        let (input, irx) = mpsc::channel(16);
        let terminal = Arc::new(Terminal {
            id: id.clone(),
            input,
            cancel,
            data: Mutex::new(TerminalData {
                frames: VecDeque::new(),
                closed: false,
                last_seen: Instant::now(),
            }),
        });
        let mut cmd = self.runtime.command("harness_pty.py");
        cmd.args([
            req.action.name(),
            req.client.name(),
            "--project",
            project,
            "--rows",
            &req.rows.to_string(),
            "--cols",
            &req.cols.to_string(),
        ])
        .stdin(Stdio::piped());
        let child = cmd.spawn().map_err(|_| HarnessError::Failed)?;
        state.terminal = Some(terminal.clone());
        tokio::spawn(terminal_task(terminal, child, req, rx, irx));
        Ok(json!({"id": id}))
    }
    fn terminal(&self, id: &str) -> Result<Arc<Terminal>> {
        lock(&self.state)
            .terminal
            .as_ref()
            .filter(|t| t.id == id)
            .cloned()
            .ok_or(HarnessError::Missing)
    }
    pub fn poll(&self, id: &str) -> Result<Value> {
        Ok(self.terminal(id)?.poll())
    }
    pub fn input(&self, id: &str, body: Value) -> Result<Value> {
        let frame = validate_input(body)?;
        let terminal = self.terminal(id)?;
        if matches!(frame, Input::Cancel) {
            terminal.cancel.send_replace(true);
            // Keep the launch slot occupied until the old PTY is reaped.
            lock(&terminal.data).frames.clear();
        } else {
            let mut data = lock(&terminal.data);
            if data.closed || *terminal.cancel.borrow() {
                return Err(HarnessError::Missing);
            }
            terminal.input.try_send(frame).map_err(|e| match e {
                mpsc::error::TrySendError::Closed(_) => HarnessError::Missing,
                mpsc::error::TrySendError::Full(_) => HarnessError::Busy,
            })?;
            data.last_seen = Instant::now();
        }
        Ok(json!({"ok": true}))
    }
    pub async fn shutdown(&self) {
        {
            let state = lock(&self.state);
            if let Some(job) = &state.job {
                let _ = job.cancel.send(true);
            }
            if let Some(term) = &state.terminal {
                let _ = term.cancel.send(true);
            }
        }
        let _ = timeout(Duration::from_secs(4), async {
            loop {
                let done = {
                    let state = lock(&self.state);
                    !state.job.as_ref().is_some_and(|j| j.running())
                        && !state.terminal.as_ref().is_some_and(|t| !t.closed())
                };
                if done {
                    break;
                }
                sleep(Duration::from_millis(40)).await;
            }
        })
        .await;
        if let Some(term) = &lock(&self.state).terminal {
            term.clear();
        }
    }
}

async fn collect(
    mut cmd: Command,
    limit: Duration,
    cancel: Option<watch::Receiver<bool>>,
) -> Result<Vec<u8>> {
    let mut child = cmd.spawn().map_err(|_| HarnessError::Failed)?;
    let pid = child.id();
    let mut out = child.stdout.take().ok_or(HarnessError::Failed)?;
    let mut cancel = cancel;
    let work = async {
        let mut data = Vec::new();
        let read = async {
            (&mut out)
                .take(64 * 1024 + 1)
                .read_to_end(&mut data)
                .await?;
            Ok::<(), std::io::Error>(())
        };
        let ((), status) =
            tokio::try_join!(read, child.wait()).map_err(|_| HarnessError::Failed)?;
        if !status.success() || data.len() > 64 * 1024 {
            return Err(HarnessError::Failed);
        }
        Ok(data)
    };
    let (result, interrupted) = tokio::select! {
        biased;
        _ = async {
            if let Some(rx) = &mut cancel {
                if !*rx.borrow() { let _ = rx.changed().await; }
            } else { std::future::pending::<()>().await; }
        } => (Err(HarnessError::Failed), true),
        res = timeout(limit, work) => match res {
            Ok(result) => (result, false),
            Err(_) => (Err(HarnessError::Failed), true),
        },
    };
    if interrupted || child.id().is_some() {
        if let Some(pid) = pid {
            // Installer children are in this new process group (curl, gpg,
            // verified version probe). No broad kill by process name.
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGTERM,
            );
            sleep(Duration::from_millis(100)).await;
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        let _ = timeout(Duration::from_secs(1), child.wait()).await;
    }
    result
}

async fn terminal_task(
    t: Arc<Terminal>,
    mut child: Child,
    req: TerminalRequest,
    mut cancel: watch::Receiver<bool>,
    mut inputs: mpsc::Receiver<Input>,
) {
    let mut ready = false;
    let start = Instant::now();
    let (idle_limit, max_lifetime) = req.action.lifetime();
    let pid = child.id();
    if let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) {
        let mut reader = BufReader::new(stdout);
        let mut buffer = Vec::new();
        loop {
            let (idle, can_read) = {
                let d = lock(&t.data);
                (
                    d.last_seen.elapsed() > idle_limit,
                    d.frames.len() < FRAME_QUEUE,
                )
            };
            if idle || start.elapsed() > max_lifetime || *cancel.borrow() {
                break;
            }
            let mut bounded = (&mut reader).take((MAX_FRAME + 1 - buffer.len()) as u64);
            tokio::select! {
                biased;
                _ = cancel.changed() => { break; }
                input = inputs.recv() => {
                    let Some(input) = input else { break; };
                    let Ok(mut encoded) = serde_json::to_vec(&input) else { break; };
                    encoded.push(b'\n');
                    if !matches!(timeout(Duration::from_secs(1), stdin.write_all(&encoded)).await, Ok(Ok(()))) { break; }
                }
                read = bounded.read_until(b'\n', &mut buffer), if can_read => {
                    if !matches!(read, Ok(n) if n > 0) || buffer.len() > MAX_FRAME || buffer.last() != Some(&b'\n') { break; }
                    let Ok(frame) = serde_json::from_slice::<Frame>(&buffer) else { break; };
                    buffer.clear();
                    let valid = match &frame {
                        Frame::Ready { client, action } => !ready && *client == req.client && *action == req.action,
                        Frame::Output { data } => ready && data.len() <= 10924 && STANDARD.decode(data).is_ok_and(|b| !b.is_empty() && b.len() <= 8192),
                        Frame::Exit { code } => ready && *code <= 255,
                    };
                    if !valid { break; }
                    if matches!(frame, Frame::Ready { .. }) { ready = true; }
                    let normal = matches!(frame, Frame::Exit { .. });
                    let mut data=lock(&t.data);
                    if data.closed || *cancel.borrow() {break;}
                    data.frames.push_back(frame);
                    if normal { break; }
                }
                _ = sleep(Duration::from_millis(100)) => {}
            }
        }
        // Closing private stdin is a protocol disconnect: bridge kills its own
        // PTY session, including ordinary grandchildren, before exiting.
        drop(stdin);
    }
    if timeout(Duration::from_secs(2), child.wait()).await.is_err() {
        if let Some(pid) = pid {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGTERM,
            );
        }
        if timeout(Duration::from_secs(1), child.wait()).await.is_err() {
            let _ = child.start_kill();
            let _ = timeout(Duration::from_millis(250), child.wait()).await;
        }
    }
    {
        let mut d = lock(&t.data);
        // Preserve already validated output for a reconnecting poller on EOF.
        // Explicit cancellation still discards all private terminal data.
        if *cancel.borrow() {
            d.frames.clear();
        }
        d.closed = true;
    }
    // Bounded in-memory output retention even if no caller ever polls again.
    sleep(idle_limit).await;
    t.clear();
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_login_handoffs_allow_browser_round_trip_but_stay_bounded() {
        assert_eq!(TerminalAction::Login.lifetime(), (LOGIN_IDLE, LOGIN_MAX));
        assert_eq!(TerminalAction::Run.lifetime(), (TERM_IDLE, TERM_MAX));
        assert!(LOGIN_IDLE > TERM_IDLE && LOGIN_MAX < TERM_MAX);
    }

    #[test]
    fn install_error_outcome_is_fixed_and_cannot_claim_success() {
        let result = serde_json::from_str::<InstallOutcome>(r#"{"failure":"dns"}"#).unwrap();
        assert!(matches!(result, InstallOutcome::Failure(f) if f.message().contains("DNS")));
        assert!(serde_json::from_str::<InstallOutcome>(r#"{"failure":"arbitrary text"}"#).is_err());
        assert!(
            serde_json::from_str::<InstallOutcome>(r#"{"failure":"dns","secret":"do not expose"}"#)
                .is_err()
        );
    }

    use super::*;
    #[test]
    fn strict_input_and_consumable_frames() {
        assert!(validate_input(json!({"type":"input","data":"YQ=="})).is_ok());
        assert!(validate_input(json!({"type":"input","data":"bad!!!"})).is_err());
        assert!(validate_input(json!({"type":"resize","rows":501,"cols":1})).is_err());
        assert!(validate_input(json!({"type":"exec","command":"sh"})).is_err());
        assert!(validate_input(json!({"type":"cancel","command":"sh"})).is_err());
        assert!(
            validate_input(json!({"type":"input","data":STANDARD.encode(vec![0; MAX_INPUT+1])}))
                .is_err()
        );
        assert!(!safe_version("1.2.3;sh"));
        assert!(safe_version("0.180.0"));
    }
    #[test]
    fn desktop_cannot_enable_harnesses() {
        assert!(matches!(
            Harnesses::new(false).available(Path::new("/home/accord/Projects/default")),
            Err(HarnessError::Unavailable)
        ));
        assert!(matches!(
            Harnesses::new(true).available(Path::new("/tmp/project")),
            Err(HarnessError::Unavailable)
        ));
    }
    #[test]
    fn poll_drains_bounded_queue_and_closed() {
        let (tx, _rx) = mpsc::channel(1);
        let (cancel, _) = watch::channel(false);
        let t = Terminal {
            id: "fixture".into(),
            input: tx,
            cancel,
            data: Mutex::new(TerminalData {
                frames: (0..5)
                    .map(|_| Frame::Output {
                        data: "YQ==".into(),
                    })
                    .collect(),
                closed: true,
                last_seen: Instant::now(),
            }),
        };
        let first = t.poll();
        assert_eq!(first["frames"].as_array().unwrap().len(), 4);
        assert_eq!(first["closed"], false);
        let second = t.poll();
        assert_eq!(second["frames"].as_array().unwrap().len(), 1);
        assert_eq!(second["closed"], true);
    }
    fn fixture_runtime(home: &Path, scripts: PathBuf) -> Harnesses {
        let mut h = Harnesses::new(true);
        h.runtime = Runtime {
            python: "/usr/bin/python3".into(),
            scripts,
            home: home.to_owned(),
        };
        h
    }

    #[tokio::test]
    async fn actual_manager_and_private_pty_fixture() {
        if nix::unistd::geteuid().is_root() || !Path::new("/usr/bin/python3").is_file() {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let base = home.path();
        let workspace = base.join("Projects/default");
        fs::create_dir_all(&workspace).unwrap();
        let generation = base
            .join(".local/share/accordcode-harnesses/opencode")
            .join(format!("1.2.3-{}", "a".repeat(64)));
        fs::create_dir_all(&generation).unwrap();
        let cli = generation.join("opencode");
        fs::write(&cli, b"#!/bin/sh\ntest -t 0 && test -t 1 || exit 17\nprintf 'fixture-ready\\n'\nread -r input\nstty size\nprintf 'got:%s\\n' \"$input\"\n").unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(generation.join("accordcode-receipt.json"), serde_json::to_vec(&json!({
            "client":"opencode", "version":"1.2.3", "sha256":"a".repeat(64), "provenance":"github_release_sha256"
        })).unwrap()).unwrap();
        fs::create_dir_all(base.join(".local/bin")).unwrap();
        std::os::unix::fs::symlink(&cli, base.join(".local/bin/opencode")).unwrap();
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../mobile-linux")
            .canonicalize()
            .unwrap();
        let h = fixture_runtime(base, scripts);
        let status = h.status().await.unwrap();
        assert!(
            status["harnesses"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["client"] == "opencode" && s["launch_ready"] == true)
        );
        let id = h
            .start_terminal(
                "default",
                json!({"client":"opencode", "action":"run", "rows":24, "cols":80}),
            )
            .await
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(h.poll("wrong-id").is_err());
        assert!(
            h.install(json!({"client":"codex","action":"install","confirm":true}))
                .is_err()
        );
        let mut received = Vec::new();
        timeout(Duration::from_secs(5), async {
            loop {
                let poll = h.poll(&id).unwrap();
                for frame in poll["frames"].as_array().unwrap() {
                    if frame["type"] == "output" {
                        received.extend(STANDARD.decode(frame["data"].as_str().unwrap()).unwrap());
                    }
                }
                if String::from_utf8_lossy(&received).contains("fixture-ready") {
                    break;
                }
                assert_ne!(poll["closed"], true);
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        h.input(&id, json!({"type":"resize","rows":35,"cols":100}))
            .unwrap();
        h.input(
            &id,
            json!({"type":"input","data":STANDARD.encode(b"hello\n")}),
        )
        .unwrap();
        timeout(Duration::from_secs(5), async {
            loop {
                let poll = h.poll(&id).unwrap();
                for frame in poll["frames"].as_array().unwrap() {
                    if frame["type"] == "output" {
                        received.extend(STANDARD.decode(frame["data"].as_str().unwrap()).unwrap());
                    }
                }
                if poll["closed"] == true {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(String::from_utf8_lossy(&received).contains("got:hello"));
        assert!(String::from_utf8_lossy(&received).contains("35 100"));
        assert!(
            h.input(&id, json!({"type":"resize","rows":20,"cols":80}))
                .is_err()
        );
        h.shutdown().await;
    }

    #[tokio::test]
    async fn installer_job_confirmation_and_cancel() {
        if !Path::new("/usr/bin/python3").is_file() {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let scripts = home.path().join("scripts");
        fs::create_dir(&scripts).unwrap();
        fs::write(scripts.join("harness.py"), "import time, json, sys\nif '--version' in sys.argv: time.sleep(30)\nprint(json.dumps({'client':'codex','version':'1.2.3','sha256':'a'*64,'provenance':'github_release_sha256','state':'managed'}))\n").unwrap();
        let h = fixture_runtime(home.path(), scripts);
        assert!(
            h.install(json!({"client":"codex","action":"install","confirm":false}))
                .is_err()
        );
        assert!(
            h.install(
                json!({"client":"codex","action":"install","confirm":true,"version":"evil;rm"})
            )
            .is_err()
        );
        let id = h
            .install(json!({"client":"codex","action":"install","confirm":true}))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        timeout(Duration::from_secs(5), async {
            while h.job_status(&id).unwrap()["state"] == "running" {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(h.job_status(&id).unwrap()["state"], "done");
        let id = h
            .install(json!({"client":"codex","action":"update","confirm":true,"version":"1.2.3"}))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        h.job_cancel(&id).unwrap();
        timeout(Duration::from_secs(5), async {
            while h.job_status(&id).unwrap()["state"] == "running" {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(h.job_status(&id).unwrap()["state"], "error");
        assert_eq!(
            h.job_status(&id).unwrap()["progress"],
            "Installation cancelled"
        );
        h.shutdown().await;
    }
}
