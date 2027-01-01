use crate::OutputFormat;
use serde_json::json;
use std::{
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use accordcode_connections::SecretToolStore;
use accordcode_domain::{
    AccordError, Cancellation, ConnectionProfile, ConnectionStore, ContentBlock, Message,
    MessageRole, ModelRef, Result,
};
use accordcode_gateway::HttpModelTransport;

use crate::{
    agent::{self, AgentEvent, AgentRun, Budget, PermissionPolicy, PermissionReply},
    commands,
    config::{AppConfig, ConfigStore},
    connections::{self, Store},
    council_engine::{self, CouncilEvent, CouncilMode, CouncilRequest},
    models,
    session::{
        SessionEvent, SessionLog, SessionState, SessionStore, TranscriptKind, human_tokens,
        metric_cost, new_session_id, summarize_costs_with, unix_seconds,
    },
    tools::TodoItem,
};

const MAX_MESSAGE_BYTES: usize = 32 * 1024;
const MAX_TURNS: usize = 12;

pub fn default_storage() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("ACCORDCODE_STORAGE").filter(|value| !value.is_empty()) {
        return Ok(path.into());
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .ok_or_else(|| AccordError::invalid("Set ACCORDCODE_STORAGE to a private directory"))?;
    Ok(base.join("accordcode/connections"))
}

struct Repl {
    cancel: Cancellation,
    store: Arc<Store>,
    config_store: Arc<ConfigStore>,
    config: AppConfig,
    session_store: SessionStore,
    session: Arc<SessionLog>,
    state: SessionState,
    history: Vec<Message>,
    todos: Arc<Mutex<Vec<TodoItem>>>,
    budget: Arc<Mutex<Budget>>,
    transport: Arc<HttpModelTransport<SecretToolStore>>,
    confirm: bool,
    plan: bool,
    cwd: PathBuf,
    turn: u64,
}

pub async fn run(storage: &Path, options: crate::LaunchOptions) -> Result<()> {
    run_with_cancel(storage, options, Cancellation::default(), None).await
}

pub async fn run_with_cancel(
    storage: &Path,
    options: crate::LaunchOptions,
    cancel: Cancellation,
    task: Option<&Path>,
) -> Result<()> {
    let store = Arc::new(connections::Store::open(
        storage,
        SecretToolStore::default(),
    )?);
    let mut config_store = ConfigStore::open(storage)?;
    config_store.tool_limit = options.tools.clone();
    config_store.access = options.access.clone();
    let config_store = Arc::new(config_store);
    let session_store = SessionStore::open(storage)?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let config = config_store.load_for(&cwd)?;
    if options.resume_picker && !options.print {
        return Err(AccordError::invalid(
            "Interactive session picker requires the full-screen TUI; pass --resume <id> or --continue",
        ));
    }
    let resume_id = match options.resume.as_deref() {
        Some("continue") | Some("--continue") => session_store.latest_id()?,
        Some(id) if !id.is_empty() => Some(id.to_owned()),
        _ => None,
    };
    let (session, state) = if options.no_session_persistence {
        let log = SessionLog::ephemeral(&session_store);
        let state = SessionState::new(log.id.clone());
        (Arc::new(log), state)
    } else if let Some(id) = resume_id {
        let (log, state) = session_store.load(&id)?;
        (Arc::new(log), state)
    } else {
        let id = options.session_id.clone().unwrap_or_else(new_session_id);
        let log = session_store.create(
            &id,
            &cwd.to_string_lossy(),
            store
                .selected_connection()?
                .as_ref()
                .map_or("", |id| id.as_str()),
            "",
        )?;
        (Arc::new(log), SessionState::new(id))
    };
    if let Some(name) = options.session_name.clone() {
        session_store.update_preferences(&session.id, Some(Some(name)), None)?;
    }
    let budget = match options.budget.clone() {
        Some(value) => Budget::parse(&value)?,
        None => Budget::empty(),
    };
    let mut repl = Repl {
        cancel,
        transport: Arc::new(HttpModelTransport::new(Arc::clone(&store))?),
        store,
        config_store,
        config,
        session_store,
        history: state.history.clone(),
        session,
        state,
        todos: Arc::new(Mutex::new(Vec::new())),
        budget: Arc::new(Mutex::new(budget)),
        confirm: options.write_mode,
        plan: options.plan,
        cwd,
        turn: 0,
    };
    *repl.todos.lock().unwrap() = repl.state.todos.clone();
    repl.turn = repl.state.turn;

    if options.print {
        let mut input_prompt = options
            .prompt
            .clone()
            .ok_or_else(|| AccordError::invalid("--print requires a prompt"))?;
        let format = options.output_format.unwrap_or(OutputFormat::Text);
        loop {
            let input = input_prompt;
            let prompt = match &options.json_schema {
                Some(schema) => format!(
                    "{input}\n\nReturn only a JSON value matching this JSON Schema, without Markdown:\n{}",
                    schema.source
                ),
                None => input,
            };
            let text = repl
                .run_once(
                    &prompt,
                    options.plan,
                    Some(format),
                    options.fallback_model.clone(),
                    false,
                )
                .await?;
            let structured = options
                .json_schema
                .as_ref()
                .map(|s| s.validate(&text))
                .transpose()?;
            match format {
                OutputFormat::Text => writeln!(io::stdout(), "{text}").map_err(io_failure)?,
                _ => {
                    let mut record =
                        json!({"type":"result","session_id":repl.session.id,"result":text});
                    if let Some(value) = structured {
                        record["structured_output"] = value;
                    }
                    write_json(record)?;
                }
            }
            let Some(dir) = task else { return Ok(()) };
            let Some(next) = crate::background::next(dir, false)
                .map_err(|_| AccordError::invalid("Cannot read task queue"))?
            else {
                return Ok(());
            };
            input_prompt = next;
        }
    }

    println!("AccordCode\n{}", commands::help_text());
    if repl.store.list()?.is_empty() {
        println!("Add an API connection with /connections add.");
    } else if repl.store.selected_connection()?.is_none() {
        println!("Pick a connection with /connections list and /connections activate <id>.");
    }
    if options.arena {
        if let Some(prompt) = options
            .prompt
            .clone()
            .filter(|prompt| !prompt.trim().is_empty())
        {
            repl.run_arena(&prompt, options.budget.clone(), false)
                .await?;
            if !io::stdin().is_terminal() {
                return Ok(());
            }
        }
    } else if let Some(prompt) = options
        .prompt
        .clone()
        .filter(|prompt| !prompt.trim().is_empty())
    {
        repl.chat(&prompt).await?;
    }

    while let Some(line) = read_line().await? {
        let input = line.trim().to_owned();
        if input.is_empty() {
            continue;
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let custom = match commands::custom_prompt(&repl.cwd, &home, &input) {
            Ok(custom) => custom,
            Err(error) => {
                eprintln!("{}", clean_text(&error.message));
                continue;
            }
        };
        if let Some(prompt) = custom {
            if let Err(error) = repl.chat(&prompt).await {
                eprintln!("{}", clean_text(&error.message));
            }
        } else if input.starts_with('/') {
            match repl.command(&input).await {
                Ok(true) => break,
                Ok(false) => {}
                Err(error) => eprintln!("{}", clean_text(&error.message)),
            }
        } else if let Err(error) = repl.chat(&input).await {
            eprintln!("{}", clean_text(&error.message));
        }
    }
    Ok(())
}

fn format_context_status(usage: Option<u64>, limit: Option<u64>) -> String {
    match (usage, limit) {
        (Some(tokens), Some(window)) if window > 0 => format!(
            "Context: {tokens} / {window} tokens ({:.1}%)",
            tokens as f64 / window as f64 * 100.0
        ),
        (Some(tokens), _) => format!("Context: {tokens} tokens · model limit unavailable"),
        _ => "Context: provider usage unavailable".to_owned(),
    }
}

impl Repl {
    fn context_status(&self) -> String {
        let profile = self.selected_profile().ok();
        let Some(profile) = profile.as_ref() else {
            return format_context_status(None, None);
        };
        let Some(model) = profile.model_ids.first() else {
            return format_context_status(None, None);
        };
        let (tokens, estimated) = self.state.display_context_usage(profile.id.as_str(), model);
        let (window, known) =
            crate::models::context_window(profile, model, self.config.context_window);
        format!(
            "Context: {}{tokens} / {}{window} tokens ({}{:.1}%){}",
            if estimated { "~" } else { "" },
            if known { "" } else { "~" },
            if estimated || !known { "~" } else { "" },
            tokens as f64 / window as f64 * 100.0,
            if known {
                ""
            } else {
                " · configured fallback limit"
            }
        )
    }

    fn selected_profile(&self) -> Result<ConnectionProfile> {
        let id = self.store.selected_connection()?.ok_or_else(|| {
            AccordError::invalid("Select a connection with /connections activate <id>.")
        })?;
        self.store
            .get(&id)?
            .ok_or_else(|| AccordError::invalid("The selected connection no longer exists"))
    }

    fn main_model(&self, profile: &ConnectionProfile) -> Result<ModelRef> {
        let model_id = profile
            .model_ids
            .first()
            .cloned()
            .ok_or_else(|| AccordError::invalid("The selected connection has no models"))?;
        Ok(ModelRef {
            connection_id: profile.id.clone(),
            model_id,
        })
    }

    fn warn_snapshot(&self, turn: u64) {
        match self.session.snapshot_workspace(&self.cwd, turn) {
            Ok(false) => {}
            Ok(true) => eprintln!(
                "Warning: workspace snapshot is incomplete; rewind may not restore every file"
            ),
            Err(error) => eprintln!(
                "Warning: workspace snapshot failed; rewind cannot restore this turn: {}",
                clean_text(&error.message)
            ),
        }
    }

    async fn run_once(
        &mut self,
        prompt: &str,
        plan: bool,
        format: Option<OutputFormat>,
        fallback: Option<String>,
        special: bool,
    ) -> Result<String> {
        let profile = self.selected_profile()?;
        let model = self.main_model(&profile)?;
        let fallback_model = if let Some(id) = fallback {
            if id == model.model_id
                || !(profile.model_ids.contains(&id)
                    || profile
                        .model_cache
                        .as_ref()
                        .is_some_and(|cache| cache.models.iter().any(|entry| entry.id == id)))
            {
                return Err(AccordError::invalid(
                    "Choose a different --fallback-model ID from the selected connection",
                ));
            }
            let window = crate::models::context_window(&profile, &id, self.config.context_window).0;
            Some((id, window))
        } else {
            None
        };
        let isolated = special && prompt.split_whitespace().next() == Some("/agent");
        let review = special && !isolated;
        let original = prompt;
        let expanded;
        let prompt = if isolated {
            expanded = commands::agent_prompt(prompt["/agent".len()..].trim())?;
            expanded.as_str()
        } else if review {
            expanded = commands::review_prompt(&self.cwd, prompt["/review".len()..].trim())?;
            expanded.as_str()
        } else {
            prompt
        };
        if agent::has_prompt_hook(&self.config) {
            agent::check_prompt(
                &self.config,
                &self.cwd,
                self.turn + 1,
                prompt,
                self.cancel.clone(),
            )
            .await?;
        }
        self.turn += 1;
        let turn = self.turn;
        self.warn_snapshot(turn);
        let event = SessionEvent::UserMessage {
            turn,
            text: original.to_owned(),
            timestamp: unix_seconds(),
        };
        self.session.append(&event)?;
        self.state.apply(&event);
        let extra = plan.then(|| {
            "Plan mode: read-only. Inspect files with read_file/glob/grep, produce a concrete ordered plan and do not modify files or run shell commands.".to_owned()
        });
        let mut messages = self.history.clone();
        messages.push(Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: prompt.to_owned(),
            }],
        });
        let mut run_config = self.config.clone();
        run_config.context_window =
            crate::models::context_window(&profile, &model.model_id, run_config.context_window).0;
        let run = AgentRun {
            fallback_model,
            model,
            connection_id: profile.id.as_str().to_owned(),
            system: agent::base_system_prompt(&self.cwd.to_string_lossy(), extra.as_deref()),
            messages,
            cwd: self.cwd.clone(),
            role: "assistant".to_owned(),
            turn,
            read_only: plan || review,
            allowed_tools: review.then(Vec::new),
            permission_policy: if self.confirm {
                PermissionPolicy::ConfirmWrites
            } else {
                PermissionPolicy::Auto
            },
            session: Some(Arc::clone(&self.session)),
            config: run_config,
            config_store: Some(Arc::clone(&self.config_store)),
            todos: Arc::clone(&self.todos),
            budget: Arc::clone(&self.budget),
            max_output_tokens: 8192,
            timeout_ms: 180_000,
            max_iterations: 50,
            temperature: None,
        };
        let result = agent::run_chat(
            &self.transport,
            run,
            isolated.then_some(original),
            self.cancel.clone(),
            &mut |event| {
                if format == Some(OutputFormat::StreamJson)
                    && let Some(value) = stream_record(&event)
                {
                    write_json(value)?;
                }
                match event {
                    AgentEvent::Notice { text, .. } => eprintln!("{text}"),
                    AgentEvent::PermissionRequest {
                        reply, description, ..
                    } => {
                        let _ = reply.send(confirm_once(&description, format.is_none())?);
                    }
                    AgentEvent::ToolOutput { text, .. } if format.is_none() => {
                        eprint!("{}", clean_text(&text))
                    }
                    AgentEvent::TextDelta(text) if format.is_none() => {
                        print!("{}", clean_text(&text));
                        let _ = io::stdout().flush();
                    }
                    AgentEvent::ToolStart {
                        name, description, ..
                    } if format.is_none() => {
                        eprintln!("\n⚙ {name} {description}");
                    }
                    _ => {}
                }
                Ok(())
            },
        )
        .await?;
        let final_text = result
            .messages
            .iter()
            .rev()
            .find_map(|message| {
                if message.role != MessageRole::Assistant {
                    return None;
                }
                let mut text = String::new();
                for block in &message.content {
                    if let ContentBlock::Text { text: part } = block {
                        text.push_str(part);
                    }
                }
                (!text.is_empty()).then_some(text)
            })
            .unwrap_or_else(|| result.text.clone());
        self.history = result.messages;
        if let Ok((_, state)) = self.session_store.load(&self.session.id) {
            self.state = state;
            self.history = self.state.history.clone();
            *self.todos.lock().unwrap() = self.state.todos.clone();
        }
        if result.interrupted {
            return Err(AccordError {
                kind: accordcode_domain::ErrorKind::Cancelled,
                message: "Response stopped.".to_owned(),
            });
        }
        let remove = agent::history_split(&self.history, MAX_TURNS * 2);
        if remove > 0 {
            self.history.drain(..remove);
        }
        Ok(final_text)
    }

    async fn chat(&mut self, input: &str) -> Result<()> {
        if input.len() > MAX_MESSAGE_BYTES {
            return Err(AccordError::invalid("Chat message exceeds 32 KiB"));
        }
        let profile = self.selected_profile()?;
        let model = self.main_model(&profile)?;
        println!("{} · {}", profile.name, model.model_id);
        let _ = self.run_once(input, self.plan, None, None, false).await?;
        println!();
        Ok(())
    }

    async fn run_arena(
        &mut self,
        args: &str,
        budget_arg: Option<String>,
        _no_special: bool,
    ) -> Result<()> {
        let (task, budget_opt, no_review) = parse_arena_args(args)?;
        let budget_value = match budget_arg.or(budget_opt) {
            Some(value) => Budget::parse(&value)?,
            None => Budget::empty(),
        };
        self.budget = Arc::new(Mutex::new(budget_value));
        let profile = self.selected_profile()?;
        let model = self.main_model(&profile)?;
        self.turn += 1;
        let turn = self.turn;
        self.warn_snapshot(turn);
        let event = SessionEvent::UserMessage {
            turn,
            text: format!("[arena] {task}"),
            timestamp: unix_seconds(),
        };
        self.session.append(&event)?;
        self.state.apply(&event);
        let request = CouncilRequest {
            task,
            cwd: self.cwd.clone(),
            main_model: model,
            roles: self.config.roles.clone(),
            config: self.config.clone(),
            config_store: Some(Arc::clone(&self.config_store)),
            session: Some(Arc::clone(&self.session)),
            turn,
            budget: Arc::clone(&self.budget),
            whole_cancel: Cancellation::default(),
            phase_cancel: Arc::new(Mutex::new(None)),
            no_review,
            mode: if self.plan {
                CouncilMode::Plan
            } else if self.confirm {
                CouncilMode::Write
            } else {
                CouncilMode::Auto
            },
            permission_policy: if self.confirm {
                PermissionPolicy::ConfirmWrites
            } else {
                PermissionPolicy::Auto
            },
        };
        let result = council_engine::run_council(&self.transport, request, &mut |event| {
            match event {
                CouncilEvent::PhaseStart {
                    role, phase, model, ..
                } => {
                    println!("\n◆ {role} · {phase} · {model}");
                }
                CouncilEvent::Agent { event } => match event {
                    AgentEvent::TextDelta(text) => {
                        print!("{}", clean_text(&text));
                        let _ = io::stdout().flush();
                    }
                    AgentEvent::ToolStart {
                        name, description, ..
                    } => {
                        println!("\n  ⚙ {name} {description}");
                    }
                    AgentEvent::Notice { text, .. } => eprintln!("\n{text}"),
                    AgentEvent::PermissionRequest {
                        reply, description, ..
                    } => {
                        let _ = reply.send(confirm_once(&description, true)?);
                    }
                    _ => {}
                },
                CouncilEvent::PhaseDone {
                    role,
                    phase,
                    status,
                    ..
                } => {
                    println!("\n  [{role} · {phase} · {status}]");
                }
                CouncilEvent::Diff { text } => {
                    println!("\n{text}");
                }
                CouncilEvent::Finished { report, .. } => {
                    println!("\n{report}");
                }
            }
            Ok(())
        })
        .await?;
        self.todos.lock().unwrap().clear();
        if let Ok((_, state)) = self.session_store.load(&self.session.id) {
            self.state = state;
            self.history = self.state.history.clone();
            *self.todos.lock().unwrap() = self.state.todos.clone();
        }
        if !result.ok && !result.interrupted {
            // report already printed
        }
        Ok(())
    }

    async fn command(&mut self, input: &str) -> Result<bool> {
        let (raw, args) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
        let args = args.trim();
        if raw == "/models" && args == "refresh" {
            self.command_model("refresh").await?;
            return Ok(false);
        }
        let Some(name) = commands::canonical(raw) else {
            eprintln!("Unknown command: {raw}. Use /help.");
            return Ok(false);
        };
        match name {
            "/copy" => {
                let text = self
                    .state
                    .latest_assistant_text()
                    .ok_or_else(|| AccordError::invalid("No assistant reply to copy."))?;
                let osc = crate::tui::write_osc52(text);
                if crate::tui::copy_external(text) || (osc && crate::tui::osc52_likely_supported())
                {
                    println!("Copied assistant reply");
                } else {
                    return Err(AccordError::invalid(
                        "Could not access clipboard; check terminal clipboard support or install wl-copy/xclip.",
                    ));
                }
            }
            "/help" => println!("{}", commands::help_text()),
            "/session" => {
                if let Some(title) = args.strip_prefix("rename ") {
                    let title = title.trim();
                    if title.is_empty()
                        || title.chars().count() > 120
                        || title.chars().any(char::is_control)
                    {
                        return Err(AccordError::invalid(
                            "Session name must contain 1–120 printable characters",
                        ));
                    }
                    self.session_store.update_preferences(
                        &self.session.id,
                        Some(Some(title.to_owned())),
                        None,
                    )?;
                    println!("Session renamed");
                } else if args == "rename-reset" {
                    self.session_store
                        .update_preferences(&self.session.id, Some(None), None)?;
                    println!("Session name reset");
                } else if args == "pin" || args == "unpin" {
                    self.session_store.update_preferences(
                        &self.session.id,
                        None,
                        Some(args == "pin"),
                    )?;
                    println!(
                        "Session {}",
                        if args == "pin" { "pinned" } else { "unpinned" }
                    );
                } else {
                    return Err(AccordError::invalid(
                        "Use /session rename <name>, /session rename-reset, /session pin or /session unpin",
                    ));
                }
            }
            "/chat" | "/connections" => {
                println!(
                    "Use accordcode TUI for the {} screen in interactive mode.",
                    &name[1..]
                );
            }
            "/exit" => return Ok(true),
            "/init" => {
                let path = commands::init_memory(&self.cwd)?;
                println!("Created project memory at {}", path.display());
            }
            "/memory" => {
                let path = commands::memory_path(&self.cwd);
                let name = path.file_name().map_or_else(
                    || "AGENTS.md".to_owned(),
                    |name| name.to_string_lossy().into_owned(),
                );
                if args.is_empty() {
                    let content = std::fs::read_to_string(&path).unwrap_or_default();
                    if content.is_empty() {
                        println!("No {name} yet; run /init or /memory append <text>.");
                    } else {
                        println!("{content}");
                    }
                } else if args == "show" {
                    println!(
                        "{}",
                        std::fs::read_to_string(&path).map_err(|_| AccordError::invalid(
                            format!("No {name} yet; run /init")
                        ))?
                    );
                } else if let Some(extra) = args.strip_prefix("append ") {
                    let mut existing = std::fs::read_to_string(&path).unwrap_or_default();
                    if !existing.ends_with('\n') && !existing.is_empty() {
                        existing.push('\n');
                    }
                    existing.push_str(extra);
                    existing.push('\n');
                    std::fs::write(&path, existing).map_err(|error| {
                        AccordError::invalid(format!("Cannot write memory: {error}"))
                    })?;
                    println!("Project memory updated");
                } else {
                    return Err(AccordError::invalid(
                        "Usage: /memory [show | append <text>]",
                    ));
                }
            }
            "/review" | "/agent" => {
                self.run_once(input, false, None, None, true).await?;
                println!();
            }
            "/plan" => {
                if self.config_store.access.read_only() {
                    return Err(AccordError::invalid(
                        "Plan mode is locked by --sandbox read-only",
                    ));
                }
                self.plan = !self.plan;
                println!(
                    "Plan mode {}",
                    if self.plan { "on (read-only)" } else { "off" }
                );
            }
            "/arena" | "/council" => {
                if name == "/council" && args.is_empty() {
                    println!("Usage: /council \"<task>\" [--budget <tokens|$>] [--no-review]");
                } else {
                    self.run_arena(args, None, false).await?;
                }
            }
            "/arena-view" => {
                println!("Arena roles/timeline (plain mode):");
                for role in &self.config.roles {
                    println!(
                        "  {} · {} · temp {:.1}",
                        role.name,
                        role.model.as_ref().map_or_else(
                            || "main".to_owned(),
                            |model| format!("{}:{}", model.connection_id.as_str(), model.model_id)
                        ),
                        role.temperature
                    );
                }
                for entry in &self.state.transcript {
                    if let TranscriptKind::Council {
                        role,
                        phase,
                        status,
                        text,
                        ..
                    } = &entry.kind
                    {
                        println!("  [{role} · {phase} · {status}] {text}");
                    }
                }
            }
            "/roles" => {
                let profile = self.selected_profile().ok();
                let main = profile
                    .as_ref()
                    .and_then(|profile| self.main_model(profile).ok());
                let output = commands::handle_roles(&mut self.config, args, main.as_ref())?;
                if !args.is_empty() && args != "list" {
                    self.config_store.save(&self.config)?;
                }
                println!("{output}");
            }
            "/diff" => println!(
                "{}",
                if args.trim().is_empty() || args.trim() == "refresh" {
                    commands::git_diff(&self.cwd)
                } else {
                    commands::git_diff_file(&self.cwd, args.trim())
                }
            ),
            "/permissions" => {
                let output =
                    commands::handle_permissions(&mut self.config, &self.config_store, args)?;
                if !args.is_empty() {
                    self.config_store.save(&self.config)?;
                }
                println!("{output}");
            }
            "/skills" => println!("{}", commands::list_skills(&self.cwd, args)?),
            "/plugins" => println!("{}", commands::handle_plugins(&self.cwd, args).await?),
            "/model" => self.command_model(args).await?,
            "/agents" => {
                println!("Background sessions: none (plain REPL)");
            }
            "/todo" => {
                let mut todos = self.todos.lock().unwrap().clone();
                let output = commands::handle_todo(&mut todos, args)?;
                *self.todos.lock().unwrap() = todos.clone();
                let event = SessionEvent::Todo {
                    turn: self.turn,
                    todos,
                };
                let _ = self.session.append(&event);
                self.state.apply(&event);
                println!("{output}");
            }
            "/search" => println!("{}", commands::search_project(&self.cwd, args)?),
            "/context" => {
                println!("{}", self.context_status());
            }
            "/compact" => {
                let profile = self.selected_profile()?;
                let model = self.main_model(&profile)?;
                let messages = self.state.history.clone();
                let (summary, kept) = agent::compact_messages(
                    &self.transport,
                    &model,
                    &messages,
                    &self.todos,
                    (),
                    Cancellation::default(),
                )
                .await?;
                let compacted = messages.len().saturating_sub(kept.len());
                let todos = self.todos.lock().unwrap().clone();
                let event = SessionEvent::Compaction {
                    turn: self.turn,
                    summary,
                    messages: kept.clone(),
                    todos,
                };
                let _ = self.session.append(&event);
                self.state.apply(&event);
                self.history = kept;
                println!("Compacted {compacted} messages into a summary.");
            }
            "/cost" => {
                let metrics = &self.state.metrics;
                let mut total_in = 0u64;
                let mut total_out = 0u64;
                let mut known = true;
                let mut by_model: std::collections::BTreeMap<String, (u64, u64, Option<f64>)> =
                    std::collections::BTreeMap::new();
                let mut by_role: std::collections::BTreeMap<String, (u64, u64)> =
                    std::collections::BTreeMap::new();
                for metric in metrics {
                    total_in += metric.input_tokens;
                    total_out += metric.output_tokens;
                    if metric_cost(metric, Some(&self.config.prices)).is_none() {
                        known = false;
                    }
                    let entry = by_model
                        .entry(metric.model.clone())
                        .or_insert((0, 0, Some(0.0)));
                    entry.0 += metric.input_tokens;
                    entry.1 += metric.output_tokens;
                    if let Some(cost) = metric_cost(metric, Some(&self.config.prices)) {
                        if let Some(existing) = &mut entry.2 {
                            *existing += cost;
                        }
                    } else {
                        entry.2 = None;
                    }
                    let role = by_role.entry(metric.role.clone()).or_default();
                    role.0 += metric.input_tokens;
                    role.1 += metric.output_tokens;
                }
                let summary = summarize_costs_with(metrics, Some(&self.config.prices));
                println!(
                    "Session cost: in {} · out {} tokens · {}",
                    human_tokens(total_in),
                    human_tokens(total_out),
                    crate::pricing::format_total_cost(summary.total_usd, known)
                );
                if summary.cached_input_tokens > 0 || summary.cache_write_tokens > 0 {
                    println!(
                        "Cache tokens: read {} · write {}",
                        human_tokens(summary.cached_input_tokens),
                        human_tokens(summary.cache_write_tokens)
                    );
                }
                for (model, (input, output, cost)) in by_model {
                    println!(
                        "  {model} · in {} · out {} · {}",
                        human_tokens(input),
                        human_tokens(output),
                        cost.map_or_else(|| "$?".to_owned(), crate::pricing::format_usd)
                    );
                }
                for (role, (input, output)) in by_role {
                    println!(
                        "  role {role} · in {} · out {}",
                        human_tokens(input),
                        human_tokens(output)
                    );
                }
            }
            "/sessions" if !args.trim().is_empty() => {
                println!(
                    "{}",
                    commands::session_archive(&self.session_store, &self.session.id, args)?
                );
            }
            "/sessions" => {
                for meta in self.session_store.list()? {
                    println!(
                        "  {} · {} turns · {} · {} · updated {}",
                        meta.id,
                        meta.turns,
                        meta.model,
                        meta.first_message
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(50)
                            .collect::<String>(),
                        meta.updated_at
                    );
                }
            }
            "/resume" => {
                if args.is_empty() {
                    return Err(AccordError::invalid("Usage: /resume <session-id>"));
                }
                let (log, state) = self.session_store.load(args)?;
                self.session = Arc::new(log);
                self.history = state.history.clone();
                *self.todos.lock().unwrap() = state.todos.clone();
                self.turn = state.turn;
                self.state = state;
                println!("Resumed session {args}");
            }
            "/rewind" => {
                let tokens: Vec<&str> = args.split_whitespace().collect();
                if tokens.is_empty() {
                    for (index, point) in self.state.checkpoints.iter().enumerate() {
                        println!(
                            "  {} (turn {}) · {}",
                            index + 1,
                            point.turn,
                            point.user_text.lines().next().unwrap_or("")
                        );
                    }
                    if self.state.checkpoints.is_empty() {
                        println!("No rewind checkpoints in this session.");
                    }
                    println!("Usage: /rewind <point> [code|dialog|both]");
                } else {
                    let selected: usize = tokens[0]
                        .parse()
                        .map_err(|_| AccordError::invalid("Rewind point must be a number"))?;
                    if selected == 0 || selected > self.state.checkpoints.len() {
                        return Err(AccordError::invalid("Rewind point out of range"));
                    }
                    let point = self.state.checkpoints[selected - 1].clone();
                    let mode = tokens.get(1).copied().unwrap_or("both");
                    if !matches!(mode, "code" | "dialog" | "both") {
                        return Err(AccordError::invalid(
                            "Rewind mode must be code, dialog or both",
                        ));
                    }
                    let rewind_code = matches!(mode, "code" | "both");
                    let rewind_dialog = matches!(mode, "dialog" | "both");
                    let mut restored = 0usize;
                    if rewind_code {
                        restored = self
                            .session_store
                            .restore_workspace(&self.session.id, point.turn)?;
                    }
                    let event = SessionEvent::Rewind {
                        turn: point.turn,
                        code: rewind_code,
                        dialog: rewind_dialog,
                    };
                    let _ = self.session.append(&event);
                    self.state.apply(&event);
                    if rewind_dialog {
                        self.history = self.state.history.clone();
                        *self.todos.lock().unwrap() = self.state.todos.clone();
                        self.turn = self.state.turn;
                    }
                    println!(
                        "Rewound to point {selected} (turn {}): code={} ({} files), dialog={}",
                        point.turn, rewind_code, restored, rewind_dialog
                    );
                }
            }
            "/fork" => {
                let new_id = self.session_store.fork(&self.session.id)?;
                println!(
                    "Forked session {new_id} (current {} unchanged). Resume the fork in a new process: accordcode --resume {new_id}",
                    self.session.id
                );
            }
            "/export" => {
                let markdown = self.session_store.export_markdown(&self.state);
                let target = if args.is_empty() {
                    self.cwd.join(format!("accordcode-{}.md", self.session.id))
                } else {
                    PathBuf::from(args)
                };
                SessionStore::write_export(&target, &markdown)?;
                println!("Exported session to {}", target.display());
            }
            "/clear" => {
                let new_id = new_session_id();
                let profile = self.selected_profile().ok();
                let log = self.session_store.create(
                    &new_id,
                    &self.cwd.to_string_lossy(),
                    profile.as_ref().map_or("", |profile| profile.id.as_str()),
                    profile
                        .as_ref()
                        .and_then(|profile| profile.model_ids.first())
                        .map_or("", String::as_str),
                )?;
                self.session = Arc::new(log);
                self.state = SessionState::new(new_id);
                self.history.clear();
                self.todos.lock().unwrap().clear();
                self.turn = 0;
                self.budget = Arc::new(Mutex::new(Budget::empty()));
                println!("Started new session {}", self.session.id);
            }
            "/hooks" => {
                let output = commands::handle_hooks(&mut self.config, args)?;
                if !args.is_empty() {
                    self.config_store.save(&self.config)?;
                }
                println!("{output}");
            }
            "/config" => println!("{}", commands::format_config(&self.store, &self.config)),
            "/status" => {
                println!("AccordCode v{}", env!("CARGO_PKG_VERSION"));
                println!("Session: {}", self.session.id);
                println!("Directory: {}", self.cwd.display());
                for limit in commands::tool_limits(&self.config_store, &self.config) {
                    println!("{limit}");
                }
                println!(
                    "Mode: {}",
                    if self.plan {
                        "plan mode on"
                    } else if self.confirm {
                        "Confirm edits"
                    } else {
                        "auto mode on"
                    }
                );
                match self.selected_profile() {
                    Ok(profile) => {
                        println!(
                            "Provider: {} ({}) · protocol {:?} · profile {:?}",
                            profile.name,
                            profile.id.as_str(),
                            profile.protocol,
                            profile.client_profile
                        );
                        println!(
                            "Model: {}",
                            profile.model_ids.first().map_or("(none)", String::as_str)
                        );
                    }
                    Err(_) => println!("Provider: none selected"),
                }
                println!("{}", self.context_status());
                let mut warnings = Vec::new();
                if self.store.cleanup_pending().unwrap_or(true) {
                    warnings.push("secret cleanup pending".to_owned());
                }
                if self.store.selected_connection()?.is_none() {
                    warnings.push("no active connection".to_owned());
                }
                println!(
                    "Warnings: {}",
                    if warnings.is_empty() {
                        "none".to_owned()
                    } else {
                        warnings.join("; ")
                    }
                );
            }
            "/doctor" => {
                println!("AccordCode v{}", env!("CARGO_PKG_VERSION"));
                println!("Connections: {}", self.store.list()?.len());
                match self.selected_profile() {
                    Ok(profile) => match self.store.acquire(&profile.id) {
                        Ok(lease) => {
                            println!("Key: readable ({})", profile.name);
                            match accordcode_gateway::check_connection_detailed(&lease).await {
                                Ok(fetch) => {
                                    let headers =
                                        accordcode_gateway::headers::last_effective_headers()
                                            .into_iter()
                                            .map(|(name, value)| format!("{name}: {value}"))
                                            .collect::<Vec<_>>()
                                            .join(" · ");
                                    println!(
                                        "Model availability: OK ({} models from {})",
                                        fetch.models.len(),
                                        fetch.url
                                    );
                                    println!("Effective headers: {headers}");
                                }
                                Err(error) => println!(
                                    "Model availability: FAILED ({})",
                                    clean_text(&error.message)
                                ),
                            }
                        }
                        Err(error) => println!("Key: FAILED ({})", clean_text(&error.message)),
                    },
                    Err(_) => println!("Selected connection: none"),
                }
                println!(
                    "Config: context_window={} hooks={}",
                    self.config.context_window,
                    self.config.hooks.len()
                );
            }
            _ => println!("not implemented yet: {name}"),
        }
        Ok(false)
    }

    async fn command_model(&mut self, args: &str) -> Result<()> {
        let trimmed = args.trim();
        if trimmed == "refresh" || trimmed == "models refresh" {
            let profile = self.selected_profile()?;
            let fetch =
                models::refresh_connection(&self.store, &profile.id, Some(&self.config_store))
                    .await?;
            self.config_store.refresh(&mut self.config)?;
            println!("Refreshed {} models from {}", fetch.models.len(), fetch.url);
            return Ok(());
        }
        #[cfg(feature = "council")]
        if let Some(rest) = trimmed.strip_prefix("role ") {
            let profile = self.selected_profile().ok();
            let main = profile
                .as_ref()
                .and_then(|profile| self.main_model(profile).ok());
            let output =
                commands::handle_roles(&mut self.config, &format!("set {rest}"), main.as_ref())?;
            self.config_store.save(&self.config)?;
            println!("{output}");
            return Ok(());
        }
        let profile = self.selected_profile()?;
        let entries = models::cache_models(&profile);
        if trimmed.is_empty() {
            println!(
                "Current model: {}",
                profile.model_ids.first().map_or("(none)", String::as_str)
            );
            for (index, model) in entries.iter().enumerate() {
                println!(
                    "  {}. {}{}",
                    index + 1,
                    model.id,
                    if model.free { " (free)" } else { "" }
                );
            }
            return Ok(());
        }
        let chosen = if let Ok(index) = trimmed.parse::<usize>() {
            entries
                .get(index.saturating_sub(1))
                .map(|model| model.id.clone())
        } else {
            entries
                .iter()
                .find(|model| model.id == trimmed)
                .map(|model| model.id.clone())
        }
        .ok_or_else(|| AccordError::invalid(format!("Unknown model: {trimmed}")))?;
        let mut updated = profile.clone();
        updated.model_ids.retain(|model| model != &chosen);
        updated.model_ids.insert(0, chosen.clone());
        self.store.save(&updated, None)?;
        println!("Main session model set to {chosen}");
        Ok(())
    }
}

