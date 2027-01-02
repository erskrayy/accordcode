//! Shell execution and persistent PTY jobs. util-linux's script(1) creates a
//! real controlling terminal inside the original Bubblewrap PID namespace;
//! this avoids unsafe fork/setsid hooks in the multithreaded agent.
use crate::{
    shell_env,
    tools::{ToolAccess, ToolOutcome, ToolRuntime, safe_workspace},
};
use accordcode_domain::Cancellation;
use nix::{
    sys::signal::{Signal, killpg},
    unistd::{Pid, getuid},
};
use serde_json::Value;
use std::{
    collections::HashMap,
    ffi::OsStr,
    fs,
    io::Write,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::mpsc,
};

const CONTEXT_BYTES: usize = 28_000;
const LOG_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SESSIONS: usize = 16;
const MAX_SCOPE_SESSIONS: usize = 4;
const PTY_AGENT: &str = "/tmp/accordcode-ssh-agent.sock";
type Sender = mpsc::UnboundedSender<(&'static str, String)>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Scope {
    session: String,
    root: PathBuf,
    policy: String,
}
impl Scope {
    pub(crate) fn new(session: &str, root: &Path, access: &ToolAccess) -> Self {
        Self {
            session: session.into(),
            root: root.into(),
            policy: serde_json::to_string(access).unwrap_or_default(),
        }
    }
}

#[derive(Default)]
struct Capture {
    prefix: Vec<u8>,
    tail: Vec<u8>,
    total: u64,
    streamed: usize,
    utf8: HashMap<&'static str, Vec<u8>>,
    file: Option<tempfile::NamedTempFile>,
    persisted: Option<PathBuf>,
    log_failed: bool,
}
// Retain only an incomplete final scalar. Malformed bytes are still
// rendered lossily, and stdout cannot complete a stderr code point.
fn complete_prefix(bytes: &[u8]) -> usize {
    let mut i = 0;
    while let Err(e) = std::str::from_utf8(&bytes[i..]) {
        i += e.valid_up_to();
        if let Some(len) = e.error_len() {
            i += len;
        } else {
            return i;
        }
    }
    bytes.len()
}
impl Capture {
    fn append(&mut self, stream: &'static str, bytes: &[u8], tx: Option<&Sender>) {
        if bytes.is_empty() {
            return;
        }
        if self.file.is_none() && self.persisted.is_none() && !self.log_failed {
            match tempfile::Builder::new()
                .prefix("accordcode-output-")
                .tempfile_in("/tmp")
            {
                Ok(file) => self.file = Some(file),
                Err(_) => self.log_failed = true,
            }
        }
        if self.total < LOG_BYTES
            && let Some(file) = self.file.as_mut()
        {
            let take = (LOG_BYTES - self.total).min(bytes.len() as u64) as usize;
            if file.write_all(&bytes[..take]).is_err() {
                self.log_failed = true;
            }
        }
        self.total = self.total.saturating_add(bytes.len() as u64);
        let n = bytes
            .len()
            .min(CONTEXT_BYTES.saturating_sub(self.prefix.len()));
        self.prefix.extend_from_slice(&bytes[..n]);
        if bytes.len() >= CONTEXT_BYTES {
            self.tail = bytes[bytes.len() - CONTEXT_BYTES..].to_vec();
        } else {
            let excess = self
                .tail
                .len()
                .saturating_add(bytes.len())
                .saturating_sub(CONTEXT_BYTES);
            self.tail.drain(..excess);
            self.tail.extend_from_slice(bytes);
        }
        if let Some(tx) = tx {
            let n = bytes.len().min(CONTEXT_BYTES.saturating_sub(self.streamed));
            if n > 0 {
                self.streamed += n;
                let pending = self.utf8.entry(stream).or_default();
                pending.extend_from_slice(&bytes[..n]);
                let end = complete_prefix(pending);
                if end > 0 {
                    let _ = tx.send((
                        stream,
                        String::from_utf8_lossy(&pending[..end]).into_owned(),
                    ));
                    pending.drain(..end);
                }
            }
        }
    }
    fn finish(&mut self) {
        if let Some(mut file) = self.file.take()
            && self.total > CONTEXT_BYTES as u64
        {
            if file.flush().is_err() {
                self.log_failed = true;
            }
            match file.keep() {
                Ok((_file, path)) => self.persisted = Some(path),
                Err(_) => self.log_failed = true,
            }
        }
    }
    fn view(&self, tail: bool) -> String {
        let bytes = if tail { &self.tail } else { &self.prefix };
        let mut text = String::from_utf8_lossy(bytes).into_owned();
        // A lossy conversion can expand invalid UTF-8; cap model-visible chars.
        if text.chars().count() > CONTEXT_BYTES {
            text = text.chars().take(CONTEXT_BYTES).collect();
        }
        if self.total > bytes.len() as u64 {
            text.push_str(&format!(
                "\n… output truncated; {} bytes produced",
                self.total
            ));
            if let Some(path) = self
                .persisted
                .as_deref()
                .or_else(|| self.file.as_ref().map(|f| f.path()))
            {
                text.push_str(&format!("; private log: {}", path.display()));
            }
            if self.total > LOG_BYTES {
                text.push_str(" (log capped at 64 MiB)");
            }
            if self.log_failed {
                text.push_str(" (log incomplete)");
            }
            text.push('\n');
        }
        text
    }
}
fn preflight(root: &Path, access: &ToolAccess) -> Result<(), String> {
    if access.read_only() {
        return Err("Shell disabled in read-only mode".into());
    }
    if access.full_access
        && (access.no_network || access.sandbox.is_some() || nix::unistd::geteuid().is_root())
    {
        return Err("Full access requires an ordinary user and unrestricted local launch".into());
    }
    for dir in std::iter::once(root).chain(access.extra_dirs.iter().map(PathBuf::as_path)) {
        if (!access.full_access && !safe_workspace(dir))
            || dir.canonicalize().as_deref().ok() != Some(dir)
        {
            return Err("bash requires an unchanged non-system workspace".into());
        }
    }
    if !Path::new("/usr/bin/bwrap").is_file() {
        return Err("Install Bubblewrap (bwrap) to run shell tools safely".into());
    }
    Ok(())
}
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Add existing absolute PATH directories that are intentionally user binary
/// directories, never bind the whole home, .config, .ssh, /run or /tmp.
fn bind_user_bins(cmd: &mut tokio::process::Command, snap: &shell_env::Snapshot) {
    let Some(home) = snap.home().and_then(|p| p.canonicalize().ok()) else {
        return;
    };
    for part in std::env::split_paths(&snap.path()) {
        if !part.starts_with(&home) || part == home {
            continue;
        }
        let Some(actual) = part.canonicalize().ok() else {
            continue;
        };
        if !actual.starts_with(&home) || actual == home || !actual.is_dir() {
            continue;
        }
        let restricted = [
            ".ssh",
            ".gnupg",
            ".config",
            ".cache",
            ".local/share/keyrings",
        ];
        if restricted
            .iter()
            .any(|r| part.starts_with(home.join(r)) || actual.starts_with(home.join(r)))
        {
            continue;
        }
        // Ordinary user- or toolchain-specific bin dirs only, not arbitrary
        // sensitive directories accidentally inserted into PATH.
        if part.file_name() != Some(OsStr::new("bin"))
            && part.file_name() != Some(OsStr::new("shims"))
        {
            continue;
        }
        let Ok(meta) = fs::metadata(&actual) else {
            continue;
        };
        if meta.uid() != getuid().as_raw() {
            continue;
        }
        cmd.arg("--ro-bind").arg(&actual).arg(&part);
        // Toolchain executables sometimes symlink into their installation.
        if actual != part {
            cmd.arg("--ro-bind").arg(&actual).arg(&actual);
        }
    }
}
fn bind_toolchain_runtime(cmd: &mut tokio::process::Command, snap: &shell_env::Snapshot) {
    let Some(home) = snap.home().and_then(|home| home.canonicalize().ok()) else {
        return;
    };
    if !fs::metadata(&home).is_ok_and(|m| m.uid() == getuid().as_raw()) {
        return;
    }
    for name in [
        ".rustup/toolchains",
        ".rustup/settings.toml",
        ".nvm/versions/node",
        ".pyenv/versions",
        ".pyenv/shims",
        ".pyenv/bin",
        ".pyenv/libexec",
        ".pyenv/version",
        ".npm-global/lib/node_modules",
        ".npm-packages/lib/node_modules",
        ".local/lib/node_modules",
        ".local/share/pnpm/store",
        ".local/share/pnpm/global",
        ".local/share/uv/python",
        ".local/share/uv/tools",
        ".sdkman/candidates",
        ".local/share/mise/installs",
        ".asdf/installs",
    ] {
        let path = home.join(name);
        let Ok(actual) = path.canonicalize() else {
            continue;
        };
        // A known manager path must not be a symlink to an arbitrary private
        // directory (or another user's files).
        if actual != path || !actual.starts_with(&home) {
            continue;
        }
        let Ok(meta) = fs::metadata(&actual) else {
            continue;
        };
        if meta.uid() != getuid().as_raw() || !(meta.is_file() || meta.is_dir()) {
            continue;
        }
        cmd.arg("--ro-bind").arg(&actual).arg(&path);
    }
    for (key, dir) in [
        ("RUSTUP_HOME", ".rustup"),
        ("PYENV_ROOT", ".pyenv"),
        ("ASDF_DATA_DIR", ".asdf"),
    ] {
        let path = home.join(dir);
        if path.canonicalize().as_deref().ok() == Some(&path)
            && fs::metadata(&path).is_ok_and(|m| m.is_dir() && m.uid() == getuid().as_raw())
        {
            cmd.env(key, &path);
        }
    }
}

