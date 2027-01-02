#![recursion_limit = "512"]

mod agent;
mod background;
mod commands;
mod config;
mod connections;
mod council_engine;
mod file_search;
mod host_ssh;
mod lsp;
mod mcp;
mod mcp_auth;
mod memory;
mod models;
mod native_browser;
mod platform;
mod pricing;
mod providers;
mod question;
mod routine;
mod session;
mod shell_env;
mod shell_terminal;
mod skills;
mod terminal;
mod terminal_input;
mod tools;
mod tui;
mod tui_connections;
mod tui_input;
mod tui_theme;
mod web_fetch;
mod workspace_tools;

use std::{
    ffi::OsString,
    io::{self, IsTerminal, Read},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use accordcode_claude_bridge::{ClaudeProcessBridge, ConnectionsUi, ProcessOptions};
use accordcode_connections::SecretToolStore;
use accordcode_domain::{
    AccordError, CONTRACT_VERSION, Cancellation, ClaudeBridge, ClaudeLaunch, ConnectionId,
    ConnectionStore, Result,
};
use tokio::net::UnixListener;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Json,
    StreamJson,
}

#[derive(Clone, Debug, Default)]
pub struct LaunchOptions {
    pub storage: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub model: Option<String>,
    pub fallback_model: Option<String>,
    pub plan: bool,
    pub write_mode: bool,
    pub tools: Option<Vec<String>>,
    pub access: tools::ToolAccess,
    pub arena: bool,
    pub budget: Option<String>,
    pub resume: Option<String>,
    pub resume_picker: bool,
    pub session_id: Option<String>,
    pub session_name: Option<String>,
    pub no_session_persistence: bool,
    pub prompt: Option<String>,
    pub print: bool,
    pub stream_input: bool,
    pub output_format: Option<OutputFormat>,
    pub json_schema: Option<Arc<ResponseSchema>>,
    pub plain: bool,
    pub background: bool,
    pub worktree: Option<String>,
    pub tmux: bool,
}

#[derive(Debug)]
pub struct ResponseSchema {
    source: String,
    validator: jsonschema::Validator,
}

impl ResponseSchema {
    fn parse(source: &str) -> Result<Self> {
        if source.len() > 32 * 1024 {
            return Err(AccordError::invalid("--json-schema exceeds 32 KiB"));
        }
        let schema: serde_json::Value = serde_json::from_str(source)
            .map_err(|e| AccordError::invalid(format!("Invalid --json-schema JSON: {e}")))?;
        let validator = jsonschema::validator_for(&schema).map_err(|e| {
            AccordError::invalid(format!("Invalid --json-schema at #{}", e.instance_path))
        })?;
        Ok(Self {
            source: schema.to_string(),
            validator,
        })
    }

    fn validate(&self, text: &str) -> Result<serde_json::Value> {
        let value = serde_json::from_str(text)
            .map_err(|e| AccordError::invalid(format!("Expected JSON response: {e}")))?;
        self.validator.validate(&value).map_err(|e| {
            AccordError::invalid(format!(
                "Response violates --json-schema at #{} (rule #{})",
                e.instance_path, e.schema_path
            ))
        })?;
        Ok(value)
    }
}

fn usage() -> &'static str {
    "AccordCode — terminal coding agent
Usage:
  accordcode [agent] [prompt]                 interactive TUI (prompt sent on start)
  accordcode [agent] --print \"<prompt>\"       non-interactive, answer to stdout
  accordcode --print - [--input-format text|stream-json]  read stdin until EOF
  accordcode --print PROMPT --output-format text|json|stream-json
  accordcode --print PROMPT --json-schema '<JSON>'  require a matching JSON answer
  accordcode --permission-mode auto|plan|write  default write (confirm edits)
  accordcode --print <prompt> --fallback-model <id>   switch on HTTP 429 or 5xx
  accordcode --tools read_file,glob,grep|none   restrict model tools for this process
  accordcode --allowed-tools LIST --disallowed-tools LIST  deny takes priority over allow
  accordcode --sandbox read-only|workspace-write  confine tools to workspace directories
  accordcode --add-dir DIR                    include another workspace (repeatable)
  accordcode --no-network                     disable web tools and isolate shell networking
  accordcode --host-environment              allow user PATH and owned SSH-agent in a write sandbox
  accordcode [agent] --plan                   start in read-only plan mode
  accordcode resume | [agent] --resume [<id>] | --continue
  accordcode [agent] --cwd <path> --model <name> --budget <tokens|$amount>
  accordcode --session-id <id> --name <title>  create a new session (either flag optional)
  accordcode --print <prompt> --no-session-persistence  skip chat log and snapshots
  accordcode --plain [options]                line-mode REPL without mouse capture
  accordcode --bg PROMPT                      run a detached task
  accordcode --worktree NAME [--tmux]          start in a new sibling checkout at HEAD
  accordcode tasks [list|logs ID|attach ID|queue ID TEXT|stop ID|resume ID|clean|--help] [--storage DIR]
  accordcode --storage <directory> [options]
  accordcode --help | --version
  accordcode claude <storage-directory> [connection-id] [-- <Claude arguments>]
  accordcode connections <storage-directory> [operation]
  accordcode serve [--host 127.0.0.1] [--port PORT] [--token TOKEN] [--storage DIR] [--cwd DIR]
  accordcode providers --stdio [--storage DIR]  private provider adapter RPC
  accordcode acp [--storage DIR] [--cwd DIR]   Agent Client Protocol over stdio
  accordcode remote <url> [--token TOKEN] <sessions|watch|prompt|cancel>
  accordcode update [--check|--apply] [--manifest URL] [--storage DIR]"
}

