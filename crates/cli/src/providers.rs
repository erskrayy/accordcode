//! Private one-turn endpoint. No socket, arbitrary executable, remote route,
//! login material, or prompt on argv. The parent owns both ends of the pipe.
use std::{
    ffi::OsString,
    io::{self, BufRead, IsTerminal, Read, Write},
    path::PathBuf,
    process::ExitCode,
    sync::Arc,
    time::Duration,
};

use accordcode_connections::{FileConnectionStore, SecretToolStore};
use accordcode_domain::Cancellation;
use accordcode_providers::{
    Control, Envelope, Event, FRAME_LIMIT, Failure, Providers, Request, VERSION,
};
use serde::de::DeserializeOwned;
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{mpsc, oneshot},
};

fn read<T: DeserializeOwned>() -> Result<T, Failure> {
    let mut line = Vec::new();
    io::stdin()
        .lock()
        .take(FRAME_LIMIT as u64)
        .read_until(b'\n', &mut line)
        .map_err(|_| Failure::Disconnected)?;
    if line.last() != Some(&b'\n') {
        return Err(Failure::InvalidInput);
    }
    serde_json::from_slice(&line).map_err(|_| Failure::InvalidInput)
}

fn write(out: &mut impl Write, event: Event) -> io::Result<()> {
    serde_json::to_writer(&mut *out, &event)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn controls(cancel: Cancellation) -> mpsc::Receiver<Control> {
    let (tx, rx) = mpsc::channel(32);
    // Tokio's stdin blocking task could keep runtime shutdown waiting for a
    // command after the terminal event. This dedicated reader dies with the pipe.
    std::thread::spawn(move || {
        while let Ok(command @ Control::Decide { .. }) = read::<Control>() {
            if tx.try_send(command).is_err() {
                break;
            }
        }
        // Explicit cancellation, malformed control, overflow or parent EOF.
        cancel.cancel();
    });
    rx
}

async fn serve(storage: Option<PathBuf>) -> Result<(), Failure> {
    let Envelope { version, request } = read()?;
    if version != VERSION {
        return Err(Failure::Unsupported);
    }
    let cwd = std::env::current_dir().map_err(|_| Failure::InvalidInput)?;
    let store = if matches!(request, Request::Native { .. }) {
        None
    } else {
        storage
            .or_else(|| crate::terminal::default_storage().ok())
            .and_then(|dir| FileConnectionStore::open(dir, SecretToolStore::default()).ok())
            .map(Arc::new)
    };
    let providers = Providers::new(&cwd, store)?;
    let cancel = Cancellation::default();
    let mut terminate = signal(SignalKind::terminate()).map_err(|_| Failure::Unavailable)?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(|_| Failure::Unavailable)?;
    let token = cancel.clone();
    tokio::spawn(async move {
        tokio::select! { _ = terminate.recv() => {}, _ = interrupt.recv() => {} }
        token.cancel();
    });
    let (tx, mut rx) = mpsc::channel(256);
    let (done, wait) = oneshot::channel();
    let token = cancel.clone();
    std::thread::spawn(move || {
        let mut out = io::stdout().lock();
        while let Some(event) = rx.blocking_recv() {
            if let Event::Error { code } = &event
                && io::stderr().is_terminal()
            {
                eprintln!("AccordCode provider: {code}");
            }
            if write(&mut out, event).is_err() {
                token.cancel();
                return;
            }
        }
        let _ = done.send(());
    });
    let controls = if matches!(request, Request::Discover) {
        mpsc::channel(1).1
    } else {
        controls(cancel.clone())
    };
    let result = providers
        .run(request, controls, cancel, &mut |event| {
            tx.try_send(event).map_err(|_| Failure::Disconnected)
        })
        .await;
    drop(tx);
    tokio::time::timeout(Duration::from_secs(2), wait)
        .await
        .map_err(|_| Failure::Disconnected)?
        .map_err(|_| Failure::Disconnected)?;
    result
}

pub async fn command(args: &[OsString]) -> ExitCode {
    let storage = match args {
        [stdio] if stdio == "--stdio" => None,
        [stdio, flag, dir] if stdio == "--stdio" && flag == "--storage" => Some(PathBuf::from(dir)),
        _ => {
            eprintln!("Usage: accordcode providers --stdio [--storage DIR]");
            return ExitCode::from(2);
        }
    };
    if io::stdin().is_terminal() || io::stdout().is_terminal() {
        eprintln!("Provider RPC requires private stdin and stdout pipes");
        return ExitCode::from(2);
    }
    match serve(storage).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => {
            if code != Failure::Disconnected {
                let _ = write(&mut io::stdout().lock(), Event::Error { code });
            }
            ExitCode::FAILURE
        }
    }
}
