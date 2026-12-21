mod agent;
mod commands;
mod config;
mod connections;
mod council_engine;
mod memory;
mod models;
mod pricing;
mod session;
mod skills;
mod terminal;
mod terminal_input;
mod tools;
mod tui;
mod tui_connections;
mod tui_input;
mod tui_theme;
mod web_fetch;

use std::{
    ffi::OsString,
    io::{self, IsTerminal},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use accordcode_claude_bridge::{ClaudeProcessBridge, ConnectionsUi, CouncilUi, ProcessOptions};
use accordcode_connections::SecretToolStore;
use accordcode_domain::{
    AccordError, CONTRACT_VERSION, Cancellation, ClaudeBridge, ClaudeLaunch, ConnectionId,
    ConnectionStore, Result,
};
use tokio::net::UnixListener;

#[derive(Clone, Debug, Default)]
pub struct LaunchOptions {
    pub storage: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub model: Option<String>,
    pub plan: bool,
    pub arena: bool,
    pub budget: Option<String>,
    pub resume: Option<String>,
    pub resume_picker: bool,
    pub prompt: Option<String>,
    pub print: bool,
    pub plain: bool,
}

fn usage() -> &'static str {
    "AccordCode — terminal coding agent, chat and Council arena
Usage:
  accordcode [agent] [prompt]                 interactive TUI (prompt sent on start)
  accordcode [agent] --print \"<prompt>\"       non-interactive, answer to stdout
  accordcode [agent] --arena [\"<task>\"]       start Council arena immediately
  accordcode [agent] --plan                   start in read-only plan mode
  accordcode resume | [agent] --resume [<id>] | --continue
  accordcode [agent] --cwd <path> --model <name> --budget <tokens|$amount>
  accordcode --plain [options]                line-mode REPL without mouse capture
  accordcode --storage <directory> [options]
  accordcode --help | --version
  accordcode claude <storage-directory> [connection-id] [-- <Claude arguments>]
  accordcode connections <storage-directory> [operation]"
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
    let mut prompt_parts = Vec::new();
    while index < strings.len() {
        let argument = strings[index].as_str();
        match argument {
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(None);
            }
            "--version" | "-V" => {
                println!(
                    "accordcode {} (contract {CONTRACT_VERSION})",
                    env!("CARGO_PKG_VERSION")
                );
                return Ok(None);
            }
            "--plain" => options.plain = true,
            "--plan" => options.plan = true,
            "--arena" => options.arena = true,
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
    if options.print
        && options
            .prompt
            .as_deref()
            .is_none_or(|prompt| prompt.trim().is_empty())
    {
        return Err(AccordError::invalid("--print requires a non-empty prompt"));
    }
    Ok(Some(options))
}

fn prepare_options(mut options: LaunchOptions) -> Result<LaunchOptions> {
    if let Some(cwd) = &options.cwd {
        let canonical = std::fs::canonicalize(cwd)
            .map_err(|_| AccordError::invalid("--cwd directory does not exist"))?;
        if !canonical.is_dir() {
            return Err(AccordError::invalid("--cwd must be a directory"));
        }
        std::env::set_current_dir(&canonical)
            .map_err(|_| AccordError::invalid("Cannot change working directory"))?;
    }
    let storage = match options.storage.clone() {
        Some(storage) => storage,
        None => terminal::default_storage()?,
    };
    if let Some(model) = &options.model {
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
    let council = CouncilUi::new(Arc::clone(&store), &storage)?;
    tokio::select! {
        result = bridge.run(&launch, Cancellation::default()) => result,
        () = connections::serve(listener, store, connection_id, council) => {
            Err(AccordError::invalid("Connection manager socket stopped accepting requests"))
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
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
    let options = match parse_options(&arguments) {
        Ok(Some(options)) => options,
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    let options = match prepare_options(options) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    let result = launch_terminal(options).await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