fn parse_options(arguments: &[OsString]) -> Result<Option<LaunchOptions>> {
    let strings: Vec<String> = arguments
        .iter()
        .map(|value| value.to_string_lossy().into_owned())
        .collect();
    let mut options = LaunchOptions::default();
    let mut index = 0usize;
    if strings.first().is_some_and(|value| value == "resume") {
        index = 1;
        if let Some(id) = strings.get(1).filter(|value| !value.starts_with('-')) {
            options.resume = Some(id.clone());
            index = 2;
        } else {
            options.resume_picker = true;
        }
    } else if strings.first().is_some_and(|value| value == "agent") {
        index = 1;
    }
    let mut input_format = None;
    let mut mode = None;
    let mut denied = None;
    let mut prompt_parts = Vec::new();
    while index < strings.len() {
        let argument = strings[index].as_str();
        match argument {
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(None);
            }
            "--release-identity" => {
                let (build, revision) = platform::update::identity();
                println!(
                    "AccordCode {} {build} {revision}",
                    env!("CARGO_PKG_VERSION")
                );
                return Ok(None);
            }
            "--version" | "-V" => {
                println!(
                    "accordcode {} (contract {CONTRACT_VERSION})",
                    env!("CARGO_PKG_VERSION")
                );
                return Ok(None);
            }
            "--no-session-persistence" => options.no_session_persistence = true,
            arg if matches!(
                arg.split_once('=').map_or(arg, |(key, _)| key),
                "--session-id" | "--name"
            ) =>
            {
                let (key, value) = match arg.split_once('=') {
                    Some(pair) => pair,
                    None => {
                        index += 1;
                        let value = strings
                            .get(index)
                            .filter(|v| !v.starts_with('-'))
                            .ok_or_else(|| {
                                AccordError::invalid(format!("{arg} requires a value"))
                            })?;
                        (arg, value.as_str())
                    }
                };
                if key == "--name" {
                    if value.trim().is_empty()
                        || value.chars().count() > 120
                        || value.chars().any(char::is_control)
                    {
                        return Err(AccordError::invalid(
                            "Session name must contain 1–120 printable characters",
                        ));
                    }
                    options.session_name = Some(value.trim().to_owned());
                } else {
                    session::validate_id(value)?;
                    if value == "continue" {
                        return Err(AccordError::invalid("Reserved session ID: continue"));
                    }
                    options.session_id = Some(value.to_owned());
                }
            }
            "--plain" => options.plain = true,
            "--bg" => options.background = true,
            "--tmux" => options.tmux = true,
            "--plan" => options.plan = true,
            "--no-network" => options.access.no_network = true,
            "--host-environment" => options.access.host_environment = true,
            #[cfg(feature = "council")]
            "--arena" => options.arena = true,
            flag if matches!(
                flag.split('=').next(),
                Some(
                    "--fallback-model"
                        | "--worktree"
                        | "--input-format"
                        | "--output-format"
                        | "--json-schema"
                        | "--tools"
                        | "--allowed-tools"
                        | "--disallowed-tools"
                        | "--sandbox"
                        | "--add-dir"
                        | "--permission-mode"
                )
            ) =>
            {
                let value = if let Some((_, value)) = flag.split_once('=') {
                    value
                } else {
                    index += 1;
                    strings.get(index).map(String::as_str).unwrap_or_default()
                };
                if flag.split('=').next() == Some("--worktree") {
                    if options.worktree.is_some() || session::validate_id(value).is_err() {
                        return Err(AccordError::invalid(
                            "Specify one --worktree NAME using letters, digits, hyphens or underscores",
                        ));
                    }
                    options.worktree = Some(value.to_owned());
                } else if flag.split('=').next() == Some("--json-schema") {
                    if options.json_schema.is_some() {
                        return Err(AccordError::invalid("Specify --json-schema only once"));
                    }
                    options.json_schema = Some(Arc::new(ResponseSchema::parse(value)?));
                } else if flag.split('=').next() == Some("--sandbox") {
                    if options.access.sandbox.is_some() {
                        return Err(AccordError::invalid("Specify --sandbox only once"));
                    }
                    options.access.sandbox = Some(match value {
                        "read-only" => tools::Sandbox::ReadOnly,
                        "workspace-write" => tools::Sandbox::WorkspaceWrite,
                        _ => {
                            return Err(AccordError::invalid(
                                "Expected --sandbox read-only or workspace-write",
                            ));
                        }
                    });
                } else if flag.split('=').next() == Some("--add-dir") {
                    if value.is_empty()
                        || value.starts_with('-')
                        || value.chars().any(char::is_control)
                    {
                        return Err(AccordError::invalid("--add-dir requires a directory"));
                    }
                    options.access.extra_dirs.push(PathBuf::from(value));
                } else if flag.split('=').next() == Some("--fallback-model") {
                    if options.fallback_model.is_some()
                        || value.trim().is_empty()
                        || value.starts_with('-')
                        || value.chars().any(char::is_control)
                    {
                        return Err(AccordError::invalid("Specify one --fallback-model <id>"));
                    }
                    options.fallback_model = Some(value.to_owned());
                } else if flag.split('=').next() == Some("--permission-mode") {
                    if mode.is_some() || !matches!(value, "auto" | "plan" | "write") {
                        return Err(AccordError::invalid(
                            "Specify one --permission-mode auto, plan or write",
                        ));
                    }
                    mode = Some(value);
                } else if let Some(key @ ("--tools" | "--allowed-tools" | "--disallowed-tools")) =
                    flag.split('=').next()
                {
                    let target = if key == "--disallowed-tools" {
                        &mut denied
                    } else {
                        &mut options.tools
                    };
                    if target.is_some() {
                        return Err(AccordError::invalid(format!("Duplicate tool list: {key}")));
                    }
                    let mut names = Vec::new();
                    if value != "none" {
                        for name in value.split(',').map(str::trim) {
                            if !tools::TOOL_NAMES.contains(&name) {
                                return Err(AccordError::invalid(format!(
                                    "Expected {key} none or names from {}",
                                    tools::TOOL_NAMES.join(", ")
                                )));
                            }
                            names.push(name.to_owned());
                        }
                    }
                    *target = Some(names);
                } else if flag.starts_with("--input-format") {
                    input_format = Some(match value {
                        "text" => false,
                        "stream-json" => true,
                        _ => {
                            return Err(AccordError::invalid(
                                "--input-format expects text or stream-json",
                            ));
                        }
                    });
                } else {
                    options.output_format = Some(match value {
                        "text" => OutputFormat::Text,
                        "json" => OutputFormat::Json,
                        "stream-json" => OutputFormat::StreamJson,
                        _ => {
                            return Err(AccordError::invalid(
                                "--output-format expects text, json or stream-json",
                            ));
                        }
                    });
                }
            }
            "--print" => {
                options.print = true;
                index += 1;
                let prompt = strings
                    .get(index)
                    .ok_or_else(|| AccordError::invalid("--print requires a prompt"))?;
                prompt_parts.push(prompt.clone());
            }
            "--continue" => options.resume = Some("continue".to_owned()),
            "--resume" => {
                if let Some(id) = strings
                    .get(index + 1)
                    .filter(|value| !value.starts_with('-'))
                {
                    options.resume = Some(id.clone());
                    index += 1;
                } else {
                    options.resume_picker = true;
                }
            }
            "--cwd" => {
                index += 1;
                let path = strings
                    .get(index)
                    .ok_or_else(|| AccordError::invalid("--cwd requires a path"))?;
                options.cwd = Some(PathBuf::from(path));
            }
            "--model" => {
                index += 1;
                let model = strings
                    .get(index)
                    .ok_or_else(|| AccordError::invalid("--model requires a model name"))?;
                options.model = Some(model.clone());
            }
            "--budget" => {
                index += 1;
                let budget = strings.get(index).ok_or_else(|| {
                    AccordError::invalid("--budget requires a token count or $amount")
                })?;
                options.budget = Some(budget.clone());
            }
            "--storage" => {
                index += 1;
                let storage = strings
                    .get(index)
                    .ok_or_else(|| AccordError::invalid("--storage requires a directory"))?;
                options.storage = Some(PathBuf::from(storage));
            }
            other if other.starts_with("--print=") => {
                options.print = true;
                prompt_parts.push(other["--print=".len()..].to_owned());
            }
            other if other.starts_with("--resume=") => {
                options.resume = Some(other["--resume=".len()..].to_owned());
            }
            other if other.starts_with("--cwd=") => {
                options.cwd = Some(PathBuf::from(&other["--cwd=".len()..]));
            }
            other if other.starts_with("--model=") => {
                options.model = Some(other["--model=".len()..].to_owned());
            }
            other if other.starts_with("--budget=") => {
                options.budget = Some(other["--budget=".len()..].to_owned());
            }
            other if other.starts_with('-') => {
                return Err(AccordError::invalid(format!(
                    "Unknown option: {other}. Use --help"
                )));
            }
            other => prompt_parts.push(other.to_owned()),
        }
        index += 1;
    }
    if !prompt_parts.is_empty() {
        options.prompt = Some(prompt_parts.join(" "));
    }
    if options.tmux
        && (options.worktree.is_none() || options.background || options.print || options.plain)
    {
        return Err(AccordError::invalid(
            "--tmux requires an interactive --worktree NAME",
        ));
    }
    if options.worktree.is_some() {
        if options.storage.as_ref().is_some_and(|p| p.is_relative())
            || options.access.extra_dirs.iter().any(|p| p.is_relative())
        {
            return Err(AccordError::invalid(
                "Use absolute --storage and --add-dir paths with --worktree",
            ));
        }
        options
            .access
            .sandbox
            .get_or_insert(tools::Sandbox::WorkspaceWrite);
    }
    if options.background {
        if options.arena
            || options.plain
            || options.resume.is_some()
            || options.resume_picker
            || options.no_session_persistence
            || options.prompt.as_deref() == Some("-")
        {
            return Err(AccordError::invalid(
                "--bg needs a new persistent task with an inline prompt",
            ));
        }
        options.print = true;
        options
            .output_format
            .get_or_insert(OutputFormat::StreamJson);
    }
    if let Some(stream) = input_format {
        if !options.print || options.prompt.as_deref() != Some("-") {
            return Err(AccordError::invalid("--input-format requires --print -"));
        }
        options.stream_input = stream;
    }
    if options.fallback_model.is_some() && !options.print {
        return Err(AccordError::invalid("--fallback-model requires --print"));
    }
    if options.json_schema.is_some() && !options.print {
        return Err(AccordError::invalid("--json-schema requires --print"));
    }
    if options.output_format.is_some() && !options.print {
        return Err(AccordError::invalid("--output-format requires --print"));
    }
    if options.print
        && options
            .prompt
            .as_deref()
            .is_none_or(|prompt| prompt.trim().is_empty())
    {
        return Err(AccordError::invalid("--print requires a non-empty prompt"));
    }
    if options.access.read_only() {
        if matches!(mode, Some("auto" | "write")) {
            return Err(AccordError::invalid(
                "--sandbox read-only conflicts with the selected permission mode",
            ));
        }
        options.plan = true;
    }
    if options.plan && matches!(mode, Some("auto" | "write")) {
        return Err(AccordError::invalid(
            "--plan conflicts with the selected permission mode",
        ));
    }
    options.plan |= mode == Some("plan");
    options.write_mode = mode != Some("auto");
    if mode == Some("write") && (options.print || options.plain) {
        return Err(AccordError::invalid(
            "Write mode requires the full-screen TUI for confirmations",
        ));
    }
    let resume = options.resume.is_some() || options.resume_picker;
    let named = options.session_id.is_some() || options.session_name.is_some();
    if named && resume {
        return Err(AccordError::invalid(
            "--name and --session-id require a new session",
        ));
    }
    if options.no_session_persistence && (!options.print || resume || named) {
        return Err(AccordError::invalid(
            "--no-session-persistence requires --print without session or resume flags",
        ));
    }
    if let Some(denied) = denied {
        let allowed = options
            .tools
            .get_or_insert_with(|| tools::TOOL_NAMES.map(str::to_owned).to_vec());
        allowed.retain(|name| {
            !denied.contains(name)
                && !(name == "apply_patch" && denied.iter().any(|d| d == "edit_file"))
                && !(matches!(
                    name.as_str(),
                    "read_files" | "file_outline" | "file_stat" | "git_inspect"
                ) && denied.iter().any(|d| d == "read_file"))
        });
    }
    Ok(Some(options))
}

