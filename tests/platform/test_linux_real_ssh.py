#!/usr/bin/env python3
"""Exercise Linux Desktop login PATH and real fixture OpenSSH on loopback.

No real SSH files, keys, provider accounts, or network hosts are used. The real
user's home is replaced only inside the throwaway server's mount namespace.
A private Fish installation may be provided with FISH_BIN. If AF_UNIX sockets
are denied by the surrounding executor, test real SSH with a disposable key
mounted in the fixture workspace instead (not an SSH-agent success).
Pass --require-agent on a regular desktop to require actual agent signing.
"""
import argparse
import contextlib
import getpass
import json
import os
import pwd
import re
import select
import shutil
import signal
import socket
import subprocess
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer
from pathlib import Path

from test_refactor_contract import Desktop, Provider, TOKEN, outcomes, output, require

ROOT = Path(__file__).resolve().parents[2]


def run_command(args, **kw):
    return subprocess.run(args, check=True, text=True, capture_output=True, **kw)


def stop(proc):
    if proc is None:
        return
    if proc.poll() is None:
        proc.terminate()
    try:
        proc.wait(timeout=3)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=3)


def allocate_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


@contextlib.contextmanager
def fixture_ssh(root, work, require_agent):
    """A rootless server accepts only the freshly generated fixture key."""
    user = pwd.getpwuid(os.getuid()).pw_name
    sshd = shutil.which("sshd") or "/usr/sbin/sshd"
    require(Path(sshd).is_file(), "OpenSSH server is required")
    host, client = root / "host-key", root / "client-key"
    for p in (host, client):
        run_command(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(p)])
    auth = root / "authorized_keys"
    shutil.copyfile(client.with_suffix(".pub"), auth)
    auth.chmod(0o600)
    port = allocate_port()
    config = root / "sshd-config"
    config.write_text(f"""ListenAddress 127.0.0.1
Port {port}
HostKey {host}
PidFile {root / 'sshd.pid'}
AuthorizedKeysFile {auth}
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
AllowUsers {user}
DisableForwarding yes
PermitTunnel no
PermitTTY yes
LogLevel VERBOSE
""")
    with (root / "sshd.log").open("w+") as log, (root / "ssh-agent.log").open("w+") as agent_log:
        daemon = subprocess.Popen([sshd, "-D", "-e", "-f", str(config)], stdout=log, stderr=log)
        agent = None
        try:
            address = root / "agent.sock"
            agent = subprocess.Popen(["ssh-agent", "-D", "-a", str(address)], stdout=agent_log, stderr=agent_log)
            deadline = time.monotonic() + 3
            while agent.poll() is None and not address.is_socket() and time.monotonic() < deadline:
                time.sleep(.05)
            agent_ok = address.is_socket() and agent.poll() is None
            agent_env = dict(os.environ, SSH_AUTH_SOCK=str(address))
            if agent_ok:
                run_command(["ssh-add", str(client)], env=agent_env)
                require("ED25519" in run_command(["ssh-add", "-l"], env=agent_env).stdout, "Fixture key absent")
            else:
                agent_log.seek(0)
                print("SKIP: real ssh-agent unavailable: " + agent_log.read().strip(), flush=True)
                require(not require_agent, "Real ssh-agent is required")
            time.sleep(.2)
            require(daemon.poll() is None, "Disposable sshd exited")
            alias = "accord-fixture-loopback"
            fixture_home = root / "home"
            ssh_dir = fixture_home / ".ssh"
            ssh_dir.mkdir(mode=0o700)
            known = ssh_dir / "known_hosts"
            public = host.with_suffix(".pub").read_text().split()
            known.write_text(f"{alias} {public[0]} {public[1]}\n")
            known.chmod(0o600)
            if agent_ok:
                identity = "IdentityFile none\n  IdentitiesOnly no"
            else:
                # Explicitly generated fixture key, not the host or user's SSH key.
                work_key = work / "fixture-identity"
                shutil.copyfile(client, work_key)
                work_key.chmod(0o600)
                identity = f"IdentityFile {work_key}\n  IdentitiesOnly yes\n  IdentityAgent none"
            home = pwd.getpwuid(os.getuid()).pw_dir
            ssh_config = ssh_dir / "config"
            ssh_config.write_text(f"""Host {alias}
  HostName 127.0.0.1
  Port {port}
  User {user}
  HostKeyAlias {alias}
  StrictHostKeyChecking yes
  BatchMode yes
  UserKnownHostsFile {home}/.ssh/known_hosts
  GlobalKnownHostsFile /dev/null
  {identity}
""")
            ssh_config.chmod(0o600)
            try:
                yield alias, address if agent_ok else None, log, agent_ok
            except Exception:
                log.seek(0)
                print(log.read())
                raise
        finally:
            stop(agent)
            stop(daemon)


