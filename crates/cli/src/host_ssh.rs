//! An explicit, local-owner SSH capability. The generic workspace shell never
//! gets the host's private keys or sockets from this route. Only a fixed-argv,
//! noninteractive OpenSSH child accesses the owner's normal local authentication.
use crate::{
    shell_env,
    tools::{ToolOutcome, ToolRuntime},
};
use accordcode_domain::Cancellation;
use nix::unistd::{User, geteuid, getuid};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::process::Command;

const MAX_CONFIG_BYTES: u64 = 128 * 1024;
const MAX_ALIASES: usize = 100;

/// Literal destination only: no user-supplied SSH options, shell syntax,
/// user@host, URL, port override, paths, wildcards or proxy directives.
fn literal_alias(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn validate(input: &Value) -> Result<(), String> {
    let bad = || {
        "Invalid SSH request: list_aliases needs no additional fields; run needs a literal host and one reviewable command".to_owned()
    };
    let fields = input.as_object().ok_or_else(bad)?;
    match input["action"].as_str() {
        Some("list_aliases") if fields.len() == 1 => Ok(()),
        Some("run") => {
            if fields
                .keys()
                .any(|key| !matches!(key.as_str(), "action" | "host" | "command" | "timeout_ms"))
                || !input["host"].as_str().is_some_and(literal_alias)
                || input
                    .get("timeout_ms")
                    .is_some_and(|v| !v.as_u64().is_some_and(|n| (100..=600_000).contains(&n)))
            {
                return Err(bad());
            }
            let command = input["command"].as_str().ok_or_else(bad)?;
            // Allow newlines and tabs for scripts/heredocs; show them verbatim in
            // the approval. Reject CR, terminal escapes and bidi controls.
            if command.trim().is_empty()
                || command.len() > 8192
                || command.chars().any(|c| (c.is_control() && !matches!(c, '\n' | '\t')) || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
            {
                return Err(bad());
            }
            if crate::tools::requests_privilege_escalation(command) {
                return Err("Privilege escalation commands are prohibited; use the configured remote account's ordinary permissions".into());
            }
            Ok(())
        }
        _ => Err(bad()),
    }
}

fn owner_home() -> Result<PathBuf, String> {
    if geteuid().is_root() || geteuid() != getuid() {
        return Err("Host SSH requires an ordinary local owner, not root".into());
    }
    let home = User::from_uid(getuid())
        .ok()
        .flatten()
        .map(|user| user.dir)
        .ok_or("Cannot resolve the local owner's home directory")?;
    let home = home
        .canonicalize()
        .map_err(|_| "Cannot resolve the local owner's home directory")?;
    if !home.is_absolute()
        || !fs::metadata(&home).is_ok_and(|m| m.is_dir() && m.uid() == getuid().as_raw())
    {
        return Err("Local owner home directory is unavailable".into());
    }
    Ok(home)
}

fn parse_aliases(text: &str) -> Vec<String> {
    let mut aliases = BTreeSet::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some((key, raw)) = line.split_once(|c: char| c.is_ascii_whitespace() || c == '=')
            && key.eq_ignore_ascii_case("host")
        {
            for word in raw
                .trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '=')
                .split_ascii_whitespace()
            {
                let name = word
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(word);
                if literal_alias(name) {
                    aliases.insert(name.to_owned());
                    if aliases.len() >= MAX_ALIASES {
                        return aliases.into_iter().collect();
                    }
                }
            }
        }
    }
    aliases.into_iter().collect()
}

fn read_aliases(home: &Path) -> Result<Vec<String>, String> {
    // Limit discovery to the primary owned config. Do not follow Include,
    // execute Match/ProxyCommand, or read identity/known_hosts files. The
    // normal host SSH client can still resolve an exact alias supplied by the
    // owner, including aliases defined by Include or system config.
    let path = home.join(".ssh").join("config");
    if path.canonicalize().as_deref().ok() != Some(&path) {
        return Err("No directly owned ~/.ssh/config available for alias discovery; ask the owner for a configured alias name (no credentials)".into());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&path)
        .map_err(|_| "Cannot open the local SSH config for alias discovery")?;
    let meta = file
        .metadata()
        .map_err(|_| "Cannot inspect local SSH config metadata")?;
    if !meta.is_file()
        || meta.uid() != getuid().as_raw()
        || meta.mode() & 0o022 != 0
        || meta.len() > MAX_CONFIG_BYTES
    {
        return Err(
            "SSH config is not an owned, bounded regular file; ask the owner for an alias name"
                .into(),
        );
    }
    let mut text = String::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|_| "Cannot parse local SSH config")?;
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err("SSH config is too large for alias discovery".into());
    }
    Ok(parse_aliases(&text))
}

