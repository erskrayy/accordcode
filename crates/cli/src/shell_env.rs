//! Capture the user's exported login-shell environment once, without mutating
//! process-global environment or putting credentials in model context.
use nix::{
    fcntl::{FcntlArg, OFlag, fcntl},
    sys::signal::{Signal, killpg},
    unistd::{Pid, getuid},
};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read},
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{FileTypeExt, MetadataExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

const MAX_ENV_BYTES: usize = 1024 * 1024;
const MARKER: &[u8] = b"\0ACCORDCODE_LOGIN_ENV_V1\0";
const SAFE_PATH: &str = "/usr/local/bin:/usr/bin:/bin";
static SNAPSHOT: OnceLock<Snapshot> = OnceLock::new();

pub(crate) struct Snapshot {
    env: BTreeMap<OsString, OsString>,
    shell: PathBuf,
    source: &'static str,
}
pub(crate) fn snapshot() -> &'static Snapshot {
    SNAPSHOT.get_or_init(Snapshot::capture)
}

fn allowed_name(key: &OsStr) -> bool {
    let Some(name) = key.to_str() else {
        return false;
    };
    // Environment capture is not an excuse to make API keys, session cookies,
    // desktop buses, arbitrary loader settings or provider credentials tools.
    matches!(
        name,
        "HOME"
            | "USER"
            | "LOGNAME"
            | "SHELL"
            | "PATH"
            | "LANG"
            | "LANGUAGE"
            | "TERM"
            | "COLORTERM"
            | "TZ"
            | "EDITOR"
            | "VISUAL"
            | "XDG_CONFIG_HOME"
            | "XDG_DATA_HOME"
            | "XDG_CACHE_HOME"
            | "XDG_STATE_HOME"
            | "XDG_DATA_DIRS"
            | "XDG_CONFIG_DIRS"
            | "XDG_RUNTIME_DIR"
            | "SSH_AUTH_SOCK"
            | "CARGO_HOME"
            | "RUSTUP_HOME"
            | "GOPATH"
            | "GOROOT"
            | "JAVA_HOME"
            | "JDK_HOME"
            | "ANDROID_HOME"
            | "ANDROID_SDK_ROOT"
            | "NVM_DIR"
            | "PNPM_HOME"
            | "VOLTA_HOME"
            | "PYENV_ROOT"
            | "VIRTUAL_ENV"
            | "CONDA_PREFIX"
            | "SDKMAN_DIR"
            | "GEM_HOME"
            | "GEM_PATH"
            | "GPG_TTY"
    ) || name.starts_with("LC_") && name.bytes().all(|b| b == b'_' || b.is_ascii_uppercase())
}

fn filtered(vars: impl IntoIterator<Item = (OsString, OsString)>) -> BTreeMap<OsString, OsString> {
    vars.into_iter()
        .filter(|(k, v)| allowed_name(k) && !v.as_bytes().contains(&0))
        .collect()
}

fn shell_path() -> PathBuf {
    let path = std::env::var_os("SHELL").map(PathBuf::from).or_else(|| {
        nix::unistd::User::from_uid(getuid())
            .ok()
            .flatten()
            .map(|user| user.shell)
    });
    let fallback = || PathBuf::from("/bin/bash");
    let Some(path) = path else { return fallback() };
    // Bourne shells, fish and zsh support login+interactive+command options.
    // Other shells must not reinterpret the extraction command.
    if !path.is_absolute()
        || !path.is_file()
        || !matches!(
            path.file_name().and_then(OsStr::to_str),
            Some("bash" | "zsh" | "fish" | "sh" | "dash" | "ksh")
        )
    {
        return fallback();
    }
    path
}

fn capture_command(shell: &Path) -> io::Result<Vec<u8>> {
    // A login profile is user code, not an authorization to elevate.
    let mut child = Command::new("/usr/bin/setpriv")
        .args(["--no-new-privs", "--"])
        .arg(shell)
        .args([
            "-l",
            "-i",
            "-c",
            "/usr/bin/printf '\\000ACCORDCODE_LOGIN_ENV_V1\\000'; /usr/bin/env -0",
        ])
        .current_dir("/")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let pid = Pid::from_raw(child.id() as i32);
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("profile output unavailable"))?;
    let result = (|| {
        let flags = OFlag::from_bits_truncate(fcntl(&stdout, FcntlArg::F_GETFL)?);
        fcntl(&stdout, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut data = Vec::new();
        let mut buf = [0_u8; 8192];
        loop {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "profile capture exceeded 3 seconds",
                ));
            }
            match stdout.read(&mut buf) {
                Ok(0) => return Ok(data),
                Ok(n) if data.len() + n <= MAX_ENV_BYTES => data.extend_from_slice(&buf[..n]),
                Ok(_) => return Err(io::Error::other("profile capture exceeds 1 MiB")),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    })();
    // A broken interactive profile, including a child retaining stdout, cannot
    // permanently block startup. Kill its process group and reap the launcher.
    let _ = killpg(pid, Signal::SIGKILL);
    let _ = child.wait();
    result
}

fn parse_capture(bytes: &[u8]) -> Option<BTreeMap<OsString, OsString>> {
    let start = bytes.windows(MARKER.len()).rposition(|w| w == MARKER)? + MARKER.len();
    if bytes.last() != Some(&0) {
        return None;
    }
    let vars = bytes[start..].split(|b| *b == 0).filter_map(|record| {
        let eq = record.iter().position(|b| *b == b'=')?;
        Some((
            OsString::from_vec(record[..eq].to_vec()),
            OsString::from_vec(record[eq + 1..].to_vec()),
        ))
    });
    let env = filtered(vars);
    env.contains_key(OsStr::new("PATH")).then_some(env)
}

