mod connections;
mod terminal;
mod terminal_council;
mod tui;
mod tui_connections;
mod tui_input;
mod tui_theme;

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
    AccordError, CONTRACT_VERSION, Cancellation, ClaudeBridge, ClaudeLaunch, ConnectionId, Result,
};
use tokio::net::UnixListener;

async fn launch_terminal(storage: Option<&Path>, plain: bool) -> Result<()> {
    let path;
    let storage = match storage {
        Some(storage) => storage,
        None => {
            path = terminal::default_storage()?;
            &path
        }
    };
    if plain || !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        terminal::run(storage).await
    } else {
        tui::run(storage).await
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
    if arguments == ["--help"] || arguments == ["-h"] {
        println!(
            "AccordCode — terminal chat and Council\nUsage: accordcode [--plain] [--storage <directory>]\n       accordcode --help | --version\n       accordcode claude <storage-directory> [connection-id] [-- <Claude arguments>]\n       accordcode connections <storage-directory> [operation]"
        );
        return ExitCode::SUCCESS;
    }
    if arguments == ["--version"] || arguments == ["-V"] {
        println!(
            "accordcode {} (contract {CONTRACT_VERSION})",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    let result = match arguments.as_slice() {
        [] => launch_terminal(None, false).await,
        [option] if option == "--plain" => launch_terminal(None, true).await,
        [option, storage] if option == "--storage" => {
            launch_terminal(Some(Path::new(storage)), false).await
        }
        [plain, option, storage] if plain == "--plain" && option == "--storage" => {
            launch_terminal(Some(Path::new(storage)), true).await
        }
        [op, storage, rest @ ..] if op == "claude" => launch_claude(Path::new(storage), rest).await,
        [op, storage, rest @ ..] if op == "connections" => {
            connections::command(Path::new(storage), rest).await
        }
        _ => {
            eprintln!("Unsupported arguments. Use accordcode --help");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