fn stdin_prompt(reader: impl Read, stream: bool) -> Result<String> {
    let mut input = String::new();
    reader
        .take(tui_input::INPUT_LIMIT as u64 + 1)
        .read_to_string(&mut input)
        .map_err(|_| AccordError::invalid("Cannot read UTF-8 prompt from stdin"))?;
    if input.len() > tui_input::INPUT_LIMIT {
        return Err(AccordError::invalid("stdin exceeds the prompt size limit"));
    }
    if input.trim().is_empty() {
        return Err(AccordError::invalid("Empty stdin prompt"));
    }
    if !stream {
        return Ok(input);
    }
    let mut prompt = String::new();
    for (index, line) in input.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let invalid =
            || AccordError::invalid(format!("Expected user text on stdin line {}", index + 1));
        let event: serde_json::Value = serde_json::from_str(line).map_err(|_| invalid())?;
        let message = event.get("message").unwrap_or(&event);
        if event["type"] != "user" || message.get("role").is_some_and(|role| role != "user") {
            return Err(invalid());
        }
        let text = message["content"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(invalid)?;
        if !prompt.is_empty() {
            prompt.push('\n');
        }
        prompt.push_str(text);
    }
    Ok(prompt)
}

#[test]
fn sandbox_launch_options() {
    let parse = |args: &[&str]| parse_options(&args.iter().map(OsString::from).collect::<Vec<_>>());
    let opts = parse(&[
        "--sandbox=read-only",
        "--no-network",
        "--add-dir",
        "../lib",
        "--add-dir=vendor",
    ])
    .unwrap()
    .unwrap();
    assert!(opts.plan && opts.access.read_only() && opts.access.no_network);
    assert_eq!(
        opts.access.extra_dirs,
        [PathBuf::from("../lib"), PathBuf::from("vendor")]
    );
    assert!(parse(&["--sandbox", "read-only", "--permission-mode=auto"]).is_err());
    assert!(parse(&["--sandbox=workspace-write", "--sandbox=read-only"]).is_err());
    assert!(parse(&["--sandbox=unknown"]).is_err());
    assert!(parse(&["--add-dir", "--plan"]).is_err());
    assert!(
        parse(&["--add-dir=/etc"])
            .unwrap()
            .unwrap()
            .access
            .prepare()
            .is_err()
    );
}

