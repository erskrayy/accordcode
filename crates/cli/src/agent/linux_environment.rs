//! Small allowlisted Linux host snapshot sent with the ordinary agent prompt.
//! Do not serialize the login environment or SSH configuration. Availability is
//! advisory, not authorization: the sandbox can still block tools and sockets.
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::Read,
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use nix::unistd::{AccessFlags, access};
use serde_json::{Value, json};

const TOOLS: &[&str] = &[
    "ssh", "git", "rg", "docker", "tmux", "bash", "zsh", "fish", "cargo", "python3",
];
const MAX_PATH_DIRS: usize = 256;
const OS_RELEASE_LIMIT: u64 = 32 * 1024;

// These values are filenames, not a list of identities. Looking at the standard
// paths only lets us say "not detected", never "there are no keys".
const DEFAULT_IDENTITIES: &[&str] = &[
    "id_ed25519",
    "id_ecdsa",
    "id_rsa",
    "id_ed25519_sk",
    "id_ecdsa_sk",
    "id_dsa",
    "id_xmss",
];

/// Report *data*, not shell syntax or additional instructions. Strip bidi/line
/// controls so directory names and distributor text cannot alter prompt layout.
fn printable(s: &OsStr) -> String {
    let value = s.to_string_lossy();
    let mut chars = value.chars();
    let mut result: String = chars.by_ref().take(1024).map(|c| {
        if c.is_control() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            '\u{fffd}'
        } else {
            c
        }
    }).collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

fn read_distro(path: &Path) -> Option<String> {
    // The system file may be a symlink to /usr/lib/os-release. Parse as text;
    // never execute the file, expand variables, or evaluate command substitution.
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(OS_RELEASE_LIMIT)
        .read_to_string(&mut text)
        .ok()?;
    let get = |name: &str| {
        text.lines()
            .rev()
            .filter_map(|line| line.split_once('='))
            .find(|(key, _)| *key == name)
            .map(|(_, raw)| {
                let raw = raw.trim();
                let value = raw
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .or_else(|| raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                    .unwrap_or(raw);
                printable(OsStr::new(value))
            })
            .filter(|value| !value.is_empty())
    };
    get("PRETTY_NAME").or_else(|| {
        get("ID").map(|id| match get("VERSION_ID") {
            Some(version) => format!("{id} {version}"),
            None => id,
        })
    })
}

fn distro() -> &'static str {
    static DISTRO: OnceLock<String> = OnceLock::new();
    DISTRO
        .get_or_init(|| {
            read_distro(Path::new("/etc/os-release"))
                .or_else(|| read_distro(Path::new("/usr/lib/os-release")))
                .unwrap_or_else(|| "unknown".to_owned())
        })
        .as_str()
}

fn path_dirs(path: Option<&OsStr>, cwd: &Path) -> Vec<PathBuf> {
    path.into_iter()
        .flat_map(env::split_paths)
        .take(MAX_PATH_DIRS)
        .map(|dir| cwd.join(dir))
        .collect()
}

fn tools_in(cwd: &Path, path: Option<&OsStr>) -> Value {
    let dirs = path_dirs(path, cwd);
    let mut result = serde_json::Map::new();
    for &name in TOOLS {
        let found = dirs.iter().any(|dir| {
            let file = dir.join(name);
            file.is_file() && access(file.as_path(), AccessFlags::X_OK).is_ok()
        });
        result.insert(name.to_owned(), Value::Bool(found));
    }
    Value::Object(result)
}

fn socket_status(sock: Option<&OsStr>) -> &'static str {
    let Some(sock) = sock.filter(|s| !s.is_empty()) else {
        return "unset";
    };
    let path = Path::new(sock);
    if !path.is_absolute() {
        return "non_absolute";
    }
    match fs::metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => "socket_present_not_contacted",
        Ok(_) => "not_a_socket",
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "path_missing",
        Err(_) => "unavailable",
    }
}