fn command_for(home: &Path, snapshot: &shell_env::Snapshot, host: &str, remote: &str) -> Command {
    // No model-supplied options, -F, proxy commands, shell wrapper, key paths
    // or auth environment. Trusted owner OpenSSH config (including its own
    // ProxyJump/ProxyCommand/Match exec) remains normal host behavior; this
    // is disclosed in the one-time approval. Never run with root privileges.
    let mut cmd = Command::new("/usr/bin/setpriv");
    cmd.env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("LANG", "C.UTF-8");
    // The host socket remains usable only for this approved process. It is
    // never mounted into, or exported to, the model's workspace shell.
    if let Some(socket) = snapshot.ssh_socket() {
        cmd.env("SSH_AUTH_SOCK", socket);
    }
    cmd.args([
        "--no-new-privs",
        "--",
        "/usr/bin/ssh",
        "-n",
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "NumberOfPasswordPrompts=0",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "UpdateHostKeys=no",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ForwardX11=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "ControlMaster=no",
        "-o",
        "ControlPath=none",
        "-o",
        "ControlPersist=no",
        "-o",
        "RemoteCommand=none",
        "-o",
        "SessionType=default",
        "-o",
        "ForkAfterAuthentication=no",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ConnectionAttempts=1",
        "--",
    ])
    .arg(host)
    .arg(remote)
    .current_dir(home)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true)
    .process_group(0);
    cmd
}