#[test]
fn stdin_print_input() {
    let parse = |args: &[&str]| parse_options(&args.iter().map(OsString::from).collect::<Vec<_>>());
    assert!(
        parse(&["--print", "-", "--input-format=stream-json"])
            .unwrap()
            .unwrap()
            .stream_input
    );
    assert!(parse(&["--input-format", "stream-json", "--print", "other"]).is_err());
    let data = r#"{"type":"user","content":"hello"}
{"type":"user","message":{"role":"user","content":"мир"}}"#;
    assert_eq!(stdin_prompt(data.as_bytes(), true).unwrap(), "hello\nмир");
    assert_eq!(stdin_prompt(data.as_bytes(), false).unwrap(), data);
    for bad in [
        " ",
        "{}",
        r#"{"type":"user","message":{"role":"system","content":"x"}}"#,
        "oops",
    ] {
        assert!(stdin_prompt(bad.as_bytes(), true).is_err());
    }
    assert!(stdin_prompt(vec![b'x'; tui_input::INPUT_LIMIT + 1].as_slice(), false).is_err());
}

fn prepare_options(mut options: LaunchOptions) -> Result<LaunchOptions> {
    if options.print && options.prompt.as_deref() == Some("-") {
        options.prompt = Some(stdin_prompt(io::stdin().lock(), options.stream_input)?);
    }
    if let Some(cwd) = &options.cwd {
        let canonical = std::fs::canonicalize(cwd)
            .map_err(|_| AccordError::invalid("--cwd directory does not exist"))?;
        if !canonical.is_dir() {
            return Err(AccordError::invalid("--cwd must be a directory"));
        }
        std::env::set_current_dir(&canonical)
            .map_err(|_| AccordError::invalid("Cannot change working directory"))?;
    }
    options.access.prepare()?;
    if let Some(name) = &options.worktree {
        let root = std::env::current_dir()
            .map_err(|_| AccordError::invalid("Cannot resolve repository"))?;
        let dir = create_worktree(&root, name)?;
        eprintln!("Worktree: {}", dir.display());
        std::env::set_current_dir(dir)
            .map_err(|_| AccordError::invalid("Cannot enter worktree"))?;
        options.access.prepare()?;
    }
    let storage = match options.storage.clone() {
        Some(storage) => storage,
        None => terminal::default_storage()?,
    };
    if !options.tmux
        && let Some(model) = &options.model
    {
        let store = connections::Store::open(&storage, SecretToolStore::default())?;
        let selected = store
            .selected_connection()?
            .ok_or_else(|| AccordError::invalid("Select a connection before --model"))?;
        let mut profile = store
            .get(&selected)?
            .ok_or_else(|| AccordError::invalid("Selected connection no longer exists"))?;
        let candidate = if profile.model_ids.contains(model)
            || profile
                .model_cache
                .as_ref()
                .is_some_and(|cache| cache.models.iter().any(|entry| &entry.id == model))
        {
            Some(model.clone())
        } else if let Ok(index) = model.parse::<usize>()
            && index > 0
            && index <= profile.model_ids.len()
        {
            Some(profile.model_ids[index - 1].clone())
        } else {
            None
        };
        let candidate = candidate.ok_or_else(|| {
            AccordError::invalid(format!("Unknown model for selected connection: {model}"))
        })?;
        profile.model_ids.retain(|entry| entry != &candidate);
        profile.model_ids.insert(0, candidate);
        store.save(&profile, None)?;
    }
    options.storage = Some(storage);
    Ok(options)
}