fn snapshot(
    cwd: &Path,
    trusted: bool,
    distribution: &str,
    mut lookup: impl FnMut(&str) -> Option<OsString>,
) -> Value {
    let path = lookup("PATH");
    let shell = lookup("SHELL").filter(|s| !s.is_empty());
    let mut fields = json!({
        "os": "linux", "distro": distribution, "cwd": printable(cwd.as_os_str()),
        "shell": shell.as_deref().map(printable), "tools_on_path": tools_in(cwd, path.as_deref())
    });
    if trusted {
        let home = lookup("HOME")
            .filter(|s| Path::new(s).is_absolute())
            .map(PathBuf::from);
        fields["home"] = json!(home.as_deref().map(|s| printable(s.as_os_str())));
        let ssh_dir = home.as_deref().map(|p| p.join(".ssh"));
        fields["ssh_config_file"] = json!(ssh_dir.as_ref().map(|dir| dir.join("config").is_file()));
        fields["ssh_default_identity_file_detected"] = json!(ssh_dir.as_ref().map(|dir| {
            DEFAULT_IDENTITIES
                .iter()
                .any(|name| dir.join(name).is_file())
        }));
        fields["ssh_auth_sock"] = json!(socket_status(lookup("SSH_AUTH_SOCK").as_deref()));
    }
    fields
}