@contextlib.contextmanager
def desktop_server(root, temp_root, work, provider, binary, fish, socket_path, grant, fixture_system_config=False):
    # The actual OpenSSH client consults passwd's home path; replace only in
    # this process's private mount namespace, never touch the real home.
    home = pwd.getpwuid(os.getuid()).pw_dir
    fixture_home = root / "home"
    store = root / ("storage-grant" if grant else "storage-no-grant")
    store.mkdir(mode=0o700)
    conn_file = store / "connections.json"
    conn_file.write_text(json.dumps({
        "version": 1, "connections": [{
            "id": "qa", "name": "Fixture", "base_url": f"http://127.0.0.1:{provider.server_port}/v1",
            "protocol": "open_ai_chat_completions", "auth": {"type": "api_key", "data": "dummy-fixture"},
            "model_ids": ["fixture-linux"]}], "pending_cleanup": [], "selected_connection": "qa",
    }))
    conn_file.chmod(0o600)
    secret = root / "fixture-secret-tool"
    secret.write_text("#!/bin/sh\nprintf '%s' dummy-fixture\n")
    secret.chmod(0o700)
    args = ["/usr/bin/bwrap", "--ro-bind", "/", "/", "--overlay-src", "/usr/bin",
            "--tmp-overlay", "/usr/bin", "--ro-bind", str(secret), "/usr/bin/secret-tool",
            "--bind", str(fixture_home), home, "--bind", str(temp_root), "/tmp",
            "--bind", str(root), str(root), "--dev", "/dev", "--proc", "/proc",
            "--die-with-parent", "--chdir", str(work), "--", str(binary), "serve",
            "--storage", str(store), "--cwd", str(work), "--port", "0",
            "--host", "127.0.0.1", "--token", TOKEN, "--sandbox", "workspace-write", "--desktop-environment"]
    if fixture_system_config:
        # Cloud test images can have distribution SSH config owned by an
        # unmapped uid. Use an empty disposable system config in this
        # fixture namespace; the strict local fixture config still applies.
        system_config = root / "system-ssh-config"
        system_config.write_text("# fixture only\n")
        at = args.index("--")
        args[at:at] = ["--ro-bind", str(system_config), "/etc/ssh/ssh_config"]
    # A package extracted without installation still needs Fish's standard data
    # directory. Only bind the public package data in this isolated fixture.
    fish_data = fish.parent.parent / "share/fish"
    if fish_data.is_dir() and fish_data != Path("/usr/share/fish"):
        at = args.index("--")
        args[at:at] = ["--ro-bind", str(fish_data), "/usr/share/fish"]
    if grant:
        args.append("--host-environment")
    env = dict(HOME=home, USER=getpass.getuser(), LOGNAME=getpass.getuser(),
               SHELL=str(fish), LANG="C.UTF-8", PATH="/usr/bin:/bin",
               XDG_CONFIG_HOME=home + "/.config", NO_PROXY="127.0.0.1,localhost", no_proxy="127.0.0.1,localhost")
    if socket_path:
        env["SSH_AUTH_SOCK"] = str(socket_path)
    with (root / ("server-grant.log" if grant else "server-no-grant.log")).open("w+") as err:
        proc = subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=err, start_new_session=True)
        try:
            require(select.select([proc.stdout], [], [], 12)[0], "Desktop API startup timed out")
            for raw in proc.stdout:
                if raw.startswith(b"ACCORDCODE_SERVER_URL="):
                    base = raw.decode().strip().split("=", 1)[1]
                    break
            else:
                err.seek(0)
                raise RuntimeError("Desktop API startup failed: " + err.read())
            desktop = Desktop(base, provider)
            desktop.api("POST", "/desktop/workspace", {"trust": True})
            yield desktop
        finally:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=3)