fn parse_arena_args(args: &str) -> Result<(String, Option<String>, bool)> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in args.chars() {
        match ch {
            '"' | '\'' => {
                if quote == Some(ch) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(ch);
                } else {
                    current.push(ch);
                }
            }
            ch if ch.is_whitespace() && quote.is_none() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            ch => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    let mut budget = None;
    let mut no_review = false;
    let mut task_parts = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        match tokens[index].as_str() {
            "--no-review" => no_review = true,
            "--budget" => {
                index += 1;
                budget = Some(
                    tokens
                        .get(index)
                        .ok_or_else(|| AccordError::invalid("--budget requires a value"))?
                        .clone(),
                );
            }
            token if token.starts_with("--budget=") => {
                budget = Some(token["--budget=".len()..].to_owned());
            }
            token => task_parts.push(token.to_owned()),
        }
        index += 1;
    }
    Ok((task_parts.join(" "), budget, no_review))
}

async fn read_line() -> Result<Option<String>> {
    tokio::task::spawn_blocking(|| {
        print!("accordcode> ");
        io::stdout().flush().map_err(io_failure)?;
        let mut line = String::new();
        let bytes = io::stdin().read_line(&mut line).map_err(io_failure)?;
        Ok((bytes != 0).then_some(line))
    })
    .await
    .map_err(|_| AccordError::invalid("Terminal input stopped"))?
}