/// Use the same immutable filtered snapshot as the shell executor. Restoring
/// ordinary Desktop PATH does not require a grant to the SSH agent. The login
/// shell executes in its own safe capture cwd (not the workspace), only for
/// sessions whose local launch policy already restores the login environment.
/// An untrusted workspace never discloses HOME, SSH config or identity state.
pub(super) fn collect(
    cwd: &Path,
    trusted: bool,
    terminal_enabled: bool,
    host_enabled: bool,
    desktop_path: bool,
    net_enabled: bool,
) -> String {
    // --no-network strengthens the shell mount/environment policy too.
    let host_enabled = host_enabled && net_enabled;
    let restore_path = net_enabled && (host_enabled || desktop_path);
    let mut data = if restore_path {
        let shell = crate::shell_env::snapshot();
        let mut data = snapshot(cwd, trusted, distro(), |key| match key {
            "PATH" => Some(shell.path()),
            "HOME" => shell.home().map(PathBuf::into_os_string),
            "SHELL" => Some(shell.shell().into_os_string()),
            "SSH_AUTH_SOCK" if host_enabled && net_enabled => {
                shell.ssh_socket().map(PathBuf::into_os_string)
            }
            _ => None,
        });
        data["environment_source"] = json!(shell.source());
        data
    } else {
        let mut data = snapshot(cwd, trusted, distro(), |key| match key {
            "PATH" if terminal_enabled => Some(OsString::from("/usr/local/bin:/usr/bin:/bin")),
            "SSH_AUTH_SOCK" => None,
            _ => env::var_os(key),
        });
        data["environment_source"] = json!("process_metadata_only");
        data
    };
    data["terminal_available"] = json!(terminal_enabled);
    data["restored_login_path_for_terminal"] = json!(restore_path);
    data["host_environment_enabled_for_terminal"] = json!(host_enabled);
    data["network_allowed_by_tool_policy"] = json!(net_enabled);
    data["tool_availability_note"] = json!(
        "Host executable checks only; toolchain dependencies and paths inside the terminal sandbox can differ."
    );
    if terminal_enabled {
        data["terminal_commands_use"] = json!("/bin/bash");
    }
    if trusted {
        if !terminal_enabled {
            data["ssh_auth_sock"] = json!("terminal_disabled");
        } else if !net_enabled {
            data["ssh_auth_sock"] = json!("disabled_by_no_network");
        } else if !host_enabled {
            data["ssh_auth_sock"] = json!("not_exposed_to_terminal");
        }
        if terminal_enabled && !host_enabled {
            data["terminal_home"] = json!("/tmp");
        }
    }
    data.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::BTreeMap,
        os::{
            fd::AsRawFd,
            unix::{
                fs::{PermissionsExt, symlink},
                net::UnixStream,
            },
        },
    };

    #[test]
    fn reports_metadata_but_no_key_material_or_config_or_environment_values() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let ssh = home.join(".ssh");
        let cwd = tmp.path().join("work");
        fs::create_dir_all(&ssh).unwrap();
        fs::create_dir_all(cwd.join("bin")).unwrap();
        fs::write(ssh.join("config"), "NEVER_SEND_CONFIG").unwrap();
        fs::write(ssh.join("id_ed25519"), "NEVER_SEND_KEY").unwrap();
        let sock = tmp.path().join("NEVER_SEND_SOCKET");
        // A real UNIX socket inode without opening a listening endpoint or
        // connecting to an SSH agent. The prompt must not reveal its path.
        let (local, _peer) = UnixStream::pair().unwrap();
        symlink(format!("/proc/self/fd/{}", local.as_raw_fd()), &sock).unwrap();
        fs::write(cwd.join("bin/ssh"), "test").unwrap();
        fs::set_permissions(cwd.join("bin/ssh"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(cwd.join("bin/rg"), "test").unwrap();
        fs::set_permissions(cwd.join("bin/rg"), fs::Permissions::from_mode(0o600)).unwrap();
        let vars = BTreeMap::from([
            ("HOME", home.into_os_string()),
            ("SHELL", OsString::from("/bin/fish")),
            ("SSH_AUTH_SOCK", sock.into_os_string()),
            ("PATH", OsString::from("bin")),
            ("MY_TOKEN", OsString::from("NEVER_SEND_TOKEN")),
        ]);
        let value = snapshot(&cwd, true, "Test Linux", |k| vars.get(k).cloned());
        assert_eq!(value["cwd"], cwd.to_string_lossy().as_ref());
        assert_eq!(value["home"], vars["HOME"].to_string_lossy().as_ref());
        assert_eq!(value["shell"], "/bin/fish");
        assert_eq!(value["tools_on_path"]["ssh"], true);
        assert_eq!(value["tools_on_path"]["rg"], false);
        assert_eq!(value["ssh_auth_sock"], "socket_present_not_contacted");
        assert_eq!(value["ssh_config_file"], true);
        assert_eq!(value["ssh_default_identity_file_detected"], true);
        let encoded = value.to_string();
        for secret in ["NEVER_SEND", "id_ed25519", "MY_TOKEN"] {
            assert!(!encoded.contains(secret));
        }
    }

    #[test]
    fn untrusted_workspace_does_not_probe_home_or_agent() {
        let value = snapshot(Path::new("/tmp/work"), false, "Linux", |key| {
            assert!(matches!(key, "PATH" | "SHELL"));
            None
        });
        assert!(value.get("home").is_none());
        assert!(value.get("ssh_auth_sock").is_none());
        assert!(value.get("ssh_config_file").is_none());
    }

    #[test]
    fn desktop_path_restoration_and_ssh_grant_are_distinct() {
        let cwd = std::env::current_dir().unwrap();
        let value: Value =
            serde_json::from_str(&collect(&cwd, true, true, false, true, true)).unwrap();
        assert_eq!(value["restored_login_path_for_terminal"], true);
        assert_eq!(value["host_environment_enabled_for_terminal"], false);
        assert_eq!(value["terminal_home"], "/tmp");
        assert_eq!(value["ssh_auth_sock"], "not_exposed_to_terminal");
        let hidden: Value =
            serde_json::from_str(&collect(&cwd, false, true, false, true, true)).unwrap();
        assert_eq!(hidden["restored_login_path_for_terminal"], true);
        assert!(hidden.get("home").is_none());
        assert!(hidden.get("ssh_auth_sock").is_none());
        let offline: Value =
            serde_json::from_str(&collect(&cwd, true, true, true, true, false)).unwrap();
        assert_eq!(offline["restored_login_path_for_terminal"], false);
        assert_eq!(offline["host_environment_enabled_for_terminal"], false);
        assert_eq!(offline["ssh_auth_sock"], "disabled_by_no_network");
    }

    #[test]
    fn socket_status_never_claims_authentication() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(socket_status(None), "unset");
        assert_eq!(socket_status(Some(OsStr::new("relative"))), "non_absolute");
        assert_eq!(
            socket_status(Some(t.path().join("missing").as_os_str())),
            "path_missing"
        );
        assert_eq!(socket_status(Some(t.path().as_os_str())), "not_a_socket");
    }

    #[test]
    fn distro_parsed_as_bounded_data_and_display_controls_removed() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("os-release");
        fs::write(&f, "ID=debian\nVERSION_ID=\"13\"\n").unwrap();
        assert_eq!(read_distro(&f).as_deref(), Some("debian 13"));
        fs::write(&f, "ID=debian\nPRETTY_NAME='Debian GNU/Linux 13'\n").unwrap();
        assert_eq!(read_distro(&f).as_deref(), Some("Debian GNU/Linux 13"));
        assert_eq!(printable(OsStr::new("x\n\u{202e}y")), "x��y");
        assert!(printable(OsStr::new(&"x".repeat(8000))).chars().count() <= 1025);
    }
}
