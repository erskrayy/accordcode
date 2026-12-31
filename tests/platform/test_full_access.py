#!/usr/bin/env python3
"""Local owner full-access acceptance. Mock provider, fixture files and loopback SSH only.

Run with ACCORDCODE_BIN pointing at a built CLI. No real SSH config, remote host,
private key, provider credential or system path is accessed/modified.
"""
import importlib.util
import json
import os
from pathlib import Path
import pwd
import select
import shlex
import shutil
import signal
import socket
import subprocess
import tempfile
import threading
from http.server import ThreadingHTTPServer
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from test_refactor_contract import Desktop, Provider, TOKEN, outcomes, output, require

ROOT = Path(__file__).resolve().parents[2]


def bootstrap_protocol():
    spec = importlib.util.spec_from_file_location("bootstrap_fixture", ROOT / "android/app/src/main/assets/embedded-guest/bootstrap.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    req = {"version": 1, "token": "0" * 64, "keyring": "1" * 64, "project": "fixture"}
    assert not module.parse(json.dumps(req).encode()).get("full_access", False)
    for val in (False, True):
        assert module.parse(json.dumps({**req, "full_access": val}).encode())["full_access"] is val
    for val in (0, 1, "true", None, [], {}):
        try:
            module.parse(json.dumps({**req, "full_access": val}).encode())
        except ValueError:
            pass
        else:
            raise AssertionError("invalid grant accepted")
    print("PASS: guest full_access bool strict and backwards compatible")


def launch(root, provider, binary, full):
    work, home, store = (root / name for name in ("work", "home", "store"))
    for p in (work, home, store):
        p.mkdir(mode=0o700, exist_ok=True)
    conn = {"version": 1, "connections": [{"id": "qa", "name": "Fixture",
             "base_url": f"http://127.0.0.1:{provider.server_port}/v1",
             "protocol": "open_ai_chat_completions", "auth": {"type": "api_key", "data": "fixture"},
             "model_ids": ["fixture-linux"]}], "pending_cleanup": [], "selected_connection": "qa"}
    (store / "connections.json").write_text(json.dumps(conn))
    (store / "connections.json").chmod(0o600)
    fake = root / "secret-tool"
    fake.write_text("#!/bin/sh\nprintf '%s' fixture-key\n")
    fake.chmod(0o700)
    passwd_home = pwd.getpwuid(os.getuid()).pw_dir
    args = ["/usr/bin/bwrap", "--ro-bind", "/", "/", "--bind", str(root), str(root),
            "--bind", str(home), passwd_home, "--overlay-src", "/usr/bin", "--tmp-overlay", "/usr/bin",
            "--ro-bind", str(fake), "/usr/bin/secret-tool", "--proc", "/proc", "--dev", "/dev",
            "--die-with-parent", "--chdir", str(work), "--", str(binary), "serve",
            "--storage", str(store), "--cwd", str(work), "--port", "0", "--token", TOKEN]
    args += ["--full-access"] if full else ["--sandbox", "workspace-write", "--no-network"]
    env = {"HOME": passwd_home, "PATH": "/usr/bin:/bin", "SHELL": "/bin/bash",
           "LANG": "C.UTF-8", "NO_PROXY": "127.0.0.1,localhost"}
    log = (root / ("full.log" if full else "safe.log")).open("w+")
    proc = subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=log, text=True, start_new_session=True)
    require(select.select([proc.stdout], [], [], 15)[0], "server startup timed out")
    for line in proc.stdout:
        if line.startswith("ACCORDCODE_SERVER_URL="):
            return proc, log, line.strip().split("=", 1)[1]
    log.seek(0)
    raise RuntimeError(log.read())


def stop(proc, log):
    if proc.poll() is None:
        os.killpg(proc.pid, signal.SIGTERM)
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        os.killpg(proc.pid, signal.SIGKILL)
        proc.wait()
    log.close()


