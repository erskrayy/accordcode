use std::{collections::HashMap, env, fs::File, io::Read, process::Stdio, time::Duration};

use accordcode_domain::Cancellation;
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout, Command},
    sync::mpsc,
    time::{sleep, timeout},
};

use crate::{
    Client, Control, Event, FRAME_LIMIT, Failure, Status,
    catalog::{safe_model, trusted_path},
    claude::{Claude, valid_session},
    codex::Codex,
    opencode::OpenCode,
    output::Output,
    protocol::{Action, Protocol, Turn, safe_id},
};

// Native tools can start grandchildren. Cover timeout, broken sinks and drops
// of the Rust future as well as the explicit cancel path.
struct Group(Pid);
impl Drop for Group {
    fn drop(&mut self) {
        let _ = killpg(self.0, Signal::SIGKILL);
    }
}

fn launch(client: Client, turn: Turn) -> Result<(Command, Box<dyn Protocol>), Failure> {
    if turn.prompt.trim().is_empty()
        || turn.prompt.len() > FRAME_LIMIT
        || turn.model.as_deref().is_some_and(|m| !safe_model(m))
        || turn.resume.as_deref().is_some_and(|s| {
            !safe_id(s)
                || matches!(s, "." | "..")
                || (client == Client::Claude && !valid_session(s))
        })
    {
        return Err(Failure::InvalidInput);
    }
    let path = client.executable(&turn.cwd).ok_or(Failure::Unavailable)?;
    let mut command = Command::new(path);
    command
        .current_dir(&turn.cwd)
        .env_clear()
        .env("PATH", trusted_path(&turn.cwd))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .process_group(0);
    // The client may use its own protected login, but must never inherit API
    // keys, injected endpoints, trace settings or another client's auth.
    for name in [
        "HOME",
        "USER",
        "LOGNAME",
        "LANG",
        "LC_ALL",
        "TMPDIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
    ] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    let config = match client {
        Client::Codex => "CODEX_HOME",
        Client::Claude => "CLAUDE_CONFIG_DIR",
        Client::OpenCode => "OPENCODE_CONFIG_DIR",
    };
    if let Some(path) = env::var_os(config) {
        if !std::path::Path::new(&path).is_absolute() {
            return Err(Failure::InvalidInput);
        }
        command.env(config, path);
    }
    let protocol: Box<dyn Protocol> = match client {
        Client::Codex => Box::new(Codex::new(turn)),
        Client::Claude => Box::new(Claude::new(turn)),
        Client::OpenCode => Box::new(OpenCode::new(turn)),
    };
    command.args(protocol.args());
    Ok((command, protocol))
}

// Keep native request ids private and prevent queued, stale or cross-turn
// decisions from granting a future permission with a predictable RPC id.
#[derive(Default)]
struct Approvals(HashMap<String, String>);

impl Approvals {
    fn offer(&mut self, native: String) -> Result<String, Failure> {
        if self.0.len() >= 32 || self.0.contains_key(&native) {
            return Err(Failure::Protocol);
        }
        let mut bytes = [0; 16];
        File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut bytes))
            .map_err(|_| Failure::Unavailable)?;
        let id = format!("{:032x}", u128::from_ne_bytes(bytes));
        self.0.insert(native, id.clone());
        Ok(id)
    }

    fn resolve(&self, id: &str) -> Result<&str, Failure> {
        self.0
            .iter()
            .find(|(_, ticket)| *ticket == id)
            .map(|(native, _)| native.as_str())
            .ok_or(Failure::InvalidInput)
    }
}

async fn write(input: &mut Option<ChildStdin>, value: serde_json::Value) -> Result<(), Failure> {
    let mut frame = serde_json::to_vec(&value).map_err(|_| Failure::Protocol)?;
    frame.push(b'\n');
    if frame.len() > FRAME_LIMIT {
        return Err(Failure::Protocol);
    }
    input
        .as_mut()
        .ok_or(Failure::Protocol)?
        .write_all(&frame)
        .await
        .map_err(|_| Failure::Disconnected)
}

