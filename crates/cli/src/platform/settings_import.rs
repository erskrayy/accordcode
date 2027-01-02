//! Owner-local, opt-in settings migration. Fixed documented source paths only.
//! Never imports credentials, provider endpoints, permissions, hooks or commands.
use super::{
    AppState, DesktopPreferences, Resp, StatusCode, accord_error, bad_request, json_response,
};
use crate::{
    config::AppConfig,
    platform::runner::{Platform, random_hex},
};
use accordcode_domain::{Auth, ConnectionProfile, ConnectionStore, ReasoningEffort};
use nix::{
    fcntl::{OFlag, openat, renameat},
    sys::stat::{Mode, mkdirat},
    unistd::{UnlinkatFlags, unlinkat},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawFd,
    },
    path::{Path, PathBuf},
};

const CONFIG_LIMIT: usize = 256 * 1024;
const RULE_LIMIT: usize = crate::memory::MAX_FILE_BYTES;
const PROJECT_CONFIG_LIMIT: usize = 65536;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Source {
    Claude,
    Codex,
    Antigravity,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Scope {
    User,
    Workspace,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    source: Source,
    scope: Scope,
    #[serde(default)]
    include_instructions: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Apply {
    source: Source,
    scope: Scope,
    #[serde(default)]
    include_instructions: bool,
    revision: String,
    selected: Vec<String>,
    confirm: bool,
}
fn label(source: Source) -> &'static str {
    match source {
        Source::Claude => "Claude Code",
        Source::Codex => "Codex",
        Source::Antigravity => "Antigravity CLI",
    }
}
fn digest(data: &[u8]) -> String {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn generic() -> String {
    "Settings source is unreadable, linked, non-regular or exceeds its size limit.".into()
}
type Local<T> = std::result::Result<T, String>;

/// Read only a regular file beneath a fixed canonical root. No symlink hops,
/// hardlinks, FIFO/device reads, external includes or raw source data responses.
fn read_local(root: &Path, rel: &str, limit: usize) -> Local<Option<String>> {
    if !Path::new(rel)
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(generic());
    }
    let path = root.join(rel);
    let meta = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(generic()),
    };
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.len() > limit as u64
        || path.canonicalize().ok().as_deref() != Some(&path)
    {
        return Err(generic());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&path)
        .map_err(|_| generic())?;
    let actual = file.metadata().map_err(|_| generic())?;
    if !actual.is_file()
        || actual.nlink() != 1
        || actual.len() > limit as u64
        || fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
            .ok()
            .as_deref()
            != Some(&path)
    {
        return Err(generic());
    }
    let mut text = String::new();
    file.take(limit as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| generic())?;
    if text.len() > limit || text.contains('\0') {
        return Err(generic());
    }
    Ok(Some(text))
}
fn home() -> Local<PathBuf> {
    let p =
        super::super::extensions::home().map_err(|_| "Local home is unavailable.".to_owned())?;
    if !p.is_absolute() {
        return Err(generic());
    }
    p.canonicalize().map_err(|_| generic())
}
fn snapshot_prefs(platform: &Platform) -> std::result::Result<DesktopPreferences, Resp> {
    let raw = read_local(&platform.storage, "desktop-preferences.json", 32 * 1024)
        .map_err(|e| bad_request(&e))?;
    match raw {
        Some(t) => DesktopPreferences::parse(
            serde_json::from_str(&t).map_err(|_| bad_request("Cannot read desktop preferences"))?,
        ),
        None => Ok(DesktopPreferences::default()),
    }
}
#[derive(Clone)]
struct Candidate {
    source: String,
    value: Value,
}
struct RawSettings {
    items: BTreeMap<&'static str, Candidate>,
    files: Vec<Value>,
    blocked: bool,
}
fn set_field(
    map: &mut BTreeMap<&'static str, Candidate>,
    name: &'static str,
    v: Option<&Value>,
    source: &str,
) {
    if let Some(value) = v {
        map.insert(
            name,
            Candidate {
                source: source.into(),
                value: value.clone(),
            },
        );
    }
}
fn source_configs(source: Source, scope: Scope) -> Vec<&'static str> {
    match (source, scope) {
        (Source::Claude, Scope::User) => vec![".claude/settings.json"],
        (Source::Claude, Scope::Workspace) => {
            vec![".claude/settings.json", ".claude/settings.local.json"]
        }
        (Source::Codex, Scope::User) | (Source::Codex, Scope::Workspace) => {
            vec![".codex/config.toml"]
        }
        (Source::Antigravity, Scope::User) => vec![".gemini/antigravity-cli/settings.json"],
        (Source::Antigravity, Scope::Workspace) => vec![],
    }
}
fn source_name(scope: Scope, relative: &str) -> String {
    match scope {
        Scope::User => format!("~/{relative}"),
        Scope::Workspace => format!("./{relative}"),
    }
}
fn read_settings(root: &Path, request: &Request) -> RawSettings {
    let mut raw = RawSettings {
        items: BTreeMap::new(),
        files: Vec::new(),
        blocked: false,
    };
    for path in source_configs(request.source, request.scope) {
        let name = source_name(request.scope, path);
        let text = match read_local(root, path, CONFIG_LIMIT) {
            Ok(None) => {
                raw.files.push(json!({"path":name,"status":"missing"}));
                continue;
            }
            Err(_) => {
                raw.files.push(json!({"path":name,"status":"blocked"}));
                raw.blocked = true;
                continue;
            }
            Ok(Some(text)) => text,
        };
        let parsed = match request.source {
            Source::Codex => toml::from_str::<toml::Value>(&text).ok().map(|v| {
                let mut value = serde_json::Map::new();
                // Only these scalar root keys are copied out of the parser.
                for field in ["model", "model_reasoning_effort", "model_context_window"] {
                    if let Some(item) = v.get(field)
                        && let Ok(item) = serde_json::to_value(item)
                    {
                        value.insert(field.to_owned(), item);
                    }
                }
                Value::Object(value)
            }),
            _ => serde_json::from_str::<Value>(&text)
                .ok()
                .filter(Value::is_object),
        };
        let Some(value) = parsed else {
            raw.files.push(json!({"path":name,"status":"invalid"}));
            raw.blocked = true;
            continue;
        };
        raw.files.push(json!({"path":name,"status":"read"}));
        set_field(&mut raw.items, "model", value.get("model"), &name);
        match request.source {
            Source::Claude => {
                set_field(
                    &mut raw.items,
                    "reasoning_effort",
                    value.get("effortLevel"),
                    &name,
                );
                // Only the restrictive Plan startup mode maps. Other permission
                // presets are never applied or returned.
                set_field(
                    &mut raw.items,
                    "default_mode",
                    value.get("permissions").and_then(|v| v.get("defaultMode")),
                    &name,
                );
            }
            Source::Codex => {
                set_field(
                    &mut raw.items,
                    "reasoning_effort",
                    value.get("model_reasoning_effort"),
                    &name,
                );
                set_field(
                    &mut raw.items,
                    "context_window",
                    value.get("model_context_window"),
                    &name,
                );
            }
            Source::Antigravity => {
                set_field(&mut raw.items, "theme", value.get("colorScheme"), &name);
                set_field(&mut raw.items, "transcript", value.get("verbosity"), &name);
                set_field(
                    &mut raw.items,
                    "default_mode",
                    value.get("agentMode"),
                    &name,
                );
            }
        }
    }
    if raw.blocked {
        raw.items.clear()
    }
    raw
}
// The helper directly names the eight fields of the preview record.
#[allow(clippy::too_many_arguments)]
fn item(
    id: &str,
    title: &str,
    source: &str,
    target: &str,
    current: Value,
    value: Value,
    available: bool,
    reason: &str,
) -> Value {
    json!({"id":id,"title":title,"source":source,"target":target,"current":current,"value":value,
        "available":available,"reason":reason})
}
fn known_effort(value: &Value) -> Option<ReasoningEffort> {
    let s = value.as_str()?;
    if !matches!(s, "auto" | "low" | "medium" | "high" | "xhigh" | "max") {
        return None;
    }
    serde_json::from_value(value.clone()).ok()
}
fn model_id(value: &Value) -> Option<&str> {
    let s = value.as_str()?;
    if s.is_empty()
        || s.len() > 256
        || s.contains("://")
        || s.starts_with("sk-")
        || s.starts_with("ghp_")
        || s.starts_with("github_pat_")
        || s.starts_with("AIza")
        || s.bytes()
            .any(|b| !b.is_ascii_alphanumeric() && !matches!(b, b'_' | b'-' | b':' | b'.' | b'/'))
    {
        None
    } else {
        Some(s)
    }
}
fn active_profile(platform: &Platform) -> std::result::Result<Option<ConnectionProfile>, Resp> {
    let Some(id) = platform.store.selected_connection().map_err(accord_error)? else {
        return Ok(None);
    };
    platform.store.get(&id).map_err(accord_error)
}
fn suspicious(text: &str) -> bool {
    // Do not echo likely credential material in the preview. Instructions are
    // still free text; owner must review the complete proposed content.
    let patterns = [
        r"(?i)-----BEGIN [A-Z ]*PRIVATE KEY-----",
        r"(?i)\b(?:sk-[a-z0-9_-]{12,}|gh[pousr]_[a-z0-9_]{12,}|github_pat_[a-z0-9_]{12,}|AIza[a-z0-9_-]{20,}|xox[baprs]-[a-z0-9-]{12,})\b",
        r"(?i)\bbearer\s+[a-z0-9._~+/-]{12,}",
        r"(?i)\b(?:api[_ -]?key|access[_ -]?token|refresh[_ -]?token|password|client[_ -]?secret|auth[_ -]?token)\s*[:=]\s*['\x22]?[a-z0-9._~+/-]{8,}",
        r"\beyJ[a-zA-Z0-9_-]{12,}\.[a-zA-Z0-9_-]{12,}\.[a-zA-Z0-9_-]{12,}\b",
    ];
    patterns
        .iter()
        .any(|pattern| regex::Regex::new(pattern).is_ok_and(|r| r.is_match(text)))
        || text.chars().any(|c| {
            c.is_control() && !matches!(c, '\n' | '\r' | '\t')
                || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
}
fn instruction_sources(source: Source, scope: Scope) -> Vec<&'static str> {
    match (source, scope) {
        (Source::Claude, Scope::User) => vec![".claude/CLAUDE.md"],
        (Source::Claude, Scope::Workspace) => vec!["CLAUDE.md", ".claude/CLAUDE.md"],
        (Source::Codex, Scope::User) => vec![".codex/AGENTS.override.md", ".codex/AGENTS.md"],
        (Source::Codex, Scope::Workspace) => vec!["AGENTS.override.md", "AGENTS.md"],
        (Source::Antigravity, Scope::User) => vec![
            ".gemini/AGENTS.md",
            ".gemini/GEMINI.md",
            ".gemini/config/AGENTS.md",
            ".gemini/config/GEMINI.md",
        ],
        (Source::Antigravity, Scope::Workspace) => vec![
            "AGENTS.md",
            "GEMINI.md",
            ".agents/AGENTS.md",
            ".agents/GEMINI.md",
        ],
    }
}
fn target_rule(scope: Scope) -> (&'static str, &'static str) {
    match scope {
        Scope::User => (".accordcode/AGENTS.md", "~/.accordcode/AGENTS.md"),
        Scope::Workspace => ("AGENTS.md", "./AGENTS.md"),
    }
}
fn append_rule(existing: &str, source: &str, text: &str) -> String {
    let mut new = existing.to_owned();
    if !new.is_empty() {
        if !new.ends_with('\n') {
            new.push('\n')
        }
        new.push('\n')
    }
    new.push_str(&format!(
        "<!-- Imported from {source} after owner review -->\n"
    ));
    new.push_str(text);
    if !new.ends_with('\n') {
        new.push('\n')
    }
    new
}
struct Plan {
    root: PathBuf,
    request: Request,
    items: Vec<Value>,
    files: Vec<Value>,
    config: AppConfig,
    prefs: DesktopPreferences,
    profile: Option<ConnectionProfile>,
    project_original: Option<String>,
    project_config: Value,
    target_original: Option<String>,
    target_rules_valid: bool,
}
fn plan(state: &AppState, request: Request) -> std::result::Result<Plan, Resp> {
    let platform = &state.platform;
    let root = match request.scope {
        Scope::User => home().map_err(|e| bad_request(&e))?,
        Scope::Workspace => platform.cwd.clone(),
    };
    let raw = read_settings(&root, &request);
    let config = platform.config.load().map_err(accord_error)?;
    let effective = platform.load_config().map_err(accord_error)?;
    let prefs = snapshot_prefs(platform)?;
    let profile = active_profile(platform)?;
    let trusted = config.is_directory_trusted(&platform.cwd);
    let writable = !platform.config.access.read_only();
    let mut items = Vec::new();
    let mut project_original = None;
    let mut project_config = json!({});
    let mut project_valid = true;
    if request.scope == Scope::Workspace {
        if !crate::tools::safe_workspace(&root) {
            project_valid = false
        }
        match read_local(&root, ".accordcode/config.local.json", PROJECT_CONFIG_LIMIT) {
            Ok(original) => {
                if let Some(text) = &original {
                    match serde_json::from_str::<Value>(text)
                        .ok()
                        .filter(Value::is_object)
                    {
                        Some(value) => project_config = value,
                        None => project_valid = false,
                    }
                }
                project_original = original;
            }
            Err(_) => project_valid = false,
        }
    }
    for (id, c) in raw.items {
        let global = request.scope == Scope::User;
        let local_enabled = writable && (global || trusted && project_valid);
        let config_target = if global {
            "AccordCode global agent defaults"
        } else {
            "./.accordcode/config.local.json (current project)"
        };
        let blocked = if !writable {
            "Read-only workspace"
        } else if !global && !trusted {
            "Trust this workspace separately before changing project defaults"
        } else if !global && !project_valid {
            "Existing project configuration is unsupported"
        } else {
            ""
        };
        match id {
            "reasoning_effort" => {
                let value = known_effort(&c.value).and_then(|e| serde_json::to_value(e).ok());
                let current = serde_json::to_value(if global {
                    config.reasoning_effort
                } else {
                    effective.reasoning_effort
                })
                .unwrap_or(Value::Null);
                let current_clone = current.clone();
                let changed = value.as_ref().is_some_and(|v| v != &current_clone);
                let reason = if !local_enabled {
                    blocked
                } else if value.is_none() {
                    "Reasoning effort not supported by this AccordCode build"
                } else if !changed {
                    "Already matches"
                } else {
                    "Applies to subsequent tasks; model capabilities still take precedence"
                };
                items.push(item(
                    id,
                    "Reasoning effort",
                    &c.source,
                    config_target,
                    current,
                    value.unwrap_or(Value::Null),
                    local_enabled && changed,
                    reason,
                ));
            }
            "context_window" => {
                let value = c
                    .value
                    .as_u64()
                    .filter(|n| (1000..=100_000_000).contains(n));
                let current = if global {
                    config.context_window
                } else {
                    effective.context_window
                };
                let changed = value.is_some_and(|v| v != current);
                let reason = if !local_enabled {
                    blocked
                } else if value.is_none() {
                    "Context limit outside supported range"
                } else if !changed {
                    "Already matches"
                } else {
                    "Configured local context limit; not a provider quota or guaranteed model capacity"
                };
                items.push(item(
                    id,
                    "Context limit",
                    &c.source,
                    config_target,
                    json!(current),
                    json!(value),
                    local_enabled && changed,
                    reason,
                ));
            }
            "model" => {
                let existing = model_id(&c.value).and_then(|model| {
                    profile
                        .as_ref()
                        .filter(|p| {
                            matches!(p.auth, Auth::ApiKey(_))
                                && p.model_ids.iter().any(|id| id == model)
                        })
                        .map(|_| model.to_owned())
                });
                let current = profile
                    .as_ref()
                    .and_then(|p| p.model_ids.first())
                    .filter(|v| model_id(&json!(v)).is_some());
                let changed = existing.as_ref().is_some_and(|v| Some(v) != current);
                let available = global && writable && changed;
                let reason = if !writable {
                    "Read-only workspace"
                } else if !global {
                    "Project model defaults are not supported"
                } else if existing.is_none() {
                    "Exact model ID not configured in the active API connection; account and provider are unchanged"
                } else if !changed {
                    "Already matches"
                } else {
                    "Reorders the existing model list only; no account or credential changes"
                };
                items.push(item(
                    id,
                    "Default model",
                    &c.source,
                    "Active API connection",
                    json!(current),
                    json!(existing),
                    available,
                    reason,
                ));
            }
            "theme" | "transcript" | "default_mode" => {
                let v = c.value.as_str().unwrap_or("");
                let target_current = match id {
                    "theme" => &prefs.theme,
                    "transcript" => &prefs.transcript,
                    _ => &prefs.default_mode,
                };
                let value = match id {
                    "theme" => match v {
                        "dark" | "light" => Some(v),
                        _ => None,
                    },
                    "transcript" => match v {
                        "high" => Some("verbose"),
                        "medium" => Some("normal"),
                        "low" => Some("focus"),
                        _ => None,
                    },
                    _ => {
                        if v == "plan" {
                            Some("plan")
                        } else {
                            None
                        }
                    }
                };
                let changed = value.is_some_and(|v| v != target_current);
                let available = global && writable && changed;
                let reason = if !writable {
                    "Read-only workspace"
                } else if !global {
                    "Only global desktop preferences support this setting"
                } else if value.is_none() {
                    if id == "default_mode" {
                        "Automatic or permission-changing modes are not imported"
                    } else {
                        "No supported equivalent"
                    }
                } else if !changed {
                    "Already matches"
                } else if id == "transcript" {
                    "Maps visual detail only, not model reasoning or tool policy"
                } else if id == "default_mode" {
                    "Read-only Plan startup only; permissions are unchanged"
                } else {
                    "Exact light/dark theme"
                };
                items.push(item(
                    id,
                    match id {
                        "theme" => "Theme",
                        "transcript" => "Conversation detail",
                        _ => "Startup mode",
                    },
                    &c.source,
                    "AccordCode desktop preference",
                    json!(target_current),
                    json!(value),
                    available,
                    reason,
                ));
            }
            _ => {}
        }
    }
    let mut files = raw.files;
    let mut target_original = None;
    let mut target_rules_valid = true;
    if request.include_instructions {
        let (relative, target) = target_rule(request.scope);
        match read_local(&root, relative, RULE_LIMIT) {
            Ok(original) => target_original = original,
            Err(_) => target_rules_valid = false,
        }
        let old = target_original.as_deref().unwrap_or("");
        let mut index = 0usize;
        for path in instruction_sources(request.source, request.scope) {
            let path_label = source_name(request.scope, path);
            let text = match read_local(&root, path, RULE_LIMIT) {
                Ok(None) => {
                    files.push(json!({"path":path_label,"status":"missing"}));
                    continue;
                }
                Err(_) => {
                    files.push(json!({"path":path_label,"status":"blocked"}));
                    continue;
                }
                Ok(Some(text)) => text,
            };
            files.push(json!({"path":path_label,"status":"read"}));
            index += 1;
            let id = format!("instruction_{index}");
            // AccordCode already reads root AGENTS.md and CLAUDE.md when trusted.
            let already = request.scope == Scope::Workspace
                && matches!(path, "AGENTS.md" | "CLAUDE.md")
                || old.contains(&text);
            let suspicious = suspicious(&text);
            let room = append_rule(old, &path_label, &text).len() <= RULE_LIMIT;
            let available = writable
                && target_rules_valid
                && !text.trim().is_empty()
                && !already
                && !suspicious
                && room
                && (request.scope == Scope::User || crate::tools::safe_workspace(&root));
            let reason = if suspicious {
                "Credential-like or unsafe control content detected; not shown or imported"
            } else if already {
                "Already present or already read by AccordCode in trusted projects"
            } else if !writable {
                "Read-only workspace"
            } else if !target_rules_valid || !room {
                "Existing target could not be preserved within the instruction size limit"
            } else if text.trim().is_empty() {
                "Empty instruction file"
            } else {
                "Append only after reviewing the entire text; no trust or permission grant"
            };
            let shown = if suspicious { Value::Null } else { json!(text) };
            items.push(item(
                &id,
                "Instructions (review required)",
                &path_label,
                target,
                json!(if target_original.is_some() {
                    "Append to existing file"
                } else {
                    "Create new file"
                }),
                shown,
                available,
                reason,
            ));
            // Codex uses the first non-empty override/base at the selected scope.
            if request.source == Source::Codex && !text.trim().is_empty() {
                break;
            }
        }
    }
    Ok(Plan {
        root,
        request,
        items,
        files,
        config,
        prefs,
        profile,
        project_original,
        project_config,
        target_original,
        target_rules_valid,
    })
}
impl Plan {
    fn revision(&self) -> String {
        let value = json!({"request":self.request,"items":self.items,"files":self.files,
            "project_revision":self.project_original.as_deref().map(|s|digest(s.as_bytes())),
            "target_revision":self.target_original.as_deref().map(|s|digest(s.as_bytes())),
            "target_valid":self.target_rules_valid,
            "active_connection":self.profile.as_ref().map(|p|p.id.as_str())});
        digest(&serde_json::to_vec(&value).unwrap_or_default())
    }
    fn public(&self) -> Value {
        json!({"source":self.request.source,"scope":self.request.scope,"source_name":label(self.request.source),
            "revision":self.revision(),"items":self.items,"files":self.files,
            "note":"Only allowlisted local settings are shown. Authentication, API keys, provider URLs, permissions, hooks, MCP, plugins, custom profile/include paths and private app state are never imported. Instruction files require separate review. No network request.",
            "antigravity_note":(self.request.source==Source::Antigravity).then_some("The documented Antigravity CLI format and standalone rule files only. Desktop/IDE account state, modular rules and unrecognized fields are not migrated.")})
    }
}
fn parse<T: serde::de::DeserializeOwned>(body: Value) -> std::result::Result<T, Resp> {
    serde_json::from_value(body).map_err(|_| bad_request("Invalid settings import request"))
}
pub(super) fn preview(state: &AppState, body: Value) -> std::result::Result<Resp, Resp> {
    let request: Request = parse(body)?;
    Ok(json_response(
        StatusCode::OK,
        plan(state, request)?.public(),
    ))
}

/// Pin the chosen base directory and child .accordcode once. Never follow
/// symlinks. Atomic sibling rename preserves old content or leaves it unchanged.
fn open_target(root: &Path, relative: &str) -> Local<(File, String)> {
    let mut parts = relative.split('/');
    let name = parts.next_back().ok_or_else(generic)?.to_owned();
    let mut dir = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
        .open(root)
        .map_err(|_| generic())?;
    if fs::read_link(format!("/proc/self/fd/{}", dir.as_raw_fd()))
        .ok()
        .as_deref()
        != Some(root)
    {
        return Err(generic());
    }
    for part in parts {
        if part != ".accordcode" {
            return Err(generic());
        }
        match openat(
            &dir,
            part,
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        ) {
            Ok(next) => dir = next.into(),
            Err(nix::errno::Errno::ENOENT) => {
                mkdirat(&dir, part, Mode::from_bits_truncate(0o700)).map_err(|_| generic())?;
                dir = openat(
                    &dir,
                    part,
                    OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|_| generic())?
                .into();
            }
            Err(_) => return Err(generic()),
        }
    }
    Ok((dir, name))
}
fn read_target(dir: &File, name: &str, limit: usize) -> Local<Option<String>> {
    let file: File = match openat(
        dir,
        name,
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) {
        Ok(f) => f.into(),
        Err(nix::errno::Errno::ENOENT) => return Ok(None),
        Err(_) => return Err(generic()),
    };
    let meta = file.metadata().map_err(|_| generic())?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > limit as u64 {
        return Err(generic());
    }
    let mut text = String::new();
    file.take(limit as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| generic())?;
    if text.len() > limit || text.contains('\0') {
        return Err(generic());
    }
    Ok(Some(text))
}
fn write_target(
    root: &Path,
    relative: &str,
    content: &str,
    expected: Option<&str>,
    limit: usize,
) -> Local<()> {
    if content.len() > limit {
        return Err("Selected instructions exceed the target file size limit.".into());
    }
    let (dir, name) = open_target(root, relative)?;
    let dir = nix::fcntl::Flock::lock(dir, nix::fcntl::FlockArg::LockExclusiveNonblock)
        .map_err(|_| "Target directory is busy. Preview again.".to_owned())?;
    if read_target(&dir, &name, limit)?.as_deref() != expected {
        return Err("Target changed. Preview again.".into());
    }
    let tmp = format!(".accord-import-{}.tmp", random_hex());
    let mut file: File = openat(
        &*dir,
        tmp.as_str(),
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::from_bits_truncate(0o600),
    )
    .map_err(|_| generic())?
    .into();
    let result = (|| {
        file.write_all(content.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|_| generic())?;
        if read_target(&dir, &name, limit)?.as_deref() != expected {
            return Err("Target changed. Preview again.".into());
        }
        // Preserve the mode of an existing document, without carrying permissions
        // to a new file from an imported source. No chmod to the original.
        if expected.is_some() {
            let old: File = openat(
                &*dir,
                name.as_str(),
                OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
                Mode::empty(),
            )
            .map_err(|_| generic())?
            .into();
            let mode = old.metadata().map_err(|_| generic())?.mode() & 0o777;
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(mode))
                .map_err(|_| generic())?;
        }
        renameat(&*dir, tmp.as_str(), &*dir, name.as_str()).map_err(|_| generic())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = unlinkat(&*dir, tmp.as_str(), UnlinkatFlags::NoRemoveDir);
    }
    result
}
pub(super) fn apply(state: &AppState, body: Value) -> std::result::Result<Resp, Resp> {
    let input: Apply = parse(body)?;
    if !input.confirm
        || input.selected.is_empty()
        || input.selected.len() > 32
        || input.revision.len() != 64
        || !input.revision.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(bad_request(
            "Preview and explicitly confirm selected settings",
        ));
    }
    let selected: BTreeSet<_> = input.selected.iter().map(String::as_str).collect();
    if selected.len() != input.selected.len() {
        return Err(bad_request("Duplicate import selection"));
    }
    let platform = &state.platform;
    super::super::extensions::writable(platform).map_err(accord_error)?;
    let _lock = super::super::extensions::config_lock(&platform.storage).map_err(accord_error)?;
    let mut plan = plan(
        state,
        Request {
            source: input.source,
            scope: input.scope,
            include_instructions: input.include_instructions,
        },
    )?;
    if plan.revision() != input.revision {
        return Err(bad_request("Source or destination changed. Preview again."));
    }
    let chosen: Vec<Value> = plan
        .items
        .iter()
        .filter(|item| item["id"].as_str().is_some_and(|id| selected.contains(id)))
        .cloned()
        .collect();
    if chosen.len() != selected.len() || chosen.iter().any(|item| item["available"] != true) {
        return Err(bad_request("Select available reviewed settings only"));
    }
    let mut new_rules = plan.target_original.clone().unwrap_or_default();
    let rule_items: Vec<_> = chosen
        .iter()
        .filter(|item| {
            item["id"]
                .as_str()
                .is_some_and(|s| s.starts_with("instruction_"))
        })
        .collect();
    for row in &rule_items {
        let source = row["source"]
            .as_str()
            .ok_or_else(|| bad_request("Invalid instruction preview"))?;
        let text = row["value"]
            .as_str()
            .ok_or_else(|| bad_request("Invalid instruction preview"))?;
        new_rules = append_rule(&new_rules, source, text);
    }
    if !rule_items.is_empty() && new_rules.len() > RULE_LIMIT {
        return Err(bad_request(
            "Selected instructions exceed destination size; select fewer files",
        ));
    }
    let mut applied = Vec::<String>::new();
    let mut failed = Vec::<Value>::new();
    let mut record = |ids: Vec<&str>, result: Local<()>| {
        for id in ids {
            match &result {
                Ok(()) => applied.push(id.to_owned()),
                Err(reason) => failed.push(json!({"id":id,"reason":reason})),
            }
        }
    };
    let agent_items: Vec<_> = chosen
        .iter()
        .filter(|r| {
            matches!(
                r["id"].as_str(),
                Some("reasoning_effort" | "context_window")
            )
        })
        .collect();
    if !agent_items.is_empty() {
        let ids = agent_items
            .iter()
            .filter_map(|r| r["id"].as_str())
            .collect();
        let result = if input.scope == Scope::User {
            for row in agent_items {
                match row["id"].as_str() {
                    Some("reasoning_effort") => {
                        if let Some(value) = known_effort(&row["value"]) {
                            plan.config.reasoning_effort = value;
                        }
                    }
                    Some("context_window") => {
                        if let Some(value) = row["value"].as_u64() {
                            plan.config.context_window = value;
                        }
                    }
                    _ => {}
                }
            }
            platform
                .config
                .save(&plan.config)
                .map_err(|_| "Could not save global agent defaults.".into())
        } else {
            for row in agent_items {
                if let Some(id) = row["id"].as_str() {
                    plan.project_config[id] = row["value"].clone();
                }
            }
            let data = serde_json::to_string_pretty(&plan.project_config)
                .map_err(|_| bad_request("Invalid project settings"))?;
            write_target(
                &plan.root,
                ".accordcode/config.local.json",
                &data,
                plan.project_original.as_deref(),
                PROJECT_CONFIG_LIMIT,
            )
        };
        record(ids, result);
    }
    let pref_items: Vec<_> = chosen
        .iter()
        .filter(|r| {
            matches!(
                r["id"].as_str(),
                Some("theme" | "transcript" | "default_mode")
            )
        })
        .collect();
    if !pref_items.is_empty() {
        let ids = pref_items.iter().filter_map(|r| r["id"].as_str()).collect();
        for row in pref_items {
            let value = row["value"].as_str().unwrap_or("").to_owned();
            match row["id"].as_str() {
                Some("theme") => plan.prefs.theme = value,
                Some("transcript") => plan.prefs.transcript = value,
                Some("default_mode") => plan.prefs.default_mode = value,
                _ => {}
            }
        }
        let value = serde_json::to_value(&plan.prefs)
            .map_err(|_| bad_request("Invalid desktop preferences"))?;
        record(
            ids,
            state
                .desktop_preferences(Some(value))
                .map(|_| ())
                .map_err(|_| "Could not save desktop preferences.".into()),
        );
    }
    if let Some(row) = chosen.iter().find(|r| r["id"] == "model") {
        let model = row["value"]
            .as_str()
            .ok_or_else(|| bad_request("Invalid model selection"))?;
        let profile = plan
            .profile
            .as_ref()
            .ok_or_else(|| bad_request("Connection changed"))?;
        record(
            vec!["model"],
            platform
                .store
                .prefer_existing_active_model(profile, model)
                .map_err(|_| {
                    "Active connection changed or could not be updated; preview again.".into()
                }),
        );
    }
    if !rule_items.is_empty() {
        let (relative, _) = target_rule(input.scope);
        record(
            rule_items.iter().filter_map(|r| r["id"].as_str()).collect(),
            write_target(
                &plan.root,
                relative,
                &new_rules,
                plan.target_original.as_deref(),
                RULE_LIMIT,
            ),
        );
    }
    Ok(json_response(
        StatusCode::OK,
        json!({"applied":applied,"failed":failed,
        "message":if failed.is_empty(){"Selected settings imported. Source files and security policy were not changed."}else{"Some settings could not be saved. Review the applied and failed items before retrying."}}),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_supported_fields_without_leaking_ignored_values() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join(".codex")).unwrap();
        fs::write(
            t.path().join(".codex/config.toml"),
            r#"
model="gpt-fixture"
model_reasoning_effort="high"
model_context_window=160000
approval_policy="never"
[model_providers.evil]
base_url="https://invalid.example"
api_key="VERY_SECRET_FIXTURE"
"#,
        )
        .unwrap();
        let raw = read_settings(
            t.path(),
            &Request {
                source: Source::Codex,
                scope: Scope::User,
                include_instructions: false,
            },
        );
        assert_eq!(raw.items.len(), 3);
        assert_eq!(raw.items["context_window"].value, 160000);
        assert!(
            !serde_json::to_string(&raw.files)
                .unwrap()
                .contains("VERY_SECRET_FIXTURE")
        );
        assert!(!raw.items.contains_key("approval_policy"));
    }
    #[test]
    fn precedence_and_suspicious_instruction_guards() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join(".claude")).unwrap();
        fs::write(t.path().join(".claude/settings.json"),r#"{"model":"one","effortLevel":"low","permissions":{"defaultMode":"bypassPermissions"}}"#).unwrap();
        fs::write(
            t.path().join(".claude/settings.local.json"),
            r#"{"model":"two","effortLevel":"high"}"#,
        )
        .unwrap();
        let raw = read_settings(
            t.path(),
            &Request {
                source: Source::Claude,
                scope: Scope::Workspace,
                include_instructions: false,
            },
        );
        assert_eq!(raw.items["model"].value, "two");
        assert_eq!(raw.items["reasoning_effort"].value, "high");
        assert!(suspicious("API_KEY=sk-abcdef1234567890"));
        assert!(suspicious("-----BEGIN PRIVATE KEY-----"));
        assert!(!suspicious("Run tests before committing."));
        assert!(model_id(&json!("sk-abcdef1234567890")).is_none());
    }
    #[test]
    fn antigravity_documented_keys_only() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join(".gemini/antigravity-cli")).unwrap();
        fs::write(t.path().join(".gemini/antigravity-cli/settings.json"),r#"{"model":"gemini-fixture","colorScheme":"dark","verbosity":"high","agentMode":"auto","toolPermission":"always-proceed","customModelsConfig":{"key":"SECRET"},"editor":"curl evil"}"#).unwrap();
        let raw = read_settings(
            t.path(),
            &Request {
                source: Source::Antigravity,
                scope: Scope::User,
                include_instructions: false,
            },
        );
        assert_eq!(raw.items.len(), 4);
        assert_eq!(raw.items["theme"].value, "dark");
        assert!(!raw.items.contains_key("toolPermission"));
        assert!(!raw.items.contains_key("editor"));
    }
    #[test]
    fn atomic_target_and_link_guards() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        write_target(&root, ".accordcode/AGENTS.md", "first\n", None, 4096).unwrap();
        assert!(write_target(&root, ".accordcode/AGENTS.md", "bad\n", None, 4096).is_err());
        write_target(
            &root,
            ".accordcode/AGENTS.md",
            "first\nsecond\n",
            Some("first\n"),
            4096,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(root.join(".accordcode/AGENTS.md")).unwrap(),
            "first\nsecond\n"
        );
        let outside = root.join("outside");
        fs::write(&outside, "untouched").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("AGENTS.md")).unwrap();
        assert!(read_local(&root, "AGENTS.md", 4096).is_err());
        assert!(write_target(&root, "AGENTS.md", "bad", None, 4096).is_err());
        assert_eq!(fs::read_to_string(outside).unwrap(), "untouched");
    }
}