def check_result(events, fragment):
    result = outcomes(events)[0]
    require(not result["is_error"] and fragment in output(result), "Unexpected tool result: " + str(result))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--login-shell", choices=("fish", "bash"), default="fish")
    parser.add_argument("--require-agent", action="store_true")
    parser.add_argument("--require-remote-pty", action="store_true")
    args = parser.parse_args()
    shell_name = args.login_shell
    shell_override = "FISH_BIN" if shell_name == "fish" else "BASH_BIN"
    fish = Path(os.environ.get(shell_override, shutil.which(shell_name) or f"/usr/bin/{shell_name}")).resolve()
    require(fish.is_file(), f"{shell_name} is required (or set {shell_override})")
    binary = Path(os.environ.get("ACCORDCODE_BIN", ROOT / "target/debug/accordcode")).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="accord-real-ssh-") as path, tempfile.TemporaryDirectory(prefix="accord-ssh-tmp-") as temp, ThreadingHTTPServer(("127.0.0.1", 0), Provider) as provider:
        root, tmp = Path(path), Path(temp)
        work, home = root / "workspace", root / "home"
        work.mkdir(mode=0o700)
        home.mkdir(mode=0o700)
        bindir = home / ".local/bin"
        bindir.mkdir(parents=True, mode=0o700)
        marker = bindir / "accord-fixture-path"
        marker.write_text("#!/bin/sh\nprintf 'LOGIN_PATH_OK\\n'\n")
        marker.chmod(0o755)
        if shell_name == "fish":
            fish_config = home / ".config/fish"
            fish_config.mkdir(parents=True, mode=0o700)
            (fish_config / "config.fish").write_text('set -gx PATH "$HOME/.local/bin" $PATH\n')
        else:
            (home / ".bash_profile").write_text('export PATH="$HOME/.local/bin:$PATH"\n')
        provider.requests, provider.scripts = [], {}
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        try:
            with fixture_ssh(root, work, args.require_agent) as (alias, socket_path, log, agent_ok):
                with desktop_server(root, tmp, work, provider, binary, fish, socket_path, False) as d:
                    e = d.turn("probe login path without host grant", [("bash", {"command":
                        'accord-fixture-path && test -z "${SSH_AUTH_SOCK:-}" && test ! -e "' +
                        pwd.getpwuid(os.getuid()).pw_dir + '/.ssh/config" && printf "NO_SSH_GRANT_OK\\n"'})])
                    check_result(e, "LOGIN_PATH_OK")
                    check_result(e, "NO_SSH_GRANT_OK")
                    print("PASS: desktop environment recovered real " + shell_name + " PATH; SSH config and socket absent without grant")
                with desktop_server(root, tmp, work, provider, binary, fish, socket_path, True) as d:
                    if agent_ok:
                        e = d.turn("verify agent grant", [("bash", {"command": "test -S \"$SSH_AUTH_SOCK\" && ssh-add -l"})])
                        check_result(e, "ED25519")
                    e = d.turn("connect to fixture SSH", [("bash", {"command":
                        f"ssh {alias} 'printf \"LOOPBACK_SSH_OK\\n\"'"})])
                    check_result(e, "LOOPBACK_SSH_OK")
                    print("PASS: real loopback SSH with verified host key and trusted SSH config (" + ("real ssh-agent" if agent_ok else "disposable key; agent unavailable") + ")")
                    # The grant admits read-only config and a signing socket,
                    # never write access to the user's SSH trust database.
                    config = home / ".ssh/config"
                    original_config = config.read_bytes()
                    config_path = pwd.getpwuid(os.getuid()).pw_dir + "/.ssh/config"
                    e = d.turn("refuse writing SSH config", [("bash", {"command":
                        f'printf fixture >> "{config_path}"'})])
                    require(outcomes(e)[0]["is_error"] and config.read_bytes() == original_config,
                            "Host grant made SSH config writable")
                    known = home / ".ssh/known_hosts"
                    pinned = known.read_bytes()
                    wrong = (root / "client-key.pub").read_text().split()
                    known.write_text(f"{alias} {wrong[0]} {wrong[1]}\n")
                    try:
                        e = d.turn("reject wrong SSH host key", [("bash", {"command":
                            f"ssh {alias} 'printf SHOULD_NOT_RUN'"})])
                        require(outcomes(e)[0]["is_error"] and "SHOULD_NOT_RUN" not in output(outcomes(e)[0]),
                                "SSH accepted a wrong host key")
                    finally:
                        known.write_bytes(pinned)
                    print("PASS: SSH config remained read-only and wrong host key was rejected")
                    def start_terminal(label, command):
                        events = d.turn(label, [("bash", {"command": command,
                            "interactive": True, "timeout_ms": 15000})])
                        result = outcomes(events)[0]
                        require(not result["is_error"], result)
                        match = re.search(r"job_id\s*[=:]\s*(\d+)", output(result))
                        require(match is not None, "No terminal job ID")
                        return int(match.group(1))
                    def read_terminal(job, label):
                        return outcomes(d.turn(label, [("bash", {"job_id": job, "action": "read"})]))[0]
                    def finish_terminal(job, label):
                        return d.turn(label, [("bash", {"job_id": job, "action": "write", "text": "hello-fixture\n"}),
                              ("bash", {"job_id": job, "action": "wait"})])
                    # Rootless sshd may refuse PTY login accounting. Only that
                    # explicit server-side failure permits the no-remote-TTY fallback.
                    remote_body = 'printf "SSH_PTY_READY\\n"; read -r answer; printf "SSH_TYPED=%s\\n" "$answer"'
                    job = start_terminal("start real remote PTY", f"ssh -tt {alias} 'test -t 0 || exit 4; {remote_body}'")
                    time.sleep(.35)
                    read = read_terminal(job, "read remote prompt")
                    require(not read["is_error"], read)
                    e = finish_terminal(job, "send remote input and collect exit")
                    if all(not r["is_error"] for r in outcomes(e)) and "SSH_TYPED=hello-fixture" in str(e):
                        print("PASS: loopback SSH allocated genuine remote TTY, received cross-turn typed input and exited")
                    else:
                        log.seek(0)
                        server_log = log.read()
                        require("Attempt to write login records by non-root user" in server_log, "Unexpected remote PTY failure: " + str(e))
                        require(not args.require_remote_pty, "Remote PTY is required; rootless sshd login accounting blocked it")
                        print("SKIP: rootless sshd refused remote PTY login accounting. Testing local PTY to remote SSH stdin.")
                        job = start_terminal("start local PTY to remote stdin", f"test -t 0 && ssh -T {alias} '{remote_body}'")
                        deadline = time.monotonic() + 4
                        while True:
                            read = read_terminal(job, "read remote stdin prompt " + str(time.monotonic()))
                            require(not read["is_error"], read)
                            if "SSH_PTY_READY" in output(read):
                                break
                            require(time.monotonic() < deadline, "Remote stdin prompt timed out")
                            time.sleep(.1)
                        e = finish_terminal(job, "send remote stdin input and collect exit")
                        require(all(not r["is_error"] for r in outcomes(e)) and "SSH_TYPED=hello-fixture" in str(e), "Remote SSH stdin failure: " + str(e))
                        print("PASS: real SSH stdin/output across authorized local PTY turns (remote tty not allocated)")
                    job = start_terminal("scoped local PTY for cancellation",
                        "test -t 0 && printf 'LOCAL_WAITING\\n'; sh -c 'sleep 3; printf late > after-interactive-cancel.txt' & wait")
                    outsider = Desktop(d.base, provider)
                    e = outsider.turn("cannot read another chat's terminal", [("bash", {"job_id":job, "action":"read"})])
                    require(outcomes(e)[0]["is_error"] and "LOCAL_WAITING" not in output(outcomes(e)[0]), "Cross-chat terminal access was not denied")
                    e = d.turn("cancel scoped PTY", [("bash", {"job_id":job, "action":"cancel"})])
                    require(outcomes(e)[0]["is_error"] and "cancelled" in output(outcomes(e)[0]).lower(), "Interactive cancel did not report killed command")
                    time.sleep(3.1)
                    require(not (work / "after-interactive-cancel.txt").exists(), "Interactive descendant survived cancellation")
                    print("PASS: cross-chat terminal access denied; scoped interactive cancellation stopped child write")
                log.seek(0)
                require("Accepted publickey" in log.read(), "sshd did not confirm public-key authentication")
        finally:
            provider.shutdown()


if __name__ == "__main__":
    main()