async fn exchange(
    protocol: &mut dyn Protocol,
    input: &mut Option<ChildStdin>,
    stdout: ChildStdout,
    controls: &mut mpsc::Receiver<Control>,
    output: &mut Output<'_>,
) -> Result<(), Failure> {
    let mut reader = BufReader::new(stdout);
    let mut buffer = Vec::new();
    let mut approvals = Approvals::default();
    let mut actions = protocol.start()?;
    loop {
        for action in actions {
            if controls.is_closed() {
                return Err(Failure::Cancelled);
            }
            match action {
                Action::Send(value) => write(input, value).await?,
                Action::CloseInput => {
                    input.take();
                }
                Action::Emit(mut event) => {
                    match &mut event {
                        Event::Approval { id, .. } => *id = approvals.offer(id.clone())?,
                        Event::ApprovalClosed { id } => {
                            *id = approvals.0.remove(id).ok_or(Failure::Protocol)?
                        }
                        _ => {}
                    }
                    output.send(event)?;
                }
                Action::Finish if approvals.0.is_empty() => return Ok(()),
                Action::Finish => return Err(Failure::Protocol),
                Action::Fail(code) => return Err(code),
            }
        }
        // read_until is cancellation safe if the partial buffer survives a
        // control frame. Recompute the remaining limit each time.
        let mut bounded = (&mut reader).take((FRAME_LIMIT - buffer.len()) as u64);
        actions = tokio::select! {
            biased;
            control = controls.recv() => match control {
                Some(Control::Decide {id, allow}) => protocol.decide(approvals.resolve(&id)?,allow)?,
                None | Some(Control::Cancel) => return Err(Failure::Cancelled),
            },
            read = bounded.read_until(b'\n', &mut buffer) => {
                if read.map_err(|_| Failure::Disconnected)? == 0 { return Err(Failure::Disconnected); }
                if buffer.last() != Some(&b'\n') { return Err(Failure::Protocol); }
                let value = serde_json::from_slice(&buffer).map_err(|_| Failure::Protocol)?;
                buffer.clear();
                protocol.receive(value)?
            }
        };
    }
}

async fn cancelled(token: &Cancellation) {
    while !token.is_cancelled() {
        sleep(Duration::from_millis(10)).await;
    }
}

pub(crate) async fn run(
    client: Client,
    turn: Turn,
    timeout_ms: u64,
    controls: &mut mpsc::Receiver<Control>,
    cancel: &Cancellation,
    output: &mut Output<'_>,
) -> Result<(), Failure> {
    if !(1..=86_400_000).contains(&timeout_ms) {
        return Err(Failure::InvalidInput);
    }
    if cancel.is_cancelled() || controls.is_closed() {
        return Err(Failure::Cancelled);
    }
    let resume = turn.resume.is_some();
    let (mut command, mut protocol) = launch(client, turn)?;
    output.send(Event::Status {
        state: if resume {
            Status::Resuming
        } else {
            Status::Starting
        },
    })?;
    if cancel.is_cancelled() || controls.is_closed() {
        return Err(Failure::Cancelled);
    }
    let mut child = command.spawn().map_err(|_| Failure::Unavailable)?;
    let group = Group(Pid::from_raw(
        child
            .id()
            .and_then(|id| id.try_into().ok())
            .ok_or(Failure::Unavailable)?,
    ));
    let mut input = child.stdin.take();
    let stdout = child.stdout.take().ok_or(Failure::Unavailable)?;
    let result = tokio::select! {
        biased;
        () = cancelled(cancel) => Err(Failure::Cancelled),
        () = sleep(Duration::from_millis(timeout_ms)) => Err(Failure::Timeout),
        result = exchange(&mut *protocol, &mut input, stdout, controls, output) => result,
    };
    if result.is_err() {
        let _ = timeout(Duration::from_millis(150), async {
            for action in protocol.cancel() {
                if let Action::Send(value) = action {
                    write(&mut input, value).await?;
                }
            }
            Ok::<_, Failure>(())
        })
        .await;
    }
    drop(input);
    // Give the client a short chance to persist its session or interrupt a
    // running tool, then reap the entire private group. No automatic replay.
    let grace = if result.is_ok() { 1200 } else { 350 };
    let status = timeout(Duration::from_millis(grace), child.wait()).await;
    drop(group);
    if status.is_err() {
        let _ = child.wait().await;
    }
    result?;
    match status {
        Ok(Ok(exit)) if !exit.success() => Err(Failure::Provider),
        Ok(Err(_)) => Err(Failure::Disconnected),
        Err(_) => Err(Failure::Timeout),
        _ => Ok(()),
    }
}