/// Called only after the agent's explicit one-time local-owner grant. The
/// generic tool executor deliberately cannot call this capability.
pub(crate) async fn run(
    runtime: &ToolRuntime,
    input: &Value,
    cancellation: &Cancellation,
) -> ToolOutcome {
    if runtime.read_only || runtime.access.blocked("ssh_remote").is_some() {
        return ToolOutcome::error("Host SSH requires a network-enabled local owner session");
    }
    if cancellation.is_cancelled() {
        return ToolOutcome::error("Host SSH cancelled before execution");
    }
    if let Err(e) = validate(input) {
        return ToolOutcome::error(e);
    }
    let home = match owner_home() {
        Ok(home) => home,
        Err(e) => return ToolOutcome::error(e),
    };
    if input["action"] == "list_aliases" {
        return match tokio::task::spawn_blocking(move || read_aliases(&home)).await {
            Ok(Ok(aliases)) => ToolOutcome::ok(json!({
                "aliases": aliases,
                "note": "Literal aliases only from the primary SSH config. No host contacted, no SSH config values or identity material returned. Include/system aliases may be supplied by the owner. Each remote command requires separate approval."
            }).to_string()),
            Ok(Err(e)) => ToolOutcome::error(e),
            Err(_) => ToolOutcome::error("SSH alias discovery interrupted"),
        };
    }
    if !Path::new("/usr/bin/setpriv").is_file() || !Path::new("/usr/bin/ssh").is_file() {
        return ToolOutcome::error(
            "Host SSH requires system OpenSSH and util-linux setpriv; no unsafe fallback",
        );
    }
    let snapshot = tokio::select! {
        _ = crate::shell_terminal::wait_cancel(cancellation) => return ToolOutcome::error("Host SSH cancelled before launch"),
        result = tokio::task::spawn_blocking(shell_env::snapshot) => match result {
            Ok(snap) => snap,
            Err(_) => return ToolOutcome::error("Cannot resolve login environment"),
        }
    };
    let cmd = command_for(
        &home,
        snapshot,
        input["host"].as_str().unwrap(),
        input["command"].as_str().unwrap(),
    );
    let timeout_ms = input["timeout_ms"].as_u64().unwrap_or(30_000);
    let mut outcome = crate::shell_terminal::run_approved_host_process(
        cmd,
        cancellation,
        runtime.output.clone(),
        timeout_ms,
    )
    .await;
    if outcome.is_error {
        outcome.output.push_str("\nHost SSH used the normal local client. A remote command may have completed or continued after a disconnect or timeout; inspect the remote state before retrying. If host-key verification or authentication failed, ask the owner to verify the host and unlock their existing SSH identity in their own terminal. Never disable verification or request copying a key into the workspace.");
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::fs::PermissionsExt};

    #[test]
    fn aliases_are_literal_and_no_config_values_or_identity_files_are_read() {
        let home = tempfile::tempdir().unwrap();
        let ssh = home.path().join(".ssh");
        fs::create_dir(&ssh).unwrap();
        let config = ssh.join("config");
        fs::write(&config, "Host vps other \n  HostName 192.0.2.1\n  IdentityFile ~/.ssh/PRIVATE\nHost=third\nHost !bad *.example good # hidden\nMatch exec \"echo SECRET\"\nInclude other-config\n").unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(ssh.join("other-config"), "Host hidden-include").unwrap();
        fs::write(ssh.join("PRIVATE"), "never-read").unwrap();
        assert_eq!(
            read_aliases(home.path()).unwrap(),
            ["good", "other", "third", "vps"]
        );
        fs::set_permissions(&config, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(read_aliases(home.path()).is_err());
    }

    #[test]
    fn rejects_option_injection_extra_fields_and_privilege_escalation() {
        for host in [
            "-F",
            "ssh://example",
            "foo@bar",
            "host;echo",
            "host\nother",
            "*.test",
            "",
        ] {
            assert!(
                validate(&json!({"action":"run","host":host,"command":"uptime"})).is_err(),
                "{host}"
            );
        }
        for command in [
            "sudo id",
            "bash -c 'sudo id'",
            "echo before\nsudo id",
            "echo\rhidden",
            "echo \x1b[2J",
            "echo \u{202e}something",
            "",
        ] {
            assert!(validate(&json!({"action":"run","host":"vps","command":command})).is_err());
        }
        assert!(validate(&json!({"action":"run","host":"vps","command":"uptime","args":["-o","StrictHostKeyChecking=no"]})).is_err());
        assert!(validate(&json!({"action":"list_aliases","host":"vps"})).is_err());
        assert!(validate(&json!({"action":"run","host":"vps","command":"uptime; df -h"})).is_ok());
        let script = "f=$(mktemp)\ncat > \"$f\" <<'EOF'\nprint('hello')\nEOF\npython3 \"$f\"\nrm -f -- \"$f\"";
        assert!(validate(&json!({"action":"run","host":"vps","command":script})).is_ok());
        let temp = tempfile::tempdir().unwrap();
        let snap = shell_env::Snapshot::fixture(temp.path(), &temp.path().join("no-agent"));
        let cmd = command_for(temp.path(), &snap, "vps", script);
        assert_eq!(
            cmd.as_std().get_args().last(),
            Some(std::ffi::OsStr::new(script))
        );
    }

    #[test]
    fn fixed_argv_and_environment_no_local_shell_or_agent_forwarding() {
        let temp = tempfile::tempdir().unwrap();
        let sock = temp.path().join("agent.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock);
        // Some test executors deny socket bind; argument assertions do not
        // depend on a working listening socket.
        let snap = shell_env::Snapshot::fixture(temp.path(), &sock);
        let cmd = command_for(temp.path(), &snap, "vps", "printf '%s' test");
        let c = cmd.as_std();
        assert_eq!(c.get_program(), OsStr::new("/usr/bin/setpriv"));
        let args: Vec<_> = c.get_args().collect();
        assert_eq!(args[..3], ["--no-new-privs", "--", "/usr/bin/ssh"]);
        assert_eq!(args[args.len() - 3..], ["--", "vps", "printf '%s' test"]);
        for option in [
            "BatchMode=yes",
            "StrictHostKeyChecking=yes",
            "ForwardAgent=no",
            "ClearAllForwardings=yes",
            "PermitLocalCommand=no",
            "ControlPath=none",
        ] {
            assert!(args.windows(2).any(|w| w == ["-o", option]), "{option}");
        }
        let env: Vec<_> = c.get_envs().collect();
        assert!(
            env.iter().all(|(k, _)| matches!(
                k.to_str(),
                Some("PATH" | "HOME" | "LANG" | "SSH_AUTH_SOCK")
            ))
        );
        if listener.is_ok() {
            assert!(
                env.iter()
                    .any(|(k, v)| *k == "SSH_AUTH_SOCK" && *v == Some(sock.as_os_str()))
            );
        }
    }
}
