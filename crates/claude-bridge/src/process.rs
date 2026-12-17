use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{IsTerminal, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::PathBuf,
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use accordcode_connections::FileConnectionStore;
use accordcode_domain::{
    AccordError, Cancellation, ClaudeBridge, ClaudeLaunch, ConnectionId, ConnectionStore,
    ErrorKind, Result, SecretStore, Task,
};
use accordcode_gateway::{LocalGateway, validate_native_claude};
use nix::{
    sys::{
        signal::{SigSet, SigmaskHow, Signal, killpg, sigprocmask},
        termios::{SetArg, Termios, tcgetattr, tcsetattr},
    },
    unistd::{Pid, tcgetpgrp, tcsetpgrp},
};
use serde_json::json;
use tokio::{
    process::Command,
    signal::unix::{SignalKind, signal},
};

fn failure(message: &'static str) -> AccordError {
    AccordError {
        kind: ErrorKind::Transport,
        message: message.to_owned(),
    }
}

#[derive(Default)]
pub struct ProcessOptions {
    pub config_dir: Option<PathBuf>,
    pub arguments: Vec<OsString>,
}

pub struct ClaudeProcessBridge<S: SecretStore> {
    connections: Arc<FileConnectionStore<S>>,
    connection_id: ConnectionId,
    options: ProcessOptions,
}

struct ChildGroup(Pid);
impl Drop for ChildGroup {
    fn drop(&mut self) {
        let _ = killpg(self.0, Signal::SIGKILL);
    }
}

struct SessionSettings(PathBuf);

impl SessionSettings {
    fn new(gateway: &LocalGateway, model: &str) -> Result<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "accordcode-session-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| failure("Cannot create private session settings"))?
                .as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .map_err(|_| failure("Cannot create private session settings"))?;
        let settings = Self(directory);
        let token = std::str::from_utf8(gateway.process_token().expose())
            .map_err(|_| failure("Invalid process credential"))?;
        let data = json!({"env": {
            "ANTHROPIC_BASE_URL": gateway.base_url(), "ANTHROPIC_AUTH_TOKEN": token,
            "ANTHROPIC_API_KEY": "", "CLAUDE_CODE_OAUTH_TOKEN": "", "ANTHROPIC_CUSTOM_HEADERS": "",
            "CLAUDE_CODE_USE_BEDROCK": "", "CLAUDE_CODE_USE_VERTEX": "", "CLAUDE_CODE_USE_FOUNDRY": "",
            "ANTHROPIC_MODEL": model, "ANTHROPIC_SMALL_FAST_MODEL": model,
            "ANTHROPIC_DEFAULT_OPUS_MODEL": model, "ANTHROPIC_DEFAULT_SONNET_MODEL": model, "ANTHROPIC_DEFAULT_HAIKU_MODEL": model,
            "DISABLE_AUTOUPDATER": "1", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"
        }}).to_string();
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(settings.path())
            .and_then(|mut file| file.write_all(data.as_bytes()))
            .map_err(|_| failure("Cannot write private process settings"))?;
        Ok(settings)
    }

    fn path(&self) -> PathBuf {
        self.0.join("settings.json")
    }
}

