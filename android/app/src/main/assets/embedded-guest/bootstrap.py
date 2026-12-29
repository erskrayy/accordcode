#!/usr/bin/python3
"""Guest-private bootstrap. No host mounts, credentials never in guest argv/logs."""
import json
import os
from pathlib import Path
import re
import select
import socket
import socketserver
import stat
import subprocess
import sys
import threading
import time
import urllib.request
import urllib.error

PORT = "/dev/virtio-ports/accordcode.bootstrap"
RUN = Path("/run/accordcode-embedded")
HOME = Path("/home/accord")
ENGINE = "/usr/local/bin/accordcode"
MAX = 512


def status(fd, value):
    line = (json.dumps({"version": 1, "status": value}, separators=(",", ":")) + "\n").encode()
    os.write(fd, line)


def parse(line):
    if len(line) > MAX:
        raise ValueError("oversize")
    obj = json.loads(line)
    if not isinstance(obj, dict) or set(obj) != {"version", "token", "keyring", "project"} or type(obj["version"]) != int or obj["version"] != 1:
        raise ValueError("invalid protocol")
    for key in ("token", "keyring"):
        if not isinstance(obj[key], str) or not re.fullmatch("[0-9a-f]{64}", obj[key]):
            raise ValueError("invalid secret")
    if not isinstance(obj["project"], str) or not re.fullmatch("[A-Za-z0-9][A-Za-z0-9._-]{0,63}", obj["project"]):
        raise ValueError("invalid project")
    return obj


def handshake():
    # A fresh boot may take minutes; do not emit until the host opens the port.
    while True:
        try:
            fd = os.open(PORT, os.O_RDWR | os.O_NONBLOCK | os.O_CLOEXEC)
        except FileNotFoundError:
            time.sleep(1)
            continue
        try:
            buf = bytearray()
            next_ready = 0
            while True:
                if time.monotonic() >= next_ready:
                    try:
                        status(fd, "ready")
                    except BlockingIOError:
                        pass
                    next_ready = time.monotonic() + 3
                ready, _, _ = select.select([fd], [], [], 1)
                if not ready:
                    continue
                try:
                    data = os.read(fd, MAX + 1)
                except BlockingIOError:
                    continue
                if not data:
                    break
                buf.extend(data)
                if len(buf) > MAX:
                    status(fd, "failed")
                    break
                if b"\n" in buf:
                    line, rest = buf.split(b"\n", 1)
                    if rest:
                        status(fd, "failed")
                        break
                    try:
                        request = parse(line)
                    except (ValueError, TypeError):
                        status(fd, "failed")
                        break
                    status(fd, "accepted")
                    return fd, request
        except OSError:
            pass
        os.close(fd)
        time.sleep(1)


def checked(*args, input=None, env=None):
    return subprocess.run(args, input=input, check=True, stdin=None if input is not None else subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env, timeout=30).stdout


def workspace(project):
    root = HOME / "Projects"
    root.mkdir(mode=0o700, exist_ok=True)
    if root.resolve() != root:
        raise ValueError("invalid workspace root")
    path = root / project
    path.mkdir(mode=0o700, exist_ok=True)
    if path.resolve() != path:
        raise ValueError("invalid workspace")
    return path


def sandbox_check(path):
    checked("/usr/bin/bwrap", "--ro-bind", "/usr", "/usr", "--ro-bind-try", "/bin", "/bin",
            "--ro-bind-try", "/lib", "/lib", "--ro-bind-try", "/lib64", "/lib64",
            "--tmpfs", "/tmp", "--proc", "/proc", "--dev", "/dev", "--bind", str(path), str(path),
            "--unshare-all", "--die-with-parent", "--chdir", str(path), "--",
            "/bin/bash", "-c", "test -w . && test ! -e /etc/passwd")


def activate_keyring(password):
    checked("/usr/bin/gnome-keyring-daemon", "--unlock", "--components=secrets", input=password.encode())
    nonce = os.urandom(16).hex()
    checked("/usr/bin/secret-tool", "store", "--label=AccordCode runtime check", "accordcode_vm_probe", nonce, input=nonce.encode())
    try:
        if checked("/usr/bin/secret-tool", "lookup", "accordcode_vm_probe", nonce).decode().strip() != nonce:
            raise ValueError("secret service unavailable")
    finally:
        checked("/usr/bin/secret-tool", "clear", "accordcode_vm_probe", nonce)


