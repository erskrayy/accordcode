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
    plan: bool,
    cwd: PathBuf,
    turn: u64,
}

pub async fn run(storage: &Path, options: crate::LaunchOptions) -> Result<()> {
    let store = Arc::new(connections::Store::open(
        storage,
        SecretToolStore::default(),
    )?);
    let config_store = Arc::new(ConfigStore::open(storage)?);
    let config = config_store.load()?;
    let session_store = SessionStore::open(storage)?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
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
    let (session, state) = if let Some(id) = resume_id {
        let (log, state) = session_store.load(&id)?;
        (Arc::new(log), state)
    } else {
        let id = new_session_id();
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
    let budget = match options.budget.clone() {
        Some(value) => Budget::parse(&value)?,
        None => Budget::empty(),
    };
    let mut repl = Repl {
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
        plan: options.plan,
        cwd,
        turn: 0,
    };
    *repl.todos.lock().unwrap() = repl.state.todos.clone();
    repl.turn = repl.state.turn;

    if options.print {
        let prompt = options
            .prompt
            .clone()
            .ok_or_else(|| AccordError::invalid("--print requires a prompt"))?;
        let text = repl.run_once(&prompt, options.plan, false).await?;
        println!("{text}");
        return Ok(());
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
        if input.starts_with('/') {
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

impl Repl {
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

    async fn run_once(&mut self, prompt: &str, plan: bool, stream: bool) -> Result<String> {
        let profile = self.selected_profile()?;
        let model = self.main_model(&profile)?;
        self.turn += 1;
        let turn = self.turn;
        self.warn_snapshot(turn);
        let event = SessionEvent::UserMessage {
            turn,
            text: prompt.to_owned(),
            timestamp: unix_seconds(),
        };
        let _ = self.session.append(&event);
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
            model,
            connection_id: profile.id.as_str().to_owned(),
            system: agent::base_system_prompt(&self.cwd.to_string_lossy(), extra.as_deref()),
            messages,
            cwd: self.cwd.clone(),
            role: "assistant".to_owned(),
            turn,
            read_only: plan,
            allowed_tools: None,
            permission_policy: PermissionPolicy::AllowAll,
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
        let result = agent::run(
            &self.transport,
            run,
            Cancellation::default(),
            &mut |event| {
                match event {
                    AgentEvent::Notice { text, .. } => eprintln!("{text}"),
                    AgentEvent::PermissionRequest { reply, .. } => {
                        let _ = reply.send(PermissionReply::Deny);
                    }
                    AgentEvent::TextDelta(text) if stream => {
                        print!("{}", clean_text(&text));
                        let _ = io::stdout().flush();
                    }
                    AgentEvent::ToolStart {
                        name, description, ..
                    } if stream => {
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
        let messages = self.history.clone();
        let remove = messages.len().saturating_sub(MAX_TURNS * 2);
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
        let _ = self.run_once(input, self.plan, true).await?;
        println!();
        Ok(())
    }

    async fn run_arena(
        &mut self,
        args: &str,
        budget_arg: Option<String>,
        _no_review: bool,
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
        let _ = self.session.append(&event);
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
            } else {
                CouncilMode::Auto
            },
            permission_policy: PermissionPolicy::AllowAll,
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
                    AgentEvent::PermissionRequest { reply, .. } => {
                        let _ = reply.send(PermissionReply::Allow);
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
                if args.is_empty() {
                    let content = std::fs::read_to_string(&path).unwrap_or_default();
                    if content.is_empty() {
                        println!("No .agent.md yet; run /init or /memory append <text>.");
                    } else {
                        println!("{content}");
                    }
                } else if args == "show" {
                    println!(
                        "{}",
                        std::fs::read_to_string(&path)
                            .map_err(|_| AccordError::invalid("No .agent.md yet; run /init"))?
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
            "/plan" => {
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
                let output = commands::handle_permissions(&mut self.config, args)?;
                if !args.is_empty() {
                    self.config_store.save(&self.config)?;
                }
                println!("{output}");
            }
            "/model" => self.command_model(args).await?,
            "/agents" => {
                println!("Arena roles:");
                for role in &self.config.roles {
                    println!(
                        "  {} · temp {:.1} · {}",
                        role.name,
                        role.temperature,
                        role.model.as_ref().map_or_else(
                            || "main".to_owned(),
                            |model| format!("{}:{}", model.connection_id.as_str(), model.model_id)
                        )
                    );
                }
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
                let (estimated, approximate) =
                    self.selected_profile()
                        .ok()
                        .and_then(|profile| {
                            profile.model_ids.first().and_then(|model| {
                                self.state.context_usage(profile.id.as_str(), model)
                            })
                        })
                        .unwrap_or_else(|| {
                            (
                                crate::config::estimate_context(
                                    &self.state.history,
                                    &self.cwd.to_string_lossy(),
                                ),
                                true,
                            )
                        });
                let (window, provider_limit) = self
                    .selected_profile()
                    .ok()
                    .and_then(|profile| {
                        profile.model_ids.first().map(|model| {
                            crate::models::context_window(
                                &profile,
                                model,
                                self.config.context_window,
                            )
                        })
                    })
                    .unwrap_or((self.config.context_window.max(1000), false));
                let percent = estimated as f64 / window as f64 * 100.0;
                println!(
                    "Context: {}{} / {} {} tokens ({:.1}%) · {} remaining",
                    if approximate { "~" } else { "" },
                    human_tokens(estimated),
                    human_tokens(window),
                    if provider_limit {
                        "model"
                    } else {
                        "configured"
                    },
                    percent,
                    human_tokens(window.saturating_sub(estimated))
                );
                if percent >= 95.0 {
                    println!("WARNING: above 95% — run /compact or /clear now.");
                } else if percent >= 80.0 {
                    println!("Warning: above 80% — consider /compact.");
                }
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
                std::fs::write(&target, markdown).map_err(|error| {
                    AccordError::invalid(format!("Cannot write export: {error}"))
                })?;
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
                println!(
                    "Mode: {}",
                    if self.plan {
                        "plan mode on"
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
                let (estimated, approximate) =
                    self.selected_profile()
                        .ok()
                        .and_then(|profile| {
                            profile.model_ids.first().and_then(|model| {
                                self.state.context_usage(profile.id.as_str(), model)
                            })
                        })
                        .unwrap_or_else(|| {
                            (
                                crate::config::estimate_context(
                                    &self.state.history,
                                    &self.cwd.to_string_lossy(),
                                ),
                                true,
                            )
                        });
                let (window, provider_limit) = self
                    .selected_profile()
                    .ok()
                    .and_then(|profile| {
                        profile.model_ids.first().map(|model| {
                            crate::models::context_window(
                                &profile,
                                model,
                                self.config.context_window,
                            )
                        })
                    })
                    .unwrap_or((self.config.context_window.max(1000), false));
                println!(
                    "Context: {}{} / {} {} tokens ({:.1}%)",
                    if approximate { "~" } else { "" },
                    human_tokens(estimated),
                    human_tokens(window),
                    if provider_limit {
                        "model"
                    } else {
                        "configured"
                    },
                    estimated as f64 / window as f64 * 100.0
                );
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
                    "Config: context_window={} roles={} hooks={}",
                    self.config.context_window,
                    self.config.roles.len(),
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
            self.config = self.config_store.load().unwrap_or(self.config.clone());
            println!("Refreshed {} models from {}", fetch.models.len(), fetch.url);
            return Ok(());
        }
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

pub(crate) fn clean_text(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect()
}

fn io_failure(_: io::Error) -> AccordError {
    AccordError::invalid("Terminal I/O failed")
}