fn bind_ssh_config(cmd: &mut tokio::process::Command, snap: &shell_env::Snapshot) {
    let Some(home) = snap.home() else { return };
    for name in ["config", "known_hosts", "known_hosts2"] {
        let path = home.join(".ssh").join(name);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_file()
            && meta.mode() & 0o022 == 0
            && meta.uid() == getuid().as_raw()
            && path.canonicalize().as_deref().ok() == Some(&path)
        {
            cmd.arg("--ro-bind").arg(&path).arg(&path);
        }
    }
}
/// System CA bundles may be symlinks into distro-specific extracted stores
/// (notably Arch/p11-kit). Only public system trust-store paths are mounted,
/// read-only. Never mount a user's keyring or disable certificate checks.
pub(crate) fn bind_network_trust(cmd: &mut tokio::process::Command) {
    for path in [
        "/etc/ssl/certs",
        "/etc/ca-certificates/extracted",
        "/etc/pki/ca-trust/extracted",
        "/etc/pki/tls/certs",
    ] {
        cmd.args(["--ro-bind-try", path, path]);
    }
}

async fn build_shell(
    root: &Path,
    access: &ToolAccess,
    command: &str,
    tty: bool,
    interactive: bool,
) -> Result<tokio::process::Command, String> {
    preflight(root, access)?;
    if access.auto_build {
        return build_auto_build_shell(root, access, command);
    }
    let shell = if !access.no_network
        && (access.sandbox.is_none() || access.host_environment || access.desktop_environment)
    {
        Some(
            tokio::task::spawn_blocking(shell_env::snapshot)
                .await
                .map_err(|_| "Cannot resolve login shell environment")?,
        )
    } else {
        None
    };
    build_shell_from_snapshot(root, access, command, tty, interactive, shell)
}

