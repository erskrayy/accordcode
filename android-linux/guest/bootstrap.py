#!/usr/bin/python3
"""Guest-private bootstrap. Supports durable local fast boot; credentials never in argv/logs."""
import hashlib
import errno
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
import tempfile
import threading
import time
import urllib.request
import urllib.error

PORT = "/dev/virtio-ports/accordcode.bootstrap"
RUN = Path("/run/accordcode-embedded")
HOME = Path("/home/accord")
ENGINE = "/usr/local/bin/accordcode"
UPGRADE_TARGET_VERSION = "0.0.1"
MAX = 512
UPGRADE_FLAG = Path("/usr/local/lib/accordcode-embedded/.upgrade-pending")
UPGRADE_RECEIPT = RUN / "upgrade-ready"
UPGRADE_ACK = RUN / "upgrade-committed"


PHASES = {"configuring-engine", "starting-keyring", "starting-engine", "engine-upgrade-ready"}
FAILURE_PHASE = {"sandbox": "configuring-engine", "keyring": "starting-keyring",
                 "engine": "starting-engine", "protocol": "starting-engine", "upgrade": "starting-engine"}


class StartupFailure(Exception):
    def __init__(self, code):
        self.code = code


def status(fd, value, *, phase=None, code=None, engine_sha256=None, bootstrap_sha256=None):
    message = {"version": 1, "status": value}
    if phase is not None:
        if phase not in PHASES:
            raise ValueError("invalid progress")
        message["phase"] = phase
    if code is not None:
        if code not in FAILURE_PHASE:
            raise ValueError("invalid failure code")
        message["code"] = code
    if engine_sha256 is not None:
        if phase != "engine-upgrade-ready" or not re.fullmatch("[0-9a-f]{64}", engine_sha256):
            raise ValueError("invalid engine hash")
        message["engine_sha256"] = engine_sha256
    if bootstrap_sha256 is not None:
        if phase != "engine-upgrade-ready" or not re.fullmatch("[0-9a-f]{64}", bootstrap_sha256):
            raise ValueError("invalid bootstrap hash")
        message["bootstrap_sha256"] = bootstrap_sha256
    line = (json.dumps(message, separators=(",", ":")) + "\n").encode()
    # Bounded write on a non-blocking virtio port; never leave an incomplete
    # message merely because the host briefly filled its socket buffer.
    deadline = time.monotonic() + 2
    while line:
        try:
            written = os.write(fd, line)
            if written <= 0:
                raise OSError("bootstrap disconnected")
            line = line[written:]
        except BlockingIOError:
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([], [fd], [], remaining)[1]:
                raise BlockingIOError("bootstrap backpressure")


def parse(line):
    if len(line) > MAX:
        raise ValueError("oversize")
    obj = json.loads(line)
    required = {"version", "token", "keyring", "project"}
    if not isinstance(obj, dict) or set(obj) not in (required, required | {"full_access"}) or type(obj["version"]) != int or obj["version"] != 1:
        raise ValueError("invalid protocol")
    for key in ("token", "keyring"):
        if not isinstance(obj[key], str) or not re.fullmatch("[0-9a-f]{64}", obj[key]):
            raise ValueError("invalid secret")
    if not isinstance(obj["project"], str) or not re.fullmatch("[A-Za-z0-9][A-Za-z0-9._-]{0,63}", obj["project"]):
        raise ValueError("invalid project")
    if "full_access" in obj and type(obj["full_access"]) is not bool:
        raise ValueError("invalid full access choice")
    return obj


def handshake(engine_hash, upgrading=False):
    # The named virtio port appears via udev and may briefly be busy while the
    # root worker's progress writer closes it. Retry only expected transient
    # open errors; do not hide permanent OS errors behind an infinite loop.
    bootstrap_hash = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
    opened_deadline = time.monotonic() + 120
    while True:
        try:
            fd = os.open(PORT, os.O_RDWR | os.O_NONBLOCK | os.O_CLOEXEC)
            opened_deadline = time.monotonic() + 120
        except OSError as exc:
            if exc.errno not in (errno.ENOENT, errno.ENODEV, errno.EBUSY, errno.EACCES, errno.EIO, errno.ENXIO) or time.monotonic() >= opened_deadline:
                raise StartupFailure("protocol") from None
            time.sleep(1)
            continue
        try:
            buf = bytearray()
            next_ready = 0
            while True:
                if time.monotonic() >= next_ready:
                    try:
                        status(fd, "progress", phase="engine-upgrade-ready", engine_sha256=engine_hash, bootstrap_sha256=bootstrap_hash)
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
                    if upgrading:
                        os.close(fd)
                        raise StartupFailure("upgrade")
                    status(fd, "failed", code="protocol")
                    break
                if b"\n" in buf:
                    line, rest = buf.split(b"\n", 1)
                    if rest:
                        if upgrading:
                            os.close(fd)
                            raise StartupFailure("upgrade")
                        status(fd, "failed", code="protocol")
                        break
                    try:
                        request = parse(line)
                    except (ValueError, TypeError):
                        if upgrading:
                            os.close(fd)
                            raise StartupFailure("upgrade")
                        status(fd, "failed", code="protocol")
                        break
                    status(fd, "accepted")
                    return fd, request
        except OSError:
            pass
        os.close(fd)
        time.sleep(1)


