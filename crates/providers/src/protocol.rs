use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

pub(crate) struct Turn {
    pub cwd: PathBuf,
    pub prompt: String,
    pub resume: Option<String>,
    pub model: Option<String>,
}

pub(crate) trait Protocol: Send {
    fn args(&self) -> Vec<String>;
    fn start(&mut self) -> Result<Vec<Action>, Failure>;
    fn receive(&mut self, frame: Value) -> Result<Vec<Action>, Failure>;
    fn decide(&mut self, id: &str, allow: bool) -> Result<Vec<Action>, Failure>;
    fn cancel(&mut self) -> Vec<Action>;
}

pub(crate) enum Action {
    Send(Value),
    CloseInput,
    Emit(Event),
    Finish,
    Fail(Failure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Unsupported,
    InvalidInput,
    Protocol,
    Authentication,
    Unavailable,
    Provider,
    Disconnected,
    Timeout,
    PermissionDenied,
    Busy,
    Cancelled,
}

// Keep the wire codes stable and never interpolate client stderr, RPC
// bodies, command lines or credentials into human-facing diagnostics.
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unsupported=>"The client does not support the requested operation or model.",
            Self::InvalidInput=>"Invalid request. Check the model, session ID and approval ticket.",
            Self::Protocol=>"Invalid or incomplete client frame. Check client compatibility and session state.",
            Self::Authentication=>"Authorization required. Use the original client's sign-in flow or check the selected API connection.",
            Self::Unavailable=>"Cannot launch the client. Check its installation and executable path.",
            Self::Provider=>"The provider reported a failure. Check the session before retrying.",
            Self::Disconnected=>"Connection lost. Inspect the existing session before sending another prompt.",
            Self::Timeout=>"Client timed out. Tool effects may have occurred. Inspect the session before retrying.",
            Self::PermissionDenied=>"The requested operation was denied.",
            Self::Busy=>"The client is busy. Check for an active turn.",
            Self::Cancelled=>"The turn was cancelled.",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolPhase {
    Started,
    Pending,
    InProgress,
    Completed,
    Failed,
    Declined,
    Cancelled,
    Generated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageScope {
    Call,
    Turn,
    Session,
    Thread,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Starting,
    Resuming,
    Connecting,
    Running,
    Retrying,
    PermissionDenied,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Progress {
    Plan,
    Diff,
    Mcp,
    UnsupportedRequest,
    PermissionDeclined,
    TaskStarted,
    TaskProgress,
    TaskNotification,
    CompactBoundary,
    Tool,
    Planning,
    Thinking,
    Compacted,
    CompactionFailed,
    Compacting,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Capabilities {
        catalog: crate::Catalog,
    },
    Finished {
        reason: Option<accordcode_domain::FinishReason>,
    },
    Cancelled,
    Error {
        code: Failure,
    },
    Message {
        text: String,
    },
    Tool {
        id: String,
        name: String,
        phase: ToolPhase,
    },
    Approval {
        id: String,
        tool: String,
        summary: String,
    },
    ApprovalClosed {
        id: String,
    },
    Progress {
        stage: Progress,
    },
    Status {
        state: Status,
    },
    Reconnect {
        attempt: u32,
    },
    SessionOptions {
        resume: bool,
        current_model: Option<String>,
        model_choices: Vec<String>,
    },
    Session {
        id: String,
        resumed: bool,
    },
    Context {
        used: u64,
        limit: u64,
    },
    Usage {
        scope: UsageScope,
        total: Option<u64>,
        input: Option<u64>,
        output: Option<u64>,
        cached: Option<u64>,
        cache_write: Option<u64>,
        reasoning: Option<u64>,
        cost_usd: Option<f64>,
    },
}

pub(crate) fn safe_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        && !looks_sensitive(value)
}

const MARKERS: &[&str] = &[
    "ghp_",
    "ghs_",
    "ghu_",
    "ghr_",
    "glpat-",
    "xoxs-",
    "xoxa-",
    "api-key=",
    "private_token",
    "client_secret",
    "cookie:",
    "authorization=",
    "password\":",
    "token\":",
    "api_key\":",
    "api-key\":",
    "github_pat_",
    "gho_",
    "xoxb-",
    "xoxp-",
    "eyjhbgcioi",
    "access_token",
    "refresh_token",
    "auth_token",
    "api_key=",
    "apikey=",
    "apikey:",
    "api-key:",
    "bearer ",
    "api_key:",
    "token=",
    "secret=",
    "password=",
    "authorization:",
    "-----begin ",
    "password:",
    "token:",
];

pub(crate) fn looks_sensitive(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower
        .match_indices("sk-")
        .any(|(i, _)| i == 0 || !lower.as_bytes()[i - 1].is_ascii_alphanumeric())
        || MARKERS.iter().any(|marker| lower.contains(marker))
}

/// A credential marker itself could be split over two message deltas.
pub(crate) fn possible_prefix(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    MARKERS
        .iter()
        .copied()
        .chain(["sk-"])
        .any(|marker| (1..marker.len()).any(|n| lower.ends_with(&marker[..n])))
}

/// Only show complete, recognizable commands. Never turn a redacted command into
/// an approval for something the user couldn't see.
pub(crate) fn safe_command(command: &str) -> bool {
    matches!(
        command,
        "pwd"
            | "ls"
            | "git status"
            | "git diff"
            | "git diff --stat"
            | "cargo test"
            | "cargo check"
            | "cargo build"
            | "cargo fmt --check"
            | "cargo test --workspace"
            | "cargo test --workspace --locked"
            | "cargo fmt --all -- --check"
            | "cargo clippy"
            | "cargo clippy --workspace --all-targets --locked -- -D warnings"
            | "ls -la"
            | "git status --short"
            | "git diff --check"
            | "npm test"
            | "npm run build"
            | "npm run lint"
            | "pytest"
            | "python -m pytest"
            | "python3 -m pytest"
            | "go test ./..."
    )
}

pub(crate) fn safe_path(cwd: &std::path::Path, path: &str) -> Option<String> {
    use std::path::{Component, Path};
    let path = Path::new(path);
    let relative = if path.is_absolute() {
        path.strip_prefix(cwd).ok()?
    } else {
        path
    };
    let name = relative.to_str()?;
    if name.is_empty()
        || name.len() > 256
        || looks_sensitive(name)
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
        || name.contains("//")
        || name.ends_with('/')
    {
        return None;
    }
    let mut current = cwd.to_owned();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        let lower = part.to_str()?.to_ascii_lowercase();
        if lower.starts_with('.')
            || [
                "credential",
                "secret",
                "token",
                "passwd",
                "password",
                "auth.json",
                "id_rsa",
                "id_ed25519",
                ".pem",
                ".key",
            ]
            .iter()
            .any(|s| lower.contains(s))
        {
            return None;
        }
        current.push(part);
        match current.symlink_metadata() {
            Ok(metadata) if metadata.is_symlink() => return None,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return None,
            _ => {}
        }
    }
    Some(name.to_owned())
}