impl Drop for SessionSettings {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Terminal {
    file: File,
    previous: Pid,
    attributes: Termios,
}

fn foreground(file: &File, group: Pid) -> Result<()> {
    let mut blocked = SigSet::empty();
    blocked.add(Signal::SIGTTOU);
    let mut previous = SigSet::empty();
    sigprocmask(SigmaskHow::SIG_BLOCK, Some(&blocked), Some(&mut previous))
        .map_err(|_| failure("Cannot protect terminal handover"))?;
    let result = tcsetpgrp(file, group).map_err(|_| failure("Cannot hand over native terminal"));
    let restored = sigprocmask(SigmaskHow::SIG_SETMASK, Some(&previous), None)
        .map_err(|_| failure("Cannot restore terminal signal mask"));
    result.and(restored)
}

impl Terminal {
    fn acquire() -> Result<Option<Self>> {
        if !std::io::stdin().is_terminal() {
            return Ok(None);
        }
        let file = File::options()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .map_err(|_| failure("Cannot open controlling terminal"))?;
        let previous =
            tcgetpgrp(&file).map_err(|_| failure("Cannot read terminal process group"))?;
        let attributes = tcgetattr(&file).map_err(|_| failure("Cannot read terminal settings"))?;
        Ok(Some(Self {
            file,
            previous,
            attributes,
        }))
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = foreground(&self.file, self.previous);
        let _ = tcsetattr(&self.file, SetArg::TCSANOW, &self.attributes);
    }
}

async fn cancelled(cancellation: &Cancellation) {
    while !cancellation.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

impl<S: SecretStore + 'static> ClaudeProcessBridge<S> {
    pub fn new(
        connections: Arc<FileConnectionStore<S>>,
        connection_id: ConnectionId,
        options: ProcessOptions,
    ) -> Self {
        Self {
            connections,
            connection_id,
            options,
        }
    }

    async fn run_process(
        &self,
        launch: &ClaudeLaunch,
        cancellation: &Cancellation,
        gateway: &LocalGateway,
    ) -> Result<()> {
        cancellation.check()?;
        let profile = self
            .connections
            .get(&self.connection_id)?
            .ok_or_else(|| AccordError {
                kind: ErrorKind::NotFound,
                message: "Connection not found".to_owned(),
            })?;
        validate_native_claude(&profile)?;
        let token = std::str::from_utf8(gateway.process_token().expose())
            .map_err(|_| failure("Invalid process credential"))?;
        if self.options.arguments.iter().any(|argument| {
            argument.to_str().is_some_and(|argument| {
                argument == "--settings"
                    || argument.starts_with("--settings=")
                    || argument.starts_with("--setting-sources")
            })
        }) {
            return Err(AccordError::invalid(
                "Session routing settings are owned by AccordCode",
            ));
        }
        let settings = SessionSettings::new(gateway, &profile.model_ids[0])?;
        let mut terminate = signal(SignalKind::terminate())
            .map_err(|_| failure("Cannot handle termination signal"))?;
        let mut interrupt = signal(SignalKind::interrupt())
            .map_err(|_| failure("Cannot handle interrupt signal"))?;
        let mut hangup =
            signal(SignalKind::hangup()).map_err(|_| failure("Cannot handle hangup signal"))?;
        let terminal = Terminal::acquire()?;
        let mut command = Command::new(&launch.executable);
        command
            .current_dir(&launch.project_dir)
            .args(&self.options.arguments)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .env("ANTHROPIC_BASE_URL", gateway.base_url())
            .env("ANTHROPIC_AUTH_TOKEN", token)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("CLAUDE_CODE_OAUTH_TOKEN")
            .env_remove("ANTHROPIC_CUSTOM_HEADERS")
            .env_remove("CLAUDE_CODE_USE_BEDROCK")
            .env_remove("CLAUDE_CODE_USE_VERTEX")
            .env_remove("CLAUDE_CODE_USE_FOUNDRY")
            .env("ANTHROPIC_MODEL", &profile.model_ids[0])
            .env("ANTHROPIC_SMALL_FAST_MODEL", &profile.model_ids[0])
            .env("ANTHROPIC_DEFAULT_OPUS_MODEL", &profile.model_ids[0])
            .env("ANTHROPIC_DEFAULT_SONNET_MODEL", &profile.model_ids[0])
            .env("ANTHROPIC_DEFAULT_HAIKU_MODEL", &profile.model_ids[0])
            .env("DISABLE_AUTOUPDATER", "1")
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .kill_on_drop(true)
            .process_group(0);
        if let Some(directory) = &self.options.config_dir {
            command.env("CLAUDE_CONFIG_DIR", directory);
        }
        if !launch.plugin_dir.as_os_str().is_empty() {
            command.arg("--plugin-dir").arg(&launch.plugin_dir);
        }
        command.arg("--settings").arg(settings.path());
        let mut child = command
            .spawn()
            .map_err(|_| failure("Cannot launch installed Claude Code"))?;
        let group = ChildGroup(Pid::from_raw(
            child
                .id()
                .and_then(|id| i32::try_from(id).ok())
                .ok_or_else(|| failure("Cannot identify Claude process group"))?,
        ));
        if let Some(terminal) = &terminal {
            foreground(&terminal.file, group.0)?;
            let _ = killpg(group.0, Signal::SIGCONT);
        }
        let result = loop {
            tokio::select! {
                status = child.wait() => break status.map_err(|_| failure("Cannot wait for Claude Code")),
                _ = cancelled(cancellation) => break Err(AccordError { kind: ErrorKind::Cancelled, message: "Claude session cancelled".to_owned() }),
                _ = terminate.recv() => break Err(AccordError { kind: ErrorKind::Cancelled, message: "Claude session terminated".to_owned() }),
                _ = hangup.recv() => break Err(AccordError { kind: ErrorKind::Cancelled, message: "Claude terminal disconnected".to_owned() }),
                _ = interrupt.recv() => { let _ = killpg(group.0, Signal::SIGINT); },
            }
        };
        if result.is_err() {
            let _ = killpg(group.0, Signal::SIGTERM);
            if tokio::time::timeout(Duration::from_secs(1), child.wait())
                .await
                .is_err()
            {
                let _ = killpg(group.0, Signal::SIGKILL);
                let _ = child.wait().await;
            }
        }
        drop(group);
        drop(terminal);
        let status = result?;
        if status.success() {
            Ok(())
        } else {
            Err(failure(
                "Claude Code exited unsuccessfully; native stderr is available",
            ))
        }
    }
}

impl<S: SecretStore + 'static> ClaudeBridge for ClaudeProcessBridge<S> {
    fn run<'task>(
        &'task self,
        launch: &'task ClaudeLaunch,
        cancellation: Cancellation,
    ) -> Task<'task, ()> {
        Box::pin(async move {
            cancellation.check()?;
            let gateway = LocalGateway::bind(
                self.connections.clone(),
                self.connection_id.clone(),
                Duration::from_secs(300),
            )
            .await?;
            let result = self.run_process(launch, &cancellation, &gateway).await;
            let shutdown = gateway.shutdown().await;
            result.and(shutdown)
        })
    }

    fn append_plan<'task>(&'task self, _plan: &'task str) -> Task<'task, ()> {
        Box::pin(async {
            Err(AccordError {
                kind: ErrorKind::Unsupported,
                message: "Native mod prompt append is not implemented in the gateway task"
                    .to_owned(),
            })
        })
    }
}