def checked(*args, input=None, env=None):
    return subprocess.run(args, input=input, check=True, stdin=None if input is not None else subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env, timeout=120).stdout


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


def installed_engine_hash():
    with open(ENGINE, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def expected_upgrade_hash():
    value = os.environ.get("ACCORDCODE_UPGRADE_HASH")
    if value is not None and not re.fullmatch("[0-9a-f]{64}", value):
        raise StartupFailure("upgrade")
    return value


def wait_for_upgrade_worker():
    expected = expected_upgrade_hash()
    # After a crash between root file swaps and marker commit, the enabled
    # runtime can start before cloud-final. Never announce ready for a pending
    # transaction without the root worker's transient expected-hash setting.
    deadline = time.monotonic() + 900
    while UPGRADE_FLAG.exists() and expected is None:
        if time.monotonic() >= deadline:
            raise StartupFailure("upgrade")
        time.sleep(1)
    actual = installed_engine_hash()
    if expected is not None and actual != expected:
        raise StartupFailure("upgrade")
    return actual


def commit_upgrade_after_health():
    expected = expected_upgrade_hash()
    if expected is None:
        return
    if installed_engine_hash() != expected:
        raise StartupFailure("upgrade")
    # The unprivileged bootstrap reports only a public binary digest after its
    # real sandbox/keyring/authenticated API checks. The root worker verifies
    # and commits the durable marker before acknowledging.
    fd, temporary = tempfile.mkstemp(prefix=".upgrade-ready-", dir=RUN)
    try:
        with os.fdopen(fd, "w") as f:
            f.write(expected + "\n")
            f.flush()
        os.replace(temporary, UPGRADE_RECEIPT)
    finally:
        Path(temporary).unlink(missing_ok=True)
    deadline = time.monotonic() + 180
    while time.monotonic() < deadline:
        try:
            fd = os.open(UPGRADE_ACK, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
        except FileNotFoundError:
            time.sleep(.25)
            continue
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode) or info.st_uid != 0 or info.st_size != 65:
                raise StartupFailure("upgrade")
            if os.read(fd, 66) != (expected + "\n").encode("ascii"):
                raise StartupFailure("upgrade")
            return
        finally:
            os.close(fd)
    raise StartupFailure("upgrade")


def wait_bridge():
    # Never bind wildcard or another interface. Wait for the expected slirp
    # address only; a conflicting port/permission error is not retryable.
    deadline = time.monotonic() + 120
    while True:
        try:
            return Bridge(("10.0.2.15", 8788), BridgeHandler)
        except OSError as exc:
            if exc.errno != errno.EADDRNOTAVAIL or time.monotonic() >= deadline:
                raise StartupFailure("engine") from None
            time.sleep(1)


def run_api(req):
    print("progress:configuring-engine", flush=True)
    try:
        path = workspace(req["project"])
        sandbox_check(path)
    except Exception:
        raise StartupFailure("sandbox") from None
    print("progress:starting-keyring", flush=True)
    try:
        activate_keyring(req["keyring"])
    except Exception:
        raise StartupFailure("keyring") from None
    del req["keyring"]
    print("progress:starting-engine", flush=True)
    # QEMU's NAT guest address only; host forwards exclusively its own loopback.
    # Do not create a token file until the expected private address is ready.
    with wait_bridge() as bridge:
        token_file = RUN / "api-token"
        fd = os.open(token_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "w") as f:
            f.write(req["token"] + "\n")
        threading.Thread(target=bridge.serve_forever, daemon=True).start()
        # Android's native chat owns provider inference. The guest keeps its
        # original storage and workspace but exposes only the execution broker.
        # Workspace trust remains an explicit owner action, never a boot grant.
        cmd = [ENGINE, "serve", "--execution-only", "--storage", str(HOME / ".local/share/accordcode/connections"),
               "--cwd", str(path), "--host", "127.0.0.1", "--port", "8787", "--token-file", str(token_file),
               ]
        # Execution-only never exposes the previous full-access runner,
        # even if an older APK saved that opt-in. Keep the saved preference
        # untouched, but the broker is restricted to this workspace.
        # Ordinary broker shell operations independently enforce no-network.
        # Only owner-configured, explicitly approved MCP servers may use
        # their existing network-aware transport; no model inference route.
        cmd += ["--sandbox", "workspace-write"]
        proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 180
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
                            with urllib.request.urlopen(urllib.request.Request("http://127.0.0.1:8787/api/v1/execution/capabilities",
                                    headers={"Authorization": "Bearer " + req["token"]}), timeout=3) as capabilities:
                                available = json.load(capabilities)
                                if capabilities.status != 200 or available.get("workspace") != str(path) or not isinstance(available.get("available"), bool):
                                    raise RuntimeError("Execution broker readiness check failed")
                            if expected_upgrade_hash() is not None:
                                with urllib.request.urlopen(urllib.request.Request("http://127.0.0.1:8787/api/v1/version",
                                        headers={"Authorization": "Bearer " + req["token"]}), timeout=3) as version:
                                    if version.status != 200 or json.load(version).get("version") != UPGRADE_TARGET_VERSION:
                                        raise StartupFailure("upgrade")
                            commit_upgrade_after_health()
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
            req = parse(sys.stdin.buffer.readline(MAX + 1))
        except Exception:
            print("failed:protocol", flush=True)
            return 1
        try:
            run_api(req)
        except StartupFailure as error:
            print("failed:" + error.code, flush=True)
            return 1
        except Exception:
            print("failed:engine", flush=True)
            return 1
        return 0
    if os.geteuid() == 0 or Path(os.environ.get("XDG_RUNTIME_DIR", "")) != RUN:
        return 1
    upgrading = "ACCORDCODE_UPGRADE_HASH" in os.environ
    try:
        engine_hash = wait_for_upgrade_worker()
    except Exception:
        # During migration only the root worker emits a terminal failure,
        # after its rollback is durable. A failing new bootstrap must first
        # exit so systemd reports it inactive to that worker.
        if not upgrading:
            try:
                fail_fd = os.open(PORT, os.O_RDWR | os.O_NONBLOCK | os.O_CLOEXEC)
                try:
                    status(fail_fd, "failed", phase="starting-engine", code="upgrade")
                finally:
                    os.close(fail_fd)
            except OSError:
                pass
        return 1
    try:
        fd, request = handshake(engine_hash, upgrading)
    except StartupFailure:
        return 1
    child = None
    try:
        child = subprocess.Popen(["/usr/bin/dbus-run-session", "--", "/usr/bin/python3", __file__, "--session"],
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        with child.stdin:
            child.stdin.write(json.dumps(request, separators=(",", ":")).encode() + b"\n")
        del request
        # Child stdout is a private pipe of fixed status tokens only. Never
        # reflect unexpected output, exception text, provider logs or secrets.
        for _ in range(8):
            result = child.stdout.readline(64)
            if result == b"running\n":
                status(fd, "running")
                return child.wait()
            if result.startswith(b"progress:") and result.endswith(b"\n"):
                phase = result[9:-1].decode("ascii", errors="ignore")
                if phase in PHASES and result == ("progress:" + phase + "\n").encode():
                    try:
                        status(fd, "progress", phase=phase)
                    except BlockingIOError:
                        pass
                    continue
            if result.startswith(b"failed:") and result.endswith(b"\n"):
                code = result[7:-1].decode("ascii", errors="ignore")
                if code in FAILURE_PHASE and result == ("failed:" + code + "\n").encode():
                    if not upgrading:
                        status(fd, "failed", phase=FAILURE_PHASE[code], code=code)
                    return child.wait()
            break
        if not upgrading:
            status(fd, "failed", phase="starting-engine", code="engine")
        return 1
    except Exception:
        if not upgrading:
            try:
                status(fd, "failed", phase="starting-engine", code="engine")
            except OSError:
                pass
        return 1
    finally:
        os.close(fd)
        if child is not None and child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=10)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()


if __name__ == "__main__":
    sys.exit(main())