fn create_worktree(root: &Path, name: &str) -> Result<PathBuf> {
    let repo = root
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| AccordError::invalid("Invalid repository root"))?;
    if !root.join(".git").exists() {
        return Err(AccordError::invalid(
            "Run --worktree from the Git repository root",
        ));
    }
    let dir = root.with_file_name(format!("{repo}-accord-{name}"));
    if dir.symlink_metadata().is_ok() {
        return Err(AccordError::invalid("Worktree destination already exists"));
    }
    let status = std::process::Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "worktree",
            "add",
            "--quiet",
            "-b",
            &format!("accord/{name}"),
            "--",
        ])
        .arg(&dir)
        .arg("HEAD")
        .status();
    if !status.is_ok_and(|s| s.success()) {
        return Err(AccordError::invalid(
            "Cannot create Git worktree; check HEAD, branch name and destination",
        ));
    }
    Ok(dir)
}

fn start_tmux(name: &str, arguments: &[OsString]) -> std::io::Result<()> {
    let socket = format!("accord-{}", std::process::id());
    let status = std::process::Command::new("tmux")
        .env_remove("TMUX")
        .args([
            "-L",
            &socket,
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "-s",
            &format!("accord-{name}"),
            "-c",
        ])
        .arg(std::env::current_dir()?)
        .arg(std::env::current_exe()?)
        .arg("__tmux_worker")
        .args(arguments)
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other("tmux failed; worktree retained"));
    }
    println!("tmux -L {socket} attach");
    Ok(())
}