class BridgeHandler(socketserver.BaseRequestHandler):
    def handle(self):
        try:
            with socket.create_connection(("127.0.0.1", 8787), timeout=3) as upstream:
                upstream.settimeout(None)
                self.request.settimeout(None)
                sockets = [self.request, upstream]
                while True:
                    readable, _, _ = select.select(sockets, [], [], 1200)
                    if not readable:
                        return
                    for src in readable:
                        data = src.recv(65536)
                        if not data:
                            return
                        (upstream if src is self.request else self.request).sendall(data)
        except OSError:
            return


class Bridge(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True
    request_queue_size = 16
    gate = threading.BoundedSemaphore(32)

    def process_request(self, request, client_address):
        if not self.gate.acquire(blocking=False):
            self.shutdown_request(request)
            return
        try:
            super().process_request(request, client_address)
        except Exception:
            self.gate.release()
            raise

    def process_request_thread(self, request, client_address):
        try:
            super().process_request_thread(request, client_address)
        finally:
            self.gate.release()


def run_api(req):
    path = workspace(req["project"])
    sandbox_check(path)
    activate_keyring(req["keyring"])
    del req["keyring"]
    token_file = RUN / "api-token"
    fd = os.open(token_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(req["token"] + "\n")
    # QEMU's NAT guest address only; host forwards exclusively its own loopback.
    with Bridge(("10.0.2.15", 8788), BridgeHandler) as bridge:
        threading.Thread(target=bridge.serve_forever, daemon=True).start()
        cmd = [ENGINE, "serve", "--storage", str(HOME / ".local/share/accordcode/connections"),
               "--cwd", str(path), "--host", "127.0.0.1", "--port", "8787", "--token-file", str(token_file),
               "--sandbox", "workspace-write", "--no-network"]
        proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline and proc.poll() is None:
                try:
                    with urllib.request.urlopen(urllib.request.Request("http://127.0.0.1:8787/api/v1/health",
                            headers={"Authorization": "Bearer " + req["token"]}), timeout=2) as resp:
                        if resp.status == 200:
                            # Ensure that a privileged endpoint is not publicly available.
                            try:
                                urllib.request.urlopen("http://127.0.0.1:8787/api/v1/devices/me", timeout=2)
                            except urllib.error.HTTPError as denied:
                                if denied.code != 401:
                                    raise RuntimeError("unexpected authorization response")
                            else:
                                raise RuntimeError("missing API authentication")
                            with urllib.request.urlopen(urllib.request.Request("http://127.0.0.1:8787/api/v1/devices/me",
                                    headers={"Authorization": "Bearer " + req["token"]}), timeout=2) as authenticated:
                                if authenticated.status != 200 or json.load(authenticated).get("role") != "admin":
                                    raise RuntimeError("API authentication failed")
                            print("running", flush=True)
                            break
                except OSError:
                    time.sleep(.2)
            else:
                raise RuntimeError("engine failed")
            del req["token"]
            token_file.unlink(missing_ok=True)
            if proc.wait() != 0:
                raise RuntimeError("engine stopped")
        finally:
            token_file.unlink(missing_ok=True)
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=10)


def main():
    if sys.argv[1:] == ["--session"]:
        try:
            run_api(parse(sys.stdin.buffer.readline(MAX + 1)))
        except Exception:
            print("failed", flush=True)
            return 1
        return 0
    if os.geteuid() == 0 or Path(os.environ.get("XDG_RUNTIME_DIR", "")) != RUN:
        return 1
    fd, request = handshake()
    try:
        child = subprocess.Popen(["/usr/bin/dbus-run-session", "--", "/usr/bin/python3", __file__, "--session"],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        with child.stdin:
            child.stdin.write(json.dumps(request, separators=(",", ":")).encode() + b"\n")
        del request
        result = child.stdout.readline(32)
        status(fd, "running" if result == b"running\n" else "failed")
        return child.wait()
    except Exception:
        try:
            status(fd, "failed")
        except OSError:
            pass
        return 1
    finally:
        os.close(fd)


if __name__ == "__main__":
    sys.exit(main())