fn build_shell_from_snapshot(
    root: &Path,
    access: &ToolAccess,
    command: &str,
    tty: bool,
    interactive: bool,
    shell: Option<&shell_env::Snapshot>,
) -> Result<tokio::process::Command, String> {
    preflight(root, access)?;
    let shell = if access.no_network { None } else { shell };
    let mut cmd = tokio::process::Command::new("/usr/bin/bwrap");
    cmd.env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", "/tmp")
        .env("LANG", "C.UTF-8");
    if access.full_access {
        // Complete filesystem access as the same ordinary UID. The PID
        // namespace remains only to reap PTY/child processes on cancellation;
        // network and ordinary filesystem are the actual host; /run is masked.
        cmd.args(["--bind", "/", "/"]);
    } else if access.sandbox.is_some() || access.no_network {
        for path in [
            "/usr",
            "/bin",
            "/sbin",
            "/lib",
            "/lib64",
            "/etc/ld.so.cache",
            "/etc/terminfo",
            "/etc/passwd",
            "/etc/group",
        ] {
            // /etc/passwd and /etc/group are normally absent in strict sandbox;
            // add them only for native desktop host-env mode.
            if matches!(path, "/etc/passwd" | "/etc/group")
                && (!access.host_environment || access.no_network)
            {
                continue;
            }
            cmd.args(["--ro-bind-try", path, path]);
        }
        if !access.no_network {
            for path in [
                "/etc/hosts",
                "/etc/resolv.conf",
                "/etc/nsswitch.conf",
                "/etc/ssh/ssh_config",
            ] {
                cmd.args(["--ro-bind-try", path, path]);
            }
            bind_network_trust(&mut cmd);
        }
    } else {
        cmd.args(["--ro-bind", "/", "/"]);
    }
    if access.full_access {
        // Hide host admin/keyring/desktop sockets even with real home access.
        // /var/run normally aliases /run; handle a separate real directory too.
        cmd.args(["--tmpfs", "/run"]);
        if Path::new("/var/run")
            .canonicalize()
            .is_ok_and(|p| p != Path::new("/run"))
        {
            cmd.args(["--tmpfs", "/var/run"]);
        }
    } else {
        cmd.args(["--tmpfs", "/tmp", "--tmpfs", "/run"]);
    }
    if let Some(snap) = shell {
        let full = access.sandbox.is_none() || access.host_environment;
        for (key, val) in snap.vars() {
            let name = key.to_str().unwrap_or("");
            if name == "SSH_AUTH_SOCK" || name == "GPG_TTY" || name == "XDG_RUNTIME_DIR" {
                continue;
            }
            if full
                || matches!(
                    name,
                    "PATH" | "LANG" | "LANGUAGE" | "USER" | "LOGNAME" | "TERM" | "COLORTERM"
                )
                || name.starts_with("LC_")
            {
                cmd.env(key, val);
            }
        }
        if access.sandbox.is_some() {
            bind_toolchain_runtime(&mut cmd, snap);
            bind_user_bins(&mut cmd, snap);
            if access.host_environment {
                bind_ssh_config(&mut cmd, snap);
            }
        }
        if access.full_access {
            if access.host_environment
                && let Some(socket) = snap.ssh_socket()
            {
                cmd.arg("--ro-bind")
                    .arg(socket)
                    .arg("/run/accordcode-ssh-agent.sock")
                    .env("SSH_AUTH_SOCK", "/run/accordcode-ssh-agent.sock");
            }
        } else if full
            && !access.no_network
            && let Some(socket) = snap.ssh_socket()
        {
            cmd.arg("--ro-bind")
                .arg(&socket)
                .arg(PTY_AGENT)
                .env("SSH_AUTH_SOCK", PTY_AGENT);
        }
    }
    if access.full_access {
        cmd.args(["--unshare-user", "--unshare-pid"]);
    } else {
        for dir in std::iter::once(root).chain(access.extra_dirs.iter().map(PathBuf::as_path)) {
            cmd.arg("--bind").arg(dir).arg(dir);
        }
        cmd.arg("--unshare-all");
        if !access.no_network {
            cmd.arg("--share-net");
        }
    }
    cmd.arg("--chdir")
        .arg(root)
        .args(["--die-with-parent", "--new-session", "--proc", "/proc"]);
    // A private device namespace keeps /dev/null and PTYs usable while
    // preventing direct access to host device nodes.
    cmd.args(["--dev", "/dev"]);
    // No privilege elevation even if a script contains a missed/obfuscated
    // command. Bubblewrap sets NNP by default; check it inside the child and
    // refuse to run rather than rely on a version-specific implicit default.
    cmd.args(["--", "/bin/bash", "--noprofile", "--norc", "-c",
        r#"/usr/bin/grep -Eq '^NoNewPrivs:[[:space:]]+1$' /proc/self/status || { printf 'Privilege protection unavailable\n' >&2; exit 126; }; exec "$@""#,
        "accordcode-privilege-check"]);
    if tty {
        if !Path::new("/usr/bin/script").is_file() {
            return Err("Install util-linux (script) for PTY tools; tty:false runs a noninteractive pipe command".into());
        }
        // script executes through $SHELL; pin that wrapper to bash so a user's
        // fish choice cannot reinterpret POSIX quoting. The interactive shell
        // itself is the user's login shell when the host home is available.
        let child_shell = shell
            .map(|s| s.shell())
            .unwrap_or_else(|| PathBuf::from("/bin/bash"));
        let child_shell = child_shell.to_str().unwrap_or("/bin/bash");
        let body = if interactive && command.trim().is_empty() {
            if access.sandbox.is_none() && !access.no_network {
                format!(
                    "exec /usr/bin/env SHELL={} {} -l -i",
                    quote(child_shell),
                    quote(child_shell)
                )
            } else {
                "exec /bin/bash --noprofile --norc -i".into()
            }
        } else {
            format!(
                "exec /usr/bin/env SHELL={} /bin/bash --noprofile --norc -c {}",
                quote(child_shell),
                quote(command)
            )
        };
        let wrapped = format!("stty rows 30 cols 120 2>/dev/null || :; {body}");
        cmd.env("SHELL", "/bin/bash")
            .env("TERM", "xterm-256color")
            .args([
                "/usr/bin/script",
                "--quiet",
                "--flush",
                "--return",
                "--echo",
                "never",
                "--command",
                &wrapped,
                "/dev/null",
            ]);
    } else {
        cmd.args(["/bin/bash", "--noprofile", "--norc", "-c", command]);
    }
    cmd.current_dir(root)
        .stdin(if interactive {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    Ok(cmd)
}

/// Automatic shell runs cannot mutate the host project or access the
/// network. Cargo's cache and toolchain are visible only through known,
/// private-owner, read-only or disposable overlays; credentials are not mounted.
/// Keep only compiler-generated Cargo artifacts between isolated invocations.
/// The real project target is never mounted writable: this private, per-project
/// cache is a separate directory and cannot touch the user's source tree.
fn automatic_cargo_target(home: &Path, root: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let project_target = root.join("target");
    match fs::symlink_metadata(&project_target) {
        Ok(meta)
            if !meta.is_dir()
                || meta.file_type().is_symlink()
                || project_target.canonicalize().ok()? != project_target =>
        {
            return None;
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return None,
        _ => {}
    }
    let digest = aws_lc_rs::digest::digest(
        &aws_lc_rs::digest::SHA256,
        root.as_os_str().as_encoded_bytes(),
    );
    let key: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let mut path = home.to_path_buf();
    for component in [".cache", "accordcode", "auto-target", &key] {
        path.push(component);
        if path.starts_with(root) {
            return None;
        }
        if !path.exists() {
            if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&path)
                && e.kind() != std::io::ErrorKind::AlreadyExists
            {
                return None;
            }
        }
        let info = fs::symlink_metadata(&path).ok()?;
        if !info.is_dir()
            || info.file_type().is_symlink()
            || info.uid() != getuid().as_raw()
            || info.mode() & 0o022 != 0
            || path.canonicalize().ok()? != path
        {
            return None;
        }
        // Never bind a pre-existing, nonprivate cache root as writable.
        if component != ".cache" && component != "accordcode" && info.mode() & 0o077 != 0 {
            return None;
        }
    }
    Some(path)
}

fn build_auto_build_shell(
    root: &Path,
    access: &ToolAccess,
    command: &str,
) -> Result<tokio::process::Command, String> {
    preflight(root, access)?;
    if access.full_access
        || !access.no_network
        || access.host_environment
        || !access.extra_dirs.is_empty()
        || access.read_only()
    {
        return Err("Invalid automatic build sandbox".into());
    }
    if !crate::routine::isolated_shell_request(&serde_json::json!({"command":command})) {
        return Err("Invalid or elevated automatic shell command".into());
    }
    let plan = crate::routine::classify_build(root, &serde_json::json!({"command":command}));
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .and_then(|p| p.canonicalize().ok());
    if home
        .as_ref()
        .is_some_and(|p| root == p || p.starts_with(root))
    {
        return Err("Select the project folder for isolated shell commands, or use structured absolute-path file tools for ordinary home files".into());
    }
    let owned = |name: &str| -> Option<PathBuf> {
        let path = home.as_ref()?.join(name);
        let info = fs::symlink_metadata(&path).ok()?;
        (path.canonicalize().ok()? == path
            && info.uid() == getuid().as_raw()
            && (info.is_dir() || info.is_file()))
        .then_some(path)
    };
    let mut cmd = tokio::process::Command::new("/usr/bin/bwrap");
    cmd.env_clear()
        .env("HOME", "/tmp")
        .env("LANG", "C.UTF-8")
        .env("PATH", "/tmp/accordcode-bin:/usr/local/bin:/usr/bin:/bin")
        .env("CARGO_HOME", "/tmp/accordcode-cargo")
        .env("CARGO_NET_OFFLINE", "true")
        .env("RUSTUP_HOME", "/tmp/accordcode-rustup")
        .env("CARGO_TERM_COLOR", "never");
    for path in [
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/etc/ld.so.cache",
    ] {
        cmd.args(["--ro-bind-try", path, path]);
    }
    cmd.args([
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        "/run",
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--dir",
        "/tmp/accordcode-cargo",
        "--dir",
        "/tmp/accordcode-rustup",
    ]);
    let mut cargo = "/usr/bin/cargo";
    if let Some(bin) = owned(".local/bin").filter(|p| p.is_dir()) {
        cmd.arg("--ro-bind")
            .arg(bin)
            .arg("/tmp/accordcode-local-bin");
        cmd.env(
            "PATH",
            "/tmp/accordcode-bin:/tmp/accordcode-local-bin:/usr/local/bin:/usr/bin:/bin",
        );
    }
    if let Some(bin) = owned(".cargo/bin")
        && bin.is_dir()
        && bin.join("cargo").is_file()
    {
        cmd.arg("--ro-bind").arg(bin).arg("/tmp/accordcode-bin");
        cargo = "/tmp/accordcode-bin/cargo";
    }
    for (name, destination) in [
        (".rustup/toolchains", "/tmp/accordcode-rustup/toolchains"),
        (
            ".rustup/settings.toml",
            "/tmp/accordcode-rustup/settings.toml",
        ),
    ] {
        if let Some(path) = owned(name) {
            cmd.arg("--ro-bind").arg(path).arg(destination);
        }
    }
    for (name, destination) in [
        (".cargo/registry", "/tmp/accordcode-cargo/registry"),
        (".cargo/git", "/tmp/accordcode-cargo/git"),
    ] {
        if let Some(path) = owned(name).filter(|p| p.is_dir()) {
            cmd.arg("--overlay-src")
                .arg(path)
                .arg("--tmp-overlay")
                .arg(destination);
        }
    }
    // Project writes, including tests which delete or replace files, land in
    // the private overlay. Never fall back to a real writable bind.
    cmd.arg("--overlay-src")
        .arg(root)
        .arg("--tmp-overlay")
        .arg(root)
        .arg("--chdir")
        .arg(root);
    if root.join("Cargo.toml").is_file()
        && let Some(cache) = home
            .as_deref()
            .and_then(|h| automatic_cargo_target(h, root))
    {
        // Only generated build outputs survive; edits/deletions in the source
        // overlay never do. No existing host target or arbitrary path is bound.
        let target = root.join("target");
        cmd.arg("--bind")
            .arg(cache)
            .arg(&target)
            .env("CARGO_TARGET_DIR", target);
    }
    let mut body = String::from(
        "printf '[Auto: isolated offline shell; shell changes discarded. Use file tools for persistent edits.]\n'; ",
    );
    if let Some(plan) = plan {
        // Preserve the Cargo status for the existing recognized tail form.
        let argv = plan
            .args
            .iter()
            .map(|arg| quote(arg))
            .collect::<Vec<_>>()
            .join(" ");
        body.push_str(&format!("{cargo} {argv}"));
        if let Some(lines) = plan.tail {
            body.push_str(&format!(
                " 2>&1 | /usr/bin/tail -n {lines}; code=${{PIPESTATUS[0]}}"
            ));
            if plan.report_exit {
                body.push_str("; printf 'EXIT:%s\n' \"$code\"");
            }
            body.push_str("; exit \"$code\"");
        }
    } else {
        // Do not parse or reconstruct arbitrary shell. All operators run only
        // inside the same enforced, offline, discard-on-exit mount namespace.
        body.push_str(command);
    }
    cmd.args(["--", "/bin/bash", "--noprofile", "--norc", "-c",
        r#"/usr/bin/grep -Eq '^NoNewPrivs:[[:space:]]+1$' /proc/self/status || exit 126; exec /bin/bash --noprofile --norc -c "$1""#,
        "accordcode-isolated-shell", &body]);
    cmd.current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    Ok(cmd)
}

/// Execute only a previously classified literal inspection, no shell
/// interpolation or user PATH. The workspace bind is read-only and the
/// network is unshared, even when the owner enabled Full access.
fn build_routine_shell(
    root: &Path,
    routine: &crate::routine::RoutineCommand,
) -> Result<tokio::process::Command, String> {
    let access = ToolAccess {
        sandbox: Some(crate::tools::Sandbox::WorkspaceWrite),
        no_network: true,
        ..Default::default()
    };
    preflight(root, &access)?;
    let mut cmd = tokio::process::Command::new("/usr/bin/bwrap");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/tmp")
        .env("LANG", "C.UTF-8")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_PROTOCOL_FROM_USER", "0");
    for path in [
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/etc/ld.so.cache",
    ] {
        cmd.args(["--ro-bind-try", path, path]);
    }
    cmd.args([
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        "/run",
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
    ]);
    cmd.arg("--ro-bind")
        .arg(root)
        .arg(root)
        .arg("--chdir")
        .arg(root);
    cmd.args(["--", "/bin/bash", "--noprofile", "--norc", "-c",
        r#"/usr/bin/grep -Eq '^NoNewPrivs:[[:space:]]+1$' /proc/self/status || exit 126; exec "$@""#,
        "accordcode-routine"]);
    cmd.arg(routine.program).args(&routine.args);
    cmd.current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    Ok(cmd)
}

struct Group(Option<u32>);
impl Group {
    fn kill(&self) {
        if let Some(pid) = self.0 {
            let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL);
        }
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

pub(crate) async fn wait_cancel(token: &Cancellation) {
    while !token.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

enum ShellExecution<'a> {
    Normal,
    Interactive(mpsc::Receiver<String>),
    Routine(&'a crate::routine::RoutineCommand),
}

async fn shell_run(
    root: &Path,
    access: &ToolAccess,
    args: &Value,
    token: &Cancellation,
    tx: Option<Sender>,
    capture: Arc<Mutex<Capture>>,
    execution: ShellExecution<'_>,
) -> ToolOutcome {
    let (input, routine) = match execution {
        ShellExecution::Normal => (None, None),
        ShellExecution::Interactive(rx) => (Some(rx), None),
        ShellExecution::Routine(command) => (None, Some(command)),
    };
    if token.is_cancelled() {
        return ToolOutcome::error("Command cancelled before launch");
    }
    let interactive = input.is_some();
    let command = args["command"].as_str().unwrap_or("");
    if crate::tools::requests_privilege_escalation(command) {
        return ToolOutcome::error("Privilege escalation commands are prohibited");
    }
    let tty = !access.auto_build && args["tty"].as_bool().unwrap_or(true);
    if interactive && !tty {
        return ToolOutcome::error("Interactive sessions require tty=true");
    }
    if command.trim().is_empty() && !interactive && routine.is_none() {
        return ToolOutcome::error("bash requires command");
    }
    let timeout_ms = args["timeout_ms"]
        .as_u64()
        .unwrap_or(if interactive {
            1_800_000
        } else if access.auto_build {
            600_000
        } else {
            30_000
        })
        .clamp(100, if interactive { 1_800_000 } else { 600_000 });
    let command = tokio::select! {
        _ = wait_cancel(token) => return ToolOutcome::error("Command cancelled before launch"),
        result = async {
            if let Some(routine) = routine { build_routine_shell(root, routine) }
            else { build_shell(root, access, command, tty, interactive).await }
        } => match result {
            Ok(cmd) => cmd,
            Err(e) => return ToolOutcome::error(e),
        }
    };
    capture_process(command, tty, input, token, tx, capture, timeout_ms).await
}

/// Shared bounds/cancellation with the ordinary terminal, but the caller must
/// construct an approved fixed-argv host command. No shell is introduced here.
pub(crate) async fn run_approved_host_process(
    command: tokio::process::Command,
    token: &Cancellation,
    output: Option<Sender>,
    timeout_ms: u64,
) -> ToolOutcome {
    capture_process(
        command,
        false,
        None,
        token,
        output,
        Arc::new(Mutex::new(Capture::default())),
        timeout_ms,
    )
    .await
}

async fn capture_process(
    mut command: tokio::process::Command,
    tty: bool,
    mut input: Option<mpsc::Receiver<String>>,
    token: &Cancellation,
    tx: Option<Sender>,
    capture: Arc<Mutex<Capture>>,
    timeout_ms: u64,
) -> ToolOutcome {
    if token.is_cancelled() {
        return ToolOutcome::error("Command cancelled before launch");
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => return ToolOutcome::error(format!("Command spawn failed: {e}")),
    };
    let mut group = Group(child.id());
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let mut stdin = child.stdin.take();
    let mut a = [0u8; 8192];
    let mut b = [0u8; 8192];
    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut status = None;
    let mut cancelled = false;
    let mut timeout = false;
    let mut write_error = false;
    let deadline = tokio::time::sleep(Duration::from_millis(timeout_ms));
    tokio::pin!(deadline);
    loop {
        if !stdout_open && !stderr_open && status.is_some() {
            break;
        }
        tokio::select! {
            biased;
            _ = wait_cancel(token) => { cancelled = true; break; }
            _ = &mut deadline => { timeout = true; break; }
            result = child.wait(), if status.is_none() => status = Some(result.ok().and_then(|s| s.code()).unwrap_or(-1)),
            result = stdout.read(&mut a), if stdout_open => match result {
                Ok(0) | Err(_) => stdout_open = false,
                Ok(n) => capture.lock().unwrap().append(if tty { "terminal" } else { "stdout" }, &a[..n], tx.as_ref()),
            },
            result = stderr.read(&mut b), if stderr_open => match result {
                Ok(0) | Err(_) => stderr_open = false,
                Ok(n) => capture.lock().unwrap().append("stderr", &b[..n], tx.as_ref()),
            },
            text = async { input.as_mut().expect("input enabled").recv().await }, if input.is_some() && stdin.is_some() => {
                if let Some(text) = text {
                    // A full PTY input queue must not prevent Esc or deadline.
                    let writer = stdin.as_mut().expect("piped stdin");
                    if !matches!(tokio::time::timeout(Duration::from_millis(250), writer.write_all(text.as_bytes())).await, Ok(Ok(()))) {
                        write_error = true;
                        break;
                    }
                } else { stdin = None; input = None; }
            }
        }
    }
    if cancelled || timeout || write_error {
        group.kill();
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    group.0 = None;
    let mut capture = capture.lock().unwrap();
    capture.finish();
    let mut text = capture.view(false);
    if cancelled {
        text.push_str("\n[command cancelled and process group killed]\n");
    }
    if timeout {
        text.push_str(&format!(
            "\n[timed out after {timeout_ms} ms; process group killed]\n"
        ));
    }
    if write_error {
        text.push_str("\n[terminal input blocked; process group killed]\n");
    }
    if cancelled || timeout || write_error {
        return ToolOutcome::error(text);
    }
    let code = status.unwrap_or(-1);
    text.push_str(&format!("\n[exit code {code}]\n"));
    if code == 0 {
        ToolOutcome::ok(text)
    } else {
        ToolOutcome::error(text)
    }
}

pub(crate) async fn run_shell(
    root: &Path,
    access: &ToolAccess,
    args: &Value,
    token: &Cancellation,
    output: Option<Sender>,
) -> ToolOutcome {
    shell_run(
        root,
        access,
        args,
        token,
        output,
        Arc::new(Mutex::new(Capture::default())),
        ShellExecution::Normal,
    )
    .await
}

pub(crate) async fn run_routine(
    root: &Path,
    routine: &crate::routine::RoutineCommand,
    token: &Cancellation,
    output: Option<Sender>,
) -> ToolOutcome {
    // The original request never reaches a shell. Only validated argv is
    // passed to the fixed, private routine builder.
    let args = serde_json::json!({"tty":false,"timeout_ms":routine.timeout_ms});
    shell_run(
        root,
        &ToolAccess::default(),
        &args,
        token,
        output,
        Arc::new(Mutex::new(Capture::default())),
        ShellExecution::Routine(routine),
    )
    .await
}

struct Session {
    scope: Scope,
    cancel: Cancellation,
    input: mpsc::Sender<String>,
    line: Mutex<String>,
    capture: Arc<Mutex<Capture>>,
    result: Mutex<Option<(String, bool)>>,
    started: std::time::Instant,
}
static NEXT: AtomicU64 = AtomicU64::new(1_000_001);
static SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<Session>>>> = OnceLock::new();
fn sessions() -> &'static Mutex<HashMap<u64, Arc<Session>>> {
    SESSIONS.get_or_init(Default::default)
}

pub(crate) fn cancel_session(session: &str) -> bool {
    let mut jobs = sessions().lock().unwrap();
    let before = jobs.len();
    jobs.retain(|_, job| {
        if job.scope.session == session {
            job.cancel.cancel();
            false
        } else {
            true
        }
    });
    jobs.len() != before
}

pub(crate) async fn start(
    runtime: &ToolRuntime,
    scope: &Scope,
    args: &Value,
    parent: &Cancellation,
) -> ToolOutcome {
    if parent.is_cancelled() {
        return ToolOutcome::error("Turn cancelled");
    }
    if args["tty"] == false {
        return ToolOutcome::error("Interactive sessions require tty=true");
    }
    if let Err(e) = preflight(&runtime.root, &runtime.access) {
        return ToolOutcome::error(e);
    }
    let mut jobs = sessions().lock().unwrap();
    jobs.retain(|_, job| {
        // Finished sessions may be collected for up to 30 minutes; bounded
        // global state prevents a model from creating unbounded tasks.
        if job.started.elapsed() > Duration::from_secs(1860) {
            job.cancel.cancel();
            false
        } else {
            true
        }
    });
    if jobs.len() >= MAX_SESSIONS
        || jobs.values().filter(|job| job.scope == *scope).count() >= MAX_SCOPE_SESSIONS
    {
        return ToolOutcome::error(
            "Terminal session limit reached; collect or cancel a previous session.",
        );
    }
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel(8);
    let job = Arc::new(Session {
        scope: scope.clone(),
        cancel: Cancellation::default(),
        input: tx,
        line: Mutex::new(String::new()),
        capture: Arc::new(Mutex::new(Capture::default())),
        result: Mutex::new(None),
        started: std::time::Instant::now(),
    });
    jobs.insert(id, job.clone());
    drop(jobs);
    let root = runtime.root.clone();
    let access = runtime.access.clone();
    let args = args.clone();
    tokio::spawn(async move {
        let token = job.cancel.clone();
        let capture = job.capture.clone();
        let result = shell_run(
            &root,
            &access,
            &args,
            &token,
            None,
            capture,
            ShellExecution::Interactive(rx),
        )
        .await;
        *job.result.lock().unwrap() = Some((result.output, result.is_error));
    });
    ToolOutcome::ok(format!(
        "Started interactive bash job_id={id}. Use read/status, write with text, wait, or cancel. Session remains live across turns (30-minute ceiling). Never put credentials in tool inputs."
    ))
}

pub(crate) async fn action(
    runtime: &ToolRuntime,
    scope: &Scope,
    id: u64,
    args: &Value,
    token: &Cancellation,
) -> ToolOutcome {
    let job = {
        let jobs = sessions().lock().unwrap();
        let Some(job) = jobs.get(&id).filter(|job| &job.scope == scope) else {
            return ToolOutcome::error("Unknown or unavailable terminal session");
        };
        job.clone()
    };
    match args["action"].as_str().unwrap_or("") {
        "status" => ToolOutcome::ok(if job.result.lock().unwrap().is_some() {
            "finished; use wait to collect output"
        } else {
            "running"
        }),
        "read" => ToolOutcome::ok(format!(
            "{}\n[{}]",
            job.capture.lock().unwrap().view(true),
            if job.result.lock().unwrap().is_some() {
                "finished"
            } else {
                "running"
            }
        )),
        "write" => {
            let Some(text) = args["text"]
                .as_str()
                .filter(|t| !t.is_empty() && t.len() <= 8192)
            else {
                return ToolOutcome::error("write requires 1–8192 bytes of terminal text");
            };
            // Input can arrive one key at a time. Serialize admission and
            // queueing so a split command is checked in delivery order.
            let mut line = job.line.lock().unwrap();
            let joined = format!("{line}{text}");
            if token.is_cancelled() || job.cancel.is_cancelled() {
                return ToolOutcome::error("Terminal input cancelled");
            }
            if joined.len() > 16384 {
                return ToolOutcome::error("Terminal input line too long");
            }
            if crate::tools::requests_privilege_escalation(&joined) {
                return ToolOutcome::error("Privilege escalation commands are prohibited");
            }
            if job.result.lock().unwrap().is_some() {
                return ToolOutcome::error("Session has ended; collect with wait");
            }
            match job.input.try_send(text.to_owned()) {
                Ok(()) => {
                    *line = joined
                        .rsplit(['\r', '\n'])
                        .next()
                        .unwrap_or_default()
                        .into();
                    ToolOutcome::ok("Terminal input queued; use read or wait for actual output.")
                }
                Err(_) => ToolOutcome::error("Terminal input queue unavailable or full"),
            }
        }
        "cancel" | "wait" => {
            if args["action"] == "cancel" {
                job.cancel.cancel();
            }
            let mut streamed = 0usize;
            loop {
                if let Some(tx) = &runtime.output {
                    let capture = job.capture.lock().unwrap();
                    let end = streamed + complete_prefix(&capture.prefix[streamed..]);
                    if end > streamed {
                        let _ = tx.send((
                            "terminal",
                            String::from_utf8_lossy(&capture.prefix[streamed..end]).into_owned(),
                        ));
                        streamed = end;
                    }
                }
                if let Some((text, failed)) = job.result.lock().unwrap().as_ref().cloned() {
                    sessions().lock().unwrap().remove(&id);
                    return if failed {
                        ToolOutcome::error(text)
                    } else {
                        ToolOutcome::ok(text)
                    };
                }
                if token.is_cancelled() {
                    job.cancel.cancel();
                    return ToolOutcome::error("Terminal wait cancelled; process group stopping");
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
        _ => ToolOutcome::error("Unknown interactive terminal action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[tokio::test]
    async fn git_inspection_uses_real_repo_and_disables_fsmonitor() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("/usr/bin/git")
                    .env_clear()
                    .env("HOME", root)
                    .env("PATH", "/usr/bin")
                    .current_dir(root)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        git(&["init", "-q"]);
        fs::write(root.join("tracked"), "before").unwrap();
        git(&["add", "tracked"]);
        git(&["config", "core.fsmonitor", "false"]);
        fs::write(root.join("tracked"), "after").unwrap();
        let command =
            crate::routine::classify(root, &json!({"command":"git diff --name-only"})).unwrap();
        let result = run_routine(root, &command, &Cancellation::default(), None).await;
        assert!(
            !result.is_error && result.output.contains("tracked"),
            "{}",
            result.output
        );
    }
    #[tokio::test]
    async fn real_pty_and_non_pty_mode() {
        let dir = tempfile::tempdir().unwrap();
        let access = ToolAccess::default();
        let token = Cancellation::default();
        let tty = run_shell(
            dir.path(),
            &access,
            &json!({"command":"test -t 0 && test -t 1 && printf 'pty-ok\n'"}),
            &token,
            None,
        )
        .await;
        assert!(
            !tty.is_error && tty.output.contains("pty-ok"),
            "{}",
            tty.output
        );
        let (tx, mut rx) = mpsc::unbounded_channel();
        let pipe = run_shell(
            dir.path(),
            &access,
            &json!({"command":"test ! -t 0 && printf 'out'; printf 'err' >&2","tty":false}),
            &token,
            Some(tx),
        )
        .await;
        assert!(
            !pipe.is_error && pipe.output.contains("out") && pipe.output.contains("err"),
            "{}",
            pipe.output
        );
        let mut streams = Vec::new();
        while let Ok((stream, _)) = rx.try_recv() {
            streams.push(stream);
        }
        assert!(streams.contains(&"stdout") && streams.contains(&"stderr"));
    }
    #[tokio::test]
    async fn interactive_read_write_wait_cross_turn_scope_and_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let rt = ToolRuntime {
            root: dir.path().to_path_buf(),
            output: None,
            access: ToolAccess::default(),
            jobs: Default::default(),
            todos: Default::default(),
            read_only: false,
        };
        let scope = Scope::new("pty-test-session", &rt.root, &rt.access);
        let first_turn = Cancellation::default();
        let opened = start(&rt, &scope, &json!({"command":r#"test -t 0 || exit 4; printf 'ready\n'; read -r line; printf 'input:%s\n' "$line""#,"interactive":true,"timeout_ms":10000}), &first_turn).await;
        assert!(!opened.is_error, "{}", opened.output);
        let id = opened
            .output
            .split("job_id=")
            .nth(1)
            .unwrap()
            .split('.')
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap();
        first_turn.cancel(); // completed TUI Pending is dropped after a normal turn
        let second_turn = Cancellation::default();
        let other = Scope::new("other-session", &rt.root, &rt.access);
        assert!(
            action(
                &rt,
                &other,
                id,
                &json!({"action":"write","text":"bad\n"}),
                &second_turn
            )
            .await
            .is_error
        );
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let observed =
                    action(&rt, &scope, id, &json!({"action":"read"}), &second_turn).await;
                if observed.output.contains("ready") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            !action(
                &rt,
                &scope,
                id,
                &json!({"action":"write","text":"hello\n"}),
                &second_turn
            )
            .await
            .is_error
        );
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            action(&rt, &scope, id, &json!({"action":"wait"}), &second_turn),
        )
        .await
        .unwrap();
        assert!(
            !result.is_error && result.output.contains("input:hello"),
            "{}",
            result.output
        );
        let opened = start(
            &rt,
            &scope,
            &json!({"command":"sleep 10; touch escaped","interactive":true,"timeout_ms":20000}),
            &second_turn,
        )
        .await;
        let id = opened
            .output
            .split("job_id=")
            .nth(1)
            .unwrap()
            .split('.')
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap();
        assert!(
            action(
                &rt,
                &scope,
                id,
                &json!({"action":"write","text":"su"}),
                &second_turn
            )
            .await
            .is_error
        );
        assert!(
            !action(
                &rt,
                &scope,
                id,
                &json!({"action":"write","text":"pkex"}),
                &second_turn
            )
            .await
            .is_error
        );
        assert!(
            action(
                &rt,
                &scope,
                id,
                &json!({"action":"write","text":"ec id\n"}),
                &second_turn
            )
            .await
            .is_error
        );
        let stopped = tokio::time::timeout(
            Duration::from_secs(3),
            action(&rt, &scope, id, &json!({"action":"cancel"}), &second_turn),
        )
        .await
        .unwrap();
        assert!(
            stopped.is_error && stopped.output.contains("cancelled"),
            "{}",
            stopped.output
        );
        assert!(!dir.path().join("escaped").exists());
    }
    #[tokio::test]
    async fn ssh_agent_fixture_only_reaches_authorized_shell() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let socket = home.path().join("agent.sock");
        let mut agent = tokio::process::Command::new("/usr/bin/ssh-agent")
            .arg("-D")
            .arg("-a")
            .arg(&socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("openssh ssh-agent");
        for _ in 0..100 {
            if socket.exists() {
                break;
            }
            if agent.try_wait().unwrap().is_some() {
                let mut error = String::new();
                if let Some(mut stderr) = agent.stderr.take() {
                    let _ = stderr.read_to_string(&mut error).await;
                }
                if error.contains("Operation not permitted") || error.contains("Permission denied")
                {
                    eprintln!("SKIP: test executor denied Unix socket bind: {error}");
                    return;
                }
                panic!("ssh-agent fixture failed: {error}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(socket.exists(), "fixture SSH socket was not created");
        let key = home.path().join("fixture-key");
        let generated = tokio::process::Command::new("/usr/bin/ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .output()
            .await
            .unwrap();
        assert!(generated.status.success(), "fixture key generation failed");
        let added = tokio::process::Command::new("/usr/bin/ssh-add")
            .arg(&key)
            .env("SSH_AUTH_SOCK", &socket)
            .output()
            .await
            .unwrap();
        assert!(
            added.status.success(),
            "fixture ssh-add failed: {}",
            String::from_utf8_lossy(&added.stderr)
        );
        let snap = shell_env::Snapshot::fixture(home.path(), &socket);
        let mut access = ToolAccess {
            sandbox: Some(crate::tools::Sandbox::WorkspaceWrite),
            desktop_environment: true,
            host_environment: true,
            ..ToolAccess::default()
        };
        let mut cmd = build_shell_from_snapshot(
            project.path(),
            &access,
            "ssh-add -l",
            false,
            false,
            Some(&snap),
        )
        .unwrap();
        let out = cmd.output().await.unwrap();
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("ED25519"),
            "{} / {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        access.host_environment = false;
        for no_network in [false, true] {
            access.no_network = no_network;
            if no_network {
                access.host_environment = true;
            }
            let mut cmd = build_shell_from_snapshot(
                project.path(),
                &access,
                r#"test -z "${SSH_AUTH_SOCK:-}" && test ! -S /tmp/accordcode-ssh-agent.sock"#,
                false,
                false,
                Some(&snap),
            )
            .unwrap();
            assert!(
                cmd.output().await.unwrap().status.success(),
                "restricted socket must be hidden"
            );
        }
        let _ = agent.kill().await;
    }
    #[test]
    fn automatic_cargo_build_uses_disposable_overlay_and_no_host_credentials() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]").unwrap();
        let access = ToolAccess {
            sandbox: Some(crate::tools::Sandbox::WorkspaceWrite),
            no_network: true,
            auto_build: true,
            ..Default::default()
        };
        let cmd = build_auto_build_shell(
            &root,
            &access,
            r#"cargo test --locked 2>&1 | tail -25; echo "EXIT:${PIPESTATUS[0]}""#,
        )
        .unwrap();
        let args: Vec<_> = cmd.as_std().get_args().collect();
        assert!(args.windows(4).any(|w| w
            == [
                "--overlay-src",
                root.to_str().unwrap(),
                "--tmp-overlay",
                root.to_str().unwrap()
            ]));
        assert!(args.contains(&std::ffi::OsStr::new("--unshare-all")));
        assert!(!args.contains(&std::ffi::OsStr::new("--share-net")));
        for mount in args.windows(3).filter(|w| w[0] == "--bind") {
            assert!(
                mount[1]
                    .to_string_lossy()
                    .contains("/.cache/accordcode/auto-target/")
            );
            assert_eq!(mount[2], root.join("target").as_os_str());
        }
        assert!(
            args.last()
                .unwrap()
                .to_string_lossy()
                .contains("code=${PIPESTATUS[0]}")
        );
        assert!(
            !cmd.as_std()
                .get_envs()
                .any(|(key, _)| key == "SSH_AUTH_SOCK")
        );
        let compound =
            "ls target/debug/deps 2>/dev/null | head; echo ---; cargo test --locked --no-run";
        let cmd = build_auto_build_shell(&root, &access, compound).unwrap();
        assert!(
            cmd.as_std()
                .get_args()
                .last()
                .unwrap()
                .to_string_lossy()
                .contains(compound)
        );
        let destructive = build_auto_build_shell(&root, &access, "cargo test; rm -rf .").unwrap();
        assert!(
            destructive
                .as_std()
                .get_args()
                .any(|a| a == "--tmp-overlay")
        );
        assert!(build_auto_build_shell(&root, &access, "sudo rm -rf /").is_err());
    }

    #[tokio::test]
    async fn isolated_compound_shell_preserves_real_source_when_overlay_supported() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let file = root.join("source.txt");
        fs::write(&file, "original\n").unwrap();
        let access = ToolAccess {
            sandbox: Some(crate::tools::Sandbox::WorkspaceWrite),
            no_network: true,
            auto_build: true,
            ..Default::default()
        };
        // Probe the same enforced sandbox without weakening it on runners
        // that do not support nested namespaces or writable overlay mounts.
        let mut probe = build_auto_build_shell(&root, &access, "true").unwrap();
        let probe = probe.output().await.unwrap();
        if !probe.status.success() {
            let err = String::from_utf8_lossy(&probe.stderr);
            if err.contains("bwrap:")
                && (err.contains("Operation not permitted")
                    || err.contains("Permission denied")
                    || err.contains("Unknown option")
                    || err.contains("not supported")
                    || err.contains("Invalid argument"))
            {
                eprintln!("SKIP: executor lacks isolated overlay support: {err}");
                return;
            }
            panic!("Sandbox probe failed: {err}");
        }
        let mut cmd = build_auto_build_shell(
            &root,
            &access,
            "ls | head; echo ---; printf changed > source.txt; cat source.txt",
        )
        .unwrap();
        let out = cmd.output().await.unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("---") && stdout.contains("changed"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "original\n");
    }

    #[test]
    fn public_ca_mounts_include_arch_symlink_destination_read_only() {
        let mut cmd = tokio::process::Command::new("/usr/bin/bwrap");
        bind_network_trust(&mut cmd);
        let args: Vec<_> = cmd.as_std().get_args().collect();
        for path in [
            "/etc/ssl/certs",
            "/etc/ca-certificates/extracted",
            "/etc/pki/ca-trust/extracted",
            "/etc/pki/tls/certs",
        ] {
            assert!(args.windows(3).any(|w| w == ["--ro-bind-try", path, path]));
        }
        assert_eq!(args.len(), 12);
    }

    #[test]
    fn fragmented_unicode_stays_on_its_own_stream() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut c = Capture::default();
        for byte in "🦀中é".as_bytes() {
            c.append("stdout", &[*byte], Some(&tx));
            c.append("stderr", b"!", Some(&tx));
        }
        drop(tx);
        let mut result = String::new();
        while let Ok((stream, text)) = rx.try_recv() {
            if stream == "stdout" {
                result.push_str(&text)
            } else {
                assert_eq!(text, "!")
            }
        }
        assert_eq!(result, "🦀中é");
    }
    #[test]
    fn quote_preserves_apostrophes() {
        assert_eq!(quote("a'b"), "'a'\\''b'");
    }
    #[test]
    fn full_output_log_is_private_and_context_is_capped() {
        use std::os::unix::fs::PermissionsExt;
        let mut capture = Capture::default();
        let bytes = vec![b'x'; 35_000];
        capture.append("stdout", &bytes, None);
        capture.finish();
        assert!(capture.view(false).chars().count() < 30_000);
        let path = capture.persisted.take().unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_file(path).unwrap();
    }
}