fn confirm_once(description: &str, interactive: bool) -> Result<PermissionReply> {
    if !interactive || !io::stdin().is_terminal() {
        return Ok(PermissionReply::Deny);
    }
    eprint!("{}\nAllow once? [y/N] ", clean_text(description));
    let mut answer = String::new();
    io::stdin().read_line(&mut answer).map_err(io_failure)?;
    Ok(if answer.trim().eq_ignore_ascii_case("y") {
        PermissionReply::Allow
    } else {
        PermissionReply::Deny
    })
}

pub(crate) fn clean_text(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect()
}

fn write_json(value: serde_json::Value) -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{value}")
        .and_then(|_| out.flush())
        .map_err(io_failure)
}

fn stream_record(event: &AgentEvent) -> Option<serde_json::Value> {
    Some(match event {
        AgentEvent::TextDelta(text) => json!({"type":"text_delta","text":text}),
        AgentEvent::ToolStart { id, name, .. } => json!({"type":"tool_start","id":id,"name":name}),
        AgentEvent::ToolOutput { id, stream, text } => {
            json!({"type":"tool_output","id":id,"name":"bash","stream":stream,"text":text})
        }
        AgentEvent::ToolResult {
            id,
            name,
            output,
            is_error,
            duration_ms,
            ..
        } => {
            json!({"type":"tool_result","id":id,"name":name,"output":output,"is_error":is_error,"duration_ms":duration_ms})
        }
        _ => return None,
    })
}