async fn launch_terminal(options: LaunchOptions) -> Result<()> {
    let storage = match &options.storage {
        Some(storage) => storage.clone(),
        None => terminal::default_storage()?,
    };
    if options.print || options.plain || !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        terminal::run(&storage, options.clone()).await
    } else {
        tui::run(&storage, options).await
    }
}

async fn launch_claude(storage: &Path, arguments: &[OsString]) -> Result<()> {
    let store = Arc::new(connections::Store::open(
        storage,
        SecretToolStore::default(),
    )?);
    let (connection_id, rest) = match arguments.split_first() {
        Some((id, rest)) if id != "--" => (
            ConnectionId::try_from(id.to_str().unwrap_or("").to_owned())?,
            rest,
        ),
        _ => (
            store
                .selected_connection()?
                .ok_or_else(|| AccordError::invalid("Select a connection first or pass its ID"))?,
            arguments,
        ),
    };
    if rest.first().is_some_and(|argument| argument != "--") {
        return Err(AccordError::invalid("Claude arguments must follow --"));
    }
    if store.cleanup_pending()? {
        eprintln!("Connection secret cleanup is pending. Run connections retry-cleanup.");
    }
    let project_dir = std::env::current_dir()
        .map_err(|_| AccordError::invalid("Cannot determine project directory"))?;
    let executable = std::env::current_exe()
        .map_err(|_| AccordError::invalid("Cannot determine AccordCode executable path"))?;
    let storage = std::fs::canonicalize(storage)
        .map_err(|_| AccordError::invalid("Cannot resolve connections directory"))?;
    let ui = ConnectionsUi::new(&executable, &storage)?;
    let listener = UnixListener::bind(ui.socket_path())
        .map_err(|_| AccordError::invalid("Cannot open private connection manager socket"))?;
    let options = ProcessOptions {
        config_dir: None,
        arguments: rest.iter().skip(1).cloned().collect(),
    };
    let bridge = ClaudeProcessBridge::new(Arc::clone(&store), connection_id.clone(), options);
    let launch = ClaudeLaunch {
        executable: PathBuf::from("claude"),
        project_dir,
        plugin_dir: ui.path().to_path_buf(),
    };
    tokio::select! {
        result = bridge.run(&launch, Cancellation::default()) => result,
        () = connections::serve(listener, store, connection_id) => {
            Err(AccordError::invalid("Connection manager socket stopped accepting requests"))
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    // Set this before starting any worker, native adapter, hook or PTY.
    // Inherited across fork/exec, including wrappers and indirect commands.
    #[cfg(target_os = "linux")]
    if nix::sys::prctl::set_no_new_privs().is_err() {
        eprintln!("Cannot enforce ordinary-user execution (NoNewPrivs)");
        return ExitCode::FAILURE;
    }
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if arguments.first().is_some_and(|arg| arg == "mcp-auth") {
        return match mcp_auth::command(&arguments[1..]).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    if arguments.first().is_some_and(|arg| arg == "providers") {
        return providers::command(&arguments[1..]).await;
    }
    if arguments.first().and_then(|value| value.to_str()) == Some("claude") {
        if arguments.len() < 3 {
            eprintln!(
                "Usage: accordcode claude <storage-directory> [connection-id] [-- <Claude arguments>]"
            );
            return ExitCode::from(2);
        }
        let result = launch_claude(Path::new(&arguments[1]), &arguments[2..]).await;
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    if arguments.first().and_then(|value| value.to_str()) == Some("connections") {
        if arguments.len() < 2 {
            eprintln!("Usage: accordcode connections <storage-directory> [operation]");
            return ExitCode::from(2);
        }
        let result = connections::command(Path::new(&arguments[1]), &arguments[2..]).await;
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    if arguments.first().is_some_and(|arg| arg == "tasks") {
        return background::exit(background::manage(&arguments[1..]).await);
    }
    if arguments.first().and_then(|value| value.to_str()) == Some("serve") {
        let args: Vec<String> = arguments[1..]
            .iter()
            .map(|v| v.to_string_lossy().into_owned())
            .collect();
        let result = platform::server::command(&args).await;
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    if arguments.first().and_then(|value| value.to_str()) == Some("acp") {
        let args: Vec<String> = arguments[1..]
            .iter()
            .map(|v| v.to_string_lossy().into_owned())
            .collect();
        let result = platform::acp::command(&args).await;
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    if arguments.first().and_then(|value| value.to_str()) == Some("remote") {
        let args: Vec<String> = arguments[1..]
            .iter()
            .map(|v| v.to_string_lossy().into_owned())
            .collect();
        let result = platform::remote::command(&args).await;
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    if arguments.first().and_then(|value| value.to_str()) == Some("update") {
        let args: Vec<String> = arguments[1..]
            .iter()
            .map(|v| v.to_string_lossy().into_owned())
            .collect();
        let result = platform::update::command(&args).await;
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    let worker = arguments.first().is_some_and(|arg| arg == "__bg_worker");
    let in_tmux = arguments.first().is_some_and(|arg| arg == "__tmux_worker");
    let mut options = match parse_options(&arguments[usize::from(worker || in_tmux)..]) {
        Ok(Some(options)) => options,
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    if in_tmux {
        options.worktree = None;
        options.cwd = None;
        options.tmux = false;
    }
    if options.background && !worker {
        return background::exit(background::spawn(&arguments));
    }
    let options = match prepare_options(options) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    if options.tmux
        && let Some(name) = &options.worktree
    {
        return background::exit(start_tmux(name, &arguments).map_err(Into::into));
    }
    if options.background {
        return background::exit(background::work(options).await);
    }
    let result = launch_terminal(options).await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[test]
fn session_launch_flags() {
    let parse = |args: &[&str]| parse_options(&args.iter().map(OsString::from).collect::<Vec<_>>());
    let opts = parse(&["--session-id=work_1", "--name", "Тест CLI"])
        .unwrap()
        .unwrap();
    assert_eq!(opts.session_id.as_deref(), Some("work_1"));
    assert_eq!(opts.session_name.as_deref(), Some("Тест CLI"));
    assert!(parse(&["--session-id", "../bad"]).is_err());
    assert!(parse(&["--name=x", "--continue"]).is_err());
    assert!(parse(&["--no-session-persistence"]).is_err());
    assert!(
        parse(&["--print", "hello", "--no-session-persistence"])
            .unwrap()
            .unwrap()
            .no_session_persistence
    );
}

#[test]
fn isolated_task_arguments() {
    let parse = |args: &[&str]| parse_options(&args.iter().map(OsString::from).collect::<Vec<_>>());
    assert!(parse(&["--worktree", "test-1", "--tmux", "task"]).is_ok());
    assert!(parse(&["--worktree=task", "--bg", "test"]).is_ok());
    for args in [
        &["--tmux"][..],
        &["--worktree=../etc"],
        &["--worktree=a", "--worktree=b"],
        &["--worktree=a", "--tmux", "--bg", "task"],
    ] {
        assert!(parse(args).is_err());
    }
}

#[test]
fn background_requires_new_noninteractive_task() {
    let parse = |args: &[&str]| parse_options(&args.iter().map(OsString::from).collect::<Vec<_>>());
    assert!(parse(&["--bg", "task", "--no-network"]).is_ok());
    for args in [
        &["--bg"][..],
        &["--bg", "--permission-mode=write", "task"],
        &["--bg", "--continue", "task"],
        &["--bg", "--arena", "task"],
        &["--bg", "--print", "-"],
    ] {
        assert!(parse(args).is_err());
    }
}

#[test]
fn tool_denials_take_priority_in_any_order() {
    let parse = |args: &[&str]| parse_options(&args.iter().map(OsString::from).collect::<Vec<_>>());
    for args in [
        ["--tools=grep,bash", "--disallowed-tools=bash"],
        ["--disallowed-tools=bash", "--allowed-tools=grep,bash"],
    ] {
        assert_eq!(
            parse(&args).unwrap().unwrap().tools,
            Some(vec!["grep".to_owned()])
        );
    }
    let names = parse(&["--disallowed-tools", "bash,grep"])
        .unwrap()
        .unwrap()
        .tools
        .unwrap();
    assert_eq!(names.len(), tools::TOOL_NAMES.len() - 2);
    assert!(!names.iter().any(|n| n == "bash" || n == "grep"));
    assert!(parse(&["--tools=none", "--allowed-tools=bash"]).is_err());
    assert!(parse(&["--disallowed-tools=bogus"]).is_err());
    assert_eq!(
        parse(&["--tools=apply_patch", "--disallowed-tools=edit_file"])
            .unwrap()
            .unwrap()
            .tools,
        Some(vec![])
    );
    assert_eq!(
        parse(&[
            "--tools=read_files,file_outline,file_stat,git_inspect",
            "--disallowed-tools=read_file"
        ])
        .unwrap()
        .unwrap()
        .tools,
        Some(vec![])
    );
    assert!(parse(&["--disallowed-tools=bash", "--disallowed-tools=grep"]).is_err());
}

#[test]
fn cli_tool_restrictions() {
    let parse = |arg: &str| parse_options(&[OsString::from(arg)]).map(|opts| opts.unwrap().tools);
    assert_eq!(parse("--tools=none").unwrap(), Some(vec![]));
    assert_eq!(
        parse("--tools=read_file,grep").unwrap(),
        Some(vec!["read_file".into(), "grep".into()])
    );
    assert!(parse("--tools=bogus").is_err());
    assert!(parse("--tools").is_err());
}

#[test]
fn launch_permission_modes() {
    let parse = |args: &[&str]| parse_options(&args.iter().map(OsString::from).collect::<Vec<_>>());
    assert!(parse(&[]).unwrap().unwrap().write_mode);
    assert!(
        parse(&["--permission-mode=write"])
            .unwrap()
            .unwrap()
            .write_mode
    );
    assert!(parse(&["--permission-mode", "plan"]).unwrap().unwrap().plan);
    assert!(parse(&["--permission-mode=write", "--plain"]).is_err());
    assert!(parse(&["--permission-mode=auto", "--plan"]).is_err());
    assert!(parse(&["--permission-mode=unknown"]).is_err());
}

#[test]
fn fallback_requires_one_id_and_print() {
    let parse = |args: &[&str]| parse_options(&args.iter().map(OsString::from).collect::<Vec<_>>());
    assert_eq!(
        parse(&["--print", "hi", "--fallback-model=backup"])
            .unwrap()
            .unwrap()
            .fallback_model
            .as_deref(),
        Some("backup")
    );
    assert!(parse(&["--fallback-model", "backup"]).is_err());
    assert!(parse(&["--print", "hi", "--fallback-model="]).is_err());
    assert!(
        parse(&[
            "--print",
            "hi",
            "--fallback-model",
            "b",
            "--fallback-model=c"
        ])
        .is_err()
    );
}