fn valid_socket(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let canonical = path.canonicalize().ok()?;
    let metadata = fs::metadata(&canonical).ok()?;
    (metadata.file_type().is_socket() && metadata.uid() == getuid().as_raw()).then_some(canonical)
}

impl Snapshot {
    fn capture() -> Self {
        let shell = shell_path();
        let inherited = filtered(std::env::vars_os());
        let profile = capture_command(&shell)
            .ok()
            .and_then(|bytes| parse_capture(&bytes));
        let source = if profile.is_some() {
            "login shell"
        } else {
            "inherited environment (login shell unavailable)"
        };
        let mut env = inherited.clone();
        if let Some(profile) = profile {
            env.extend(profile);
        }
        let mut paths: Vec<PathBuf> = std::env::split_paths(
            env.get(OsStr::new("PATH"))
                .map(OsString::as_os_str)
                .unwrap_or(OsStr::new(SAFE_PATH)),
        )
        .filter(|p| p.is_absolute())
        .collect();
        // Never drop a working GUI-agent PATH entry, and never authorize a
        // relative component to resolve against the selected project.
        if let Some(path) = inherited.get(OsStr::new("PATH")) {
            for part in std::env::split_paths(path).filter(|p| p.is_absolute()) {
                if !paths.contains(&part) {
                    paths.push(part);
                }
            }
        }
        for part in std::env::split_paths(SAFE_PATH) {
            if !paths.contains(&part) {
                paths.push(part);
            }
        }
        env.insert(
            "PATH".into(),
            std::env::join_paths(paths).unwrap_or_else(|_| SAFE_PATH.into()),
        );
        // Prefer the desktop process' known live agent socket to a stale path
        // in shell init files. Well-known runtime paths are only candidates.
        let mut candidates = Vec::new();
        for values in [&inherited, &env] {
            if let Some(sock) = values.get(OsStr::new("SSH_AUTH_SOCK")) {
                candidates.push(PathBuf::from(sock));
            }
        }
        let default_runtime = OsString::from(format!("/run/user/{}", getuid().as_raw()));
        let runtime = env
            .get(OsStr::new("XDG_RUNTIME_DIR"))
            .unwrap_or(&default_runtime);
        {
            for name in [
                "ssh-agent.socket",
                "ssh-agent",
                "keyring/ssh",
                "gnupg/S.gpg-agent.ssh",
            ] {
                candidates.push(PathBuf::from(runtime).join(name));
            }
        }
        env.remove(OsStr::new("SSH_AUTH_SOCK"));
        if let Some(socket) = candidates.iter().find_map(|path| valid_socket(path)) {
            env.insert("SSH_AUTH_SOCK".into(), socket.into_os_string());
        }
        env.insert("SHELL".into(), shell.as_os_str().to_owned());
        Self { env, shell, source }
    }
    #[cfg(test)]
    pub(crate) fn fixture(home: &Path, socket: &Path) -> Self {
        Self {
            env: BTreeMap::from([
                ("HOME".into(), home.as_os_str().to_owned()),
                ("PATH".into(), SAFE_PATH.into()),
                ("SSH_AUTH_SOCK".into(), socket.as_os_str().to_owned()),
            ]),
            shell: PathBuf::from("/bin/bash"),
            source: "fixture",
        }
    }
    pub(crate) fn path(&self) -> OsString {
        self.env
            .get(OsStr::new("PATH"))
            .cloned()
            .unwrap_or_else(|| SAFE_PATH.into())
    }
    pub(crate) fn shell(&self) -> PathBuf {
        self.shell.clone()
    }
    pub(crate) fn home(&self) -> Option<PathBuf> {
        self.env
            .get(OsStr::new("HOME"))
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    }
    pub(crate) fn ssh_socket(&self) -> Option<PathBuf> {
        self.env
            .get(OsStr::new("SSH_AUTH_SOCK"))
            .and_then(|p| valid_socket(Path::new(p)))
    }
    pub(crate) fn source(&self) -> &'static str {
        self.source
    }
    pub(crate) fn vars(&self) -> impl Iterator<Item = (&OsString, &OsString)> {
        self.env.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capture_discards_startup_noise_and_credentials() {
        let data = b"welcome\n\0ACCORDCODE_LOGIN_ENV_V1\0PATH=/opt/bin:/usr/bin\0HOME=/home/test\0OPENAI_API_KEY=not-a-key\0SSH_AUTH_SOCK=/tmp/example\0";
        let env = parse_capture(data).unwrap();
        assert_eq!(env[OsStr::new("PATH")], "/opt/bin:/usr/bin");
        assert!(!env.contains_key(OsStr::new("OPENAI_API_KEY")));
        assert!(parse_capture(b"PATH=/bin\0").is_none());
    }
    #[test]
    fn socket_requires_real_owned_socket() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.sock");
        assert!(valid_socket(&path).is_none());
        fs::write(&path, b"regular").unwrap();
        assert!(valid_socket(&path).is_none());
        fs::remove_file(&path).unwrap();
        match std::os::unix::net::UnixListener::bind(&path) {
            Ok(_listener) => assert_eq!(valid_socket(&path), path.canonicalize().ok()),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                eprintln!("Unix socket bind blocked in test executor")
            }
            Err(e) => panic!("socket bind: {e}"),
        }
    }
}