#[test]
fn json_schema_response() {
    let schema = crate::ResponseSchema::parse(r##"{"$defs":{"item":{"type":"integer","minimum":1}},"type":"array","items":{"$ref":"#/$defs/item"}}"##).unwrap();
    assert_eq!(schema.validate("[1,2]").unwrap(), json!([1, 2]));
    for invalid in ["[0]", "null", "[1] extra", "```json\n[1]\n```", ""] {
        assert!(schema.validate(invalid).is_err());
    }
}

#[test]
fn json_schema_options() {
    let parse = |args: &[&str]| {
        crate::parse_options(
            &args
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>(),
        )
    };
    for format in ["json", "stream-json", "text"] {
        assert!(
            parse(&[
                "--print=hi",
                "--json-schema",
                r#"{"type":"object"}"#,
                "--output-format",
                format
            ])
            .is_ok()
        );
    }
    assert!(parse(&["--json-schema={}"]).is_err());
    assert!(parse(&["--print=hi", "--json-schema={}", "--json-schema={}"]).is_err());
    for bad in [
        "{",
        "[]",
        r#"{"type":"bad"}"#,
        r#"{"$ref":"file:///missing.json"}"#,
    ] {
        assert!(parse(&["--print=hi", "--json-schema", bad]).is_err());
    }
}

#[test]
fn print_formats_and_stream_privacy() {
    let parse = |args: &[&str]| {
        crate::parse_options(
            &args
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        parse(&["--print", "hi", "--output-format=json"])
            .unwrap()
            .unwrap()
            .output_format,
        Some(OutputFormat::Json)
    );
    assert_eq!(
        parse(&["--output-format", "stream-json", "--print=hi"])
            .unwrap()
            .unwrap()
            .output_format,
        Some(OutputFormat::StreamJson)
    );
    assert!(parse(&["--output-format", "json"]).is_err());
    assert!(parse(&["--print", "hi", "--output-format=bad"]).is_err());
    assert!(stream_record(&AgentEvent::ReasoningDelta("private".into())).is_none());
    let record = stream_record(&AgentEvent::TextDelta("a\nb".into())).unwrap();
    assert_eq!(record.to_string().lines().count(), 1);
    assert_eq!(record["text"], "a\nb");
}

fn io_failure(_: io::Error) -> AccordError {
    AccordError::invalid("Terminal I/O failed")
}

#[cfg(test)]
mod context_status_tests {
    #[test]
    fn context_requires_provider_usage_and_limit() {
        assert_eq!(
            super::format_context_status(None, Some(100)),
            "Context: provider usage unavailable"
        );
        assert_eq!(
            super::format_context_status(Some(12), None),
            "Context: 12 tokens · model limit unavailable"
        );
        assert_eq!(
            super::format_context_status(Some(12), Some(100)),
            "Context: 12 / 100 tokens (12.0%)"
        );
    }
}