def expect_status(base, path, token, status, *, method="GET", body=None):
    req = Request(base + "/api/v1" + path, method=method,
                  data=None if body is None else json.dumps(body).encode(),
                  headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"})
    try:
        with urlopen(req, timeout=5) as r:
            code = r.status
    except HTTPError as e:
        code = e.code
    require(code == status, f"{path}: {code} != {status}")


def call_checks(d, root):
    # Routine project reads and exact non-destructive edits do not prompt.
    fixture = root / "work" / "routine.txt"
    fixture.write_text("ROUTINE_OK")
    for cmd in ("pwd", "ls -la", "cat routine.txt"):
        e = d.turn("routine " + cmd, [("bash", {"command":cmd, "tty":False})], confirm="deny")
        require(not outcomes(e)[0]["is_error"] and not any(v["type"]=="permission_request" for v in e), "routine command unexpectedly asked/failed")
    e = d.turn("routine create", [("write_file", {"path":"new.txt","content":"new"})], confirm="deny")
    require((root/"work"/"new.txt").read_text()=="new" and not any(v["type"]=="permission_request" for v in e), "local write not auto")
    e = d.turn("compound destructive", [("bash", {"command":"ls; rm routine.txt","tty":False})], confirm="deny")
    require(fixture.exists() and outcomes(e)[0]["is_error"] and any(v["type"]=="permission_request" for v in e), "compound shell escaped approval")
    print("PASS: routine local inspections/edits without prompt, mixed destructive shell blocked")
    path = root / "outside.txt"
    denied = d.turn("deny full write", [("write_file", {"path": str(path), "content": "fixture"})], confirm="deny")
    require(outcomes(denied)[0]["is_error"] and not path.exists(), "deny not enforced")
    allowed = d.turn("allow full write", [("write_file", {"path": str(path), "content": "fixture"})])
    require(path.read_text() == "fixture" and not outcomes(allowed)[0]["is_error"], "outside write failed")
    require(any(e.get("one_time") is True for e in allowed if e["type"] == "permission_request"), "missing one-time permission")
    # Even Auto/Confirm uses per-action approval for shell, including rm.
    cmd = "rm -- " + shlex.quote(str(path))
    denied = d.turn("deny full rm", [("bash", {"command": cmd, "tty": False})], mode="auto", confirm="deny")
    require(path.exists() and outcomes(denied)[0]["is_error"], "rm bypassed confirmation")
    ok = d.turn("allow full rm", [("bash", {"command": cmd, "tty": False})])
    require(not path.exists() and not outcomes(ok)[0]["is_error"], "approved rm failed")
    e = d.turn("kernel privilege probe", [("bash", {"command": "grep NoNewPrivs /proc/self/status; id -u; test ! -S /run/docker.sock", "tty": False})])
    require("NoNewPrivs:" in output(outcomes(e)[0]) and not outcomes(e)[0]["is_error"], "NNP missing")
    for i, cmd in enumerate(("sudo -n true", "/usr/bin/doas true", "bash -c 'su root'", "pkexec true")):
        e = d.turn(f"prohibited command {i}", [("bash", {"command": cmd, "tty": False})])
        require(outcomes(e)[0]["is_error"] and not any(v["type"] == "permission_request" for v in e), "escalation prompt/launch")
    e = d.turn("full plan isolated", [("bash", {"command": "id", "tty": False})], mode="plan")
    require(outcomes(e)[0]["is_error"], "plan had shell")
    tools = {t["function"]["name"] for t in d.provider.requests[-1]["tools"]}
    require(not tools.intersection({"bash", "web_fetch", "web_search", "write_file"}), "plan tools escalated")
    print("PASS: full file access, mandatory deny/allow, rm, NNP, sudo/doas/su/pkexec and plan")


def ssh_fixture(d, root):
    sshd = shutil.which("sshd") or "/usr/sbin/sshd"
    require(Path(sshd).is_file(), "loopback sshd required")
    host, key, wrong = [root / name for name in ("host_key", "fixture_key", "wrong_key")]
    for p in (host, key, wrong):
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(p)], check=True)
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    user = pwd.getpwuid(os.getuid()).pw_name
    config = root / "sshd_config"
    config.write_text(f"""ListenAddress 127.0.0.1
Port {port}
HostKey {host}
PidFile {root / 'sshd.pid'}
AuthorizedKeysFile {key}.pub
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
AllowUsers {user}
DisableForwarding yes
PermitTTY no
""")
    known = root / "known_hosts"
    known.write_text(f"[127.0.0.1]:{port} " + host.with_suffix(".pub").read_text())
    cmd = ["ssh", "-T", "-F", "/dev/null", "-o", "BatchMode=yes", "-o", "IdentitiesOnly=yes",
           "-o", "IdentityAgent=none", "-o", "StrictHostKeyChecking=yes", "-o", "GlobalKnownHostsFile=/dev/null",
           "-o", f"UserKnownHostsFile={known}", "-i", str(key), "-p", str(port), f"{user}@127.0.0.1", "printf FULL_SSH_OK"]
    with (root / "sshd.log").open("w+") as log:
        proc = subprocess.Popen([sshd, "-D", "-e", "-f", str(config)], stdout=log, stderr=log)
        try:
            import time
            time.sleep(.3)
            require(proc.poll() is None, "fixture sshd failed")
            request = [("bash", {"command": shlex.join(cmd), "tty": False})]
            e = d.turn("ssh approved", request)
            require(not outcomes(e)[0]["is_error"] and "FULL_SSH_OK" in output(outcomes(e)[0]), "SSH failed")
            known.write_text(f"[127.0.0.1]:{port} " + wrong.with_suffix(".pub").read_text())
            e = d.turn("wrong SSH key", request)
            require(outcomes(e)[0]["is_error"] and "FULL_SSH_OK" not in output(outcomes(e)[0]), "host key verification bypassed")
            print("PASS: real loopback OpenSSH with verified pinned host key and rejection of mismatch")
        finally:
            proc.terminate()
            proc.wait(timeout=5)


def main():
    bootstrap_protocol()
    binary = Path(os.environ.get("ACCORDCODE_BIN", ROOT / "target/debug/accordcode")).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="accord-full-qa-") as name, ThreadingHTTPServer(("127.0.0.1", 0), Provider) as provider:
        root = Path(name)
        provider.requests, provider.scripts = [], {}
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        proc, log, base = launch(root, provider, binary, True)
        try:
            d = Desktop(base, provider)
            require(d.api("GET", "/desktop/workspace")["full_access"] is True, "full access not advertised")
            expect_status(base, "/devices/pairing", TOKEN, 403, method="POST", body={})
            expect_status(base, "/sessions", "not-owner-token", 401)
            call_checks(d, root)
            ssh_fixture(d, root)
            full_session = d.session
        finally:
            stop(proc, log)
        proc, log, base = launch(root, provider, binary, False)
        try:
            d = Desktop(base, provider)
            require(d.api("GET", "/desktop/workspace")["full_access"] is False, "default scope escalated")
            expect_status(base, "/sessions/" + full_session, TOKEN, 404)
            print("PASS: restricted restart cannot access full-access history")
        finally:
            stop(proc, log)


if __name__ == "__main__":
    main()
