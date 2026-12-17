use std::{path::PathBuf, process::ExitCode, sync::Arc};

use accordcode_claude_bridge::{ClaudeProcessBridge, ProcessOptions};
use accordcode_connections::{FileConnectionStore, SecretToolStore};
use accordcode_domain::{CONTRACT_VERSION, Cancellation, ClaudeBridge, ClaudeLaunch, ConnectionId};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if arguments.is_empty() || arguments == ["--help"] || arguments == ["-h"] {
        println!(
            "AccordCode — local Claude gateway\nUsage: accordcode [--help | --version]\n       accordcode claude <storage-directory> <connection-id> [-- <Claude arguments>]"
        );
        ExitCode::SUCCESS
    } else if arguments == ["--version"] || arguments == ["-V"] {
        println!(
            "accordcode {} (contract {CONTRACT_VERSION})",
            env!("CARGO_PKG_VERSION")
        );
        ExitCode::SUCCESS
    } else if arguments.len() >= 3 && arguments[0] == "claude" {
        if arguments.len() > 3 && arguments[3] != "--" {
            eprintln!("Claude arguments must follow --");
            return ExitCode::from(2);
        }
        let result = async {
            let connection_id = ConnectionId::try_from(arguments[2].to_str().unwrap_or("").to_owned())?;
            let store = Arc::new(FileConnectionStore::open(PathBuf::from(&arguments[1]), SecretToolStore::default())?);
            if store.cleanup_pending()? {
                eprintln!("Connection secret cleanup is pending; use the documented recovery before accepting real keys");
            }
            let options = ProcessOptions { config_dir: None, arguments: arguments.iter().skip(4).cloned().collect() };
            let bridge = ClaudeProcessBridge::new(store, connection_id, options);
            let project_dir = std::env::current_dir().map_err(|_| accordcode_domain::AccordError::invalid("Cannot determine project directory"))?;
            bridge.run(&ClaudeLaunch { executable: PathBuf::from("claude"), project_dir, plugin_dir: PathBuf::new() }, Cancellation::default()).await
        }.await;
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        }
    } else {
        eprintln!("Unsupported arguments. Use accordcode --help");
        ExitCode::from(2)
    }
}
