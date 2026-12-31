"""Private subprocess boundary for the GTK host; never expose it to WebKit."""
import json
from http.client import HTTPConnection
from urllib.parse import parse_qsl, urlencode, urlsplit
import os
from pathlib import Path
import queue
import re
import selectors
import shutil
import subprocess
import threading
import time

CLIENTS = {
    "codex": ("Codex CLI", "codex login --device-auth"),
    "claude": ("Claude Code", "claude auth login"),
    "opencode": ("OpenCode", "opencode auth login"),
}
# Fixed executable names and arguments, never a shell or web-supplied command.
LOGIN = {"codex": ["login", "--device-auth"], "claude": ["auth", "login"],
         "opencode": ["auth", "login"]}

def native_login_env(client, trusted):
    """Match the native adapter's account identity without inheriting keys.

    GUI terminal/display variables are needed only to start the vendor's own
    interactive login terminal. Never pass API tokens, provider endpoints,
    tracing toggles, loader overrides, or another client's config directory.
    """
    names = {
        "HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "LC_CTYPE", "TMPDIR",
        "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS", "DISPLAY",
        "WAYLAND_DISPLAY", "XAUTHORITY", "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_TYPE", "TERM", "COLORTERM",
    }
    env = {key: value for key, value in os.environ.items() if key in names}
    env["PATH"] = trusted
    config = {"codex": "CODEX_HOME", "claude": "CLAUDE_CONFIG_DIR",
              "opencode": "OPENCODE_CONFIG_DIR"}[client]
    if config in os.environ:
        if not Path(os.environ[config]).is_absolute():
            raise ValueError("Client configuration path must be absolute")
        env[config] = os.environ[config]
    return env


def launch_login(client, project):
    if client not in LOGIN:
        raise ValueError("Unknown client")
    project = Path(project).resolve()
    home = Path.home().resolve()
    trusted_dirs = []
    for raw in os.get_exec_path():
        path = Path(raw)
        if path.is_absolute():
            try:
                if path.is_dir() and not path.resolve(strict=True).is_relative_to(project):
                    trusted_dirs.append(str(path))
            except (OSError, RuntimeError):
                continue
    trusted = os.pathsep.join(trusted_dirs)

    def resolve(name):
        # Do not let a project-local symlink hide a later safe executable.
        for directory in trusted_dirs:
            found = shutil.which(name, path=directory)
            if found:
                try:
                    if not Path(found).resolve(strict=True).is_relative_to(project):
                        return found
                except (OSError, RuntimeError):
                    continue
        return None

    executable = resolve(client)
    if not executable:
        raise OSError("Client not installed")
    env = native_login_env(client, trusted)
    # Prefer the desktop's configured terminal. Keep vendor credentials in its
    # own interactive process; never capture the output or import token files.
    for terminal, flags in (("xdg-terminal-exec", []), ("kitty", []),
            ("foot", []), ("alacritty", ["-e"]), ("gnome-terminal", ["--"]),
            ("konsole", ["-e"]), ("xterm", ["-e"])):
        program = resolve(terminal)
        if program:
            try:
                return subprocess.Popen([program, *flags, executable, *LOGIN[client]],
                             cwd=home, env=env, stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                             start_new_session=True)
            except OSError:
                # A stale terminal entry must not hide a working fallback.
                continue
    raise OSError("No supported terminal found")


def pending_oauth_id(value):
    return isinstance(value, str) and bool(re.fullmatch(r"[a-f0-9]{64}", value))


def parse_openrouter_begin(data):
    """Validate all fields and construct (rather than forward) the browser URL."""
    if not isinstance(data, dict) or set(data) != {"id", "url", "expires_in"}:
        raise ValueError("Invalid OAuth start")
    ident, raw, expires = data["id"], data["url"], data["expires_in"]
    if (not pending_oauth_id(ident) or type(expires) is not int or not 1 <= expires <= 600
            or not isinstance(raw, str) or not 1 <= len(raw) <= 1024
            or not raw.isascii() or any(ord(char) < 33 or ord(char) == 127 for char in raw)):
        raise ValueError("Invalid OAuth start")
    url = urlsplit(raw)
    if (url.scheme, url.netloc, url.path, url.fragment) != ("https", "openrouter.ai", "/auth", ""):
        raise ValueError("Unexpected authorization origin")
    pairs = parse_qsl(url.query, strict_parsing=True, keep_blank_values=True, max_num_fields=3)
    query = dict(pairs)
    if (len(pairs) != 3 or set(query) != {"code_challenge", "code_challenge_method", "key_label"}
            or query["code_challenge_method"] != "S256" or query["key_label"] != "AccordCode"
            or not re.fullmatch(r"[A-Za-z0-9_-]{43}", query["code_challenge"])):
        raise ValueError("Invalid authorization parameters")
    safe_url = "https://openrouter.ai/auth?" + urlencode({
        "code_challenge": query["code_challenge"],
        "code_challenge_method": "S256", "key_label": "AccordCode",
    })
    return ident, safe_url, expires


def valid_oauth_code(value):
    return (isinstance(value, str) and 1 <= len(value) <= 4096
            and all(33 <= ord(char) <= 126 for char in value) and "://" not in value)


def openrouter_request(origin, token, action, payload):
    """Fixed local admin RPC; no redirect, no external URL, no secret logs."""
    match = re.fullmatch(r"http://127\.0\.0\.1:([0-9]{1,5})", origin)
    if not match or not 1 <= int(match[1]) <= 65535 or action not in {"begin", "finish", "cancel"}:
        raise ValueError("Invalid OAuth destination")
    if not isinstance(token, str) or not re.fullmatch(r"[A-Fa-f0-9]{32,128}", token):
        raise ValueError("Invalid local token")
    if not isinstance(payload, dict) or set(payload) != {
        "begin": {"name", "model_ids"}, "finish": {"id", "code"}, "cancel": {"id"},
    }[action]:
        raise ValueError("Invalid OAuth form")
    if action != "begin" and not pending_oauth_id(payload["id"]):
        raise ValueError("Invalid pending authorization")
    if action == "finish" and not valid_oauth_code(payload["code"]):
        raise ValueError("Enter the one-time authorization code, not a URL")
    # Keep request/body, token and reply in this stack. Never send provider
    # errors to the web origin or include them in logs.
    client = HTTPConnection("127.0.0.1", int(match[1]), timeout=35)
    try:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        if len(body) > 16 * 1024:
            raise ValueError("OAuth form is too large")
        client.request("POST", "/api/v1/desktop/oauth/openrouter/" + action, body=body,
                       headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"})
        response = client.getresponse()
        data = response.read(65537)
        if response.status != (201 if action == "finish" else 200) or len(data) > 65536:
            raise ValueError("OAuth request failed")
        result = json.loads(data)
        if not isinstance(result, dict):
            raise ValueError("Invalid OAuth response")
        if action == "finish" and (
                set(result) != {"id", "name", "cleanup_pending"}
                or not isinstance(result["id"], str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,128}", result["id"])
                or not isinstance(result["name"], str) or not isinstance(result["cleanup_pending"], bool)):
            raise ValueError("Invalid OAuth completion")
        return result
    finally:
        client.close()

TERMINAL = {"finished", "cancelled", "error"}
LIMIT = 4 * 1024 * 1024


def stop_process(proc):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=3)


def read_bootstrap(pipe, timeout=8):
    """Read two precise, bounded startup frames under a single deadline."""
    deadline = time.monotonic() + timeout
    data = bytearray()
    with selectors.DefaultSelector() as selector:
        selector.register(pipe, selectors.EVENT_READ)
        while data.count(b"\n") < 2 and len(data) < 2048:
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not selector.select(remaining):
                raise OSError("Server startup timed out")
            part = os.read(pipe.fileno(), 2048 - len(data))
            if not part:
                break
            data.extend(part)
    match = re.fullmatch(rb"ACCORDCODE_SERVER_URL=(http://127\.0\.0\.1:([0-9]{1,5}))\n"
                         rb"ACCORDCODE_SERVER_TOKEN=([0-9a-fA-F]{32,128})\n", data)
    if not match or not 0 < int(match[2]) <= 65535:
        raise OSError("Invalid server startup response")
    return match[1].decode("ascii"), match[3].decode("ascii")


def _command(binary, storage):
    if not Path(binary).is_absolute():
        raise ValueError("The engine must be an absolute trusted executable")
    return [str(binary), "providers", "--stdio", "--storage", str(storage)]


def _frame(value):
    return (json.dumps(value, ensure_ascii=False) + "\n").encode("utf-8")


def discover(binary, storage, cwd):
    proc = subprocess.run(_command(binary, storage), cwd=cwd, timeout=4, check=True,
                          input=_frame({"version": 1, "request": {"type": "discover"}}),
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    events = [json.loads(line) for line in proc.stdout.splitlines()]
    if [event.get("type") for event in events] != ["capabilities", "finished"]:
        raise ValueError("Incomplete discovery")
    return {row["client"]: row for row in events[0]["catalog"]["native"]
            if row.get("client") in CLIENTS and isinstance(row.get("installed"), bool)}


class Turn:
    """One user-submitted RPC turn. Reader backpressure is bounded, no logs."""
    def __init__(self, binary, storage, cwd, client, prompt, resume=None):
        if client not in CLIENTS or not prompt.strip() or len(prompt.encode()) > 32768:
            raise ValueError("Invalid native turn")
        request = {"type": "native", "client": client, "prompt": prompt}
        if resume is not None:
            request["resume"] = resume
        self.events = queue.Queue(16)
        self.closed = threading.Event()
        self.sent = threading.Event()
        self.proc = subprocess.Popen(_command(binary, storage), cwd=cwd, stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.thread = threading.Thread(target=self._read, args=(request,), daemon=True)
        self.thread.start()

    def _put(self, event):
        while not self.closed.is_set():
            try:
                self.events.put(event, timeout=0.1)
                return
            except queue.Full:
                pass

    def _read(self, request):
        try:
            self.proc.stdin.write(_frame({"version": 1, "request": request}))
            self.proc.stdin.flush()
            self.sent.set()
            while not self.closed.is_set():
                line = self.proc.stdout.readline(LIMIT + 1)
                if not line or len(line) > LIMIT or not line.endswith(b"\n"):
                    break
                event = json.loads(line)
                if not isinstance(event, dict) or not isinstance(event.get("type"), str):
                    break
                self._put(event)
                if event["type"] in TERMINAL:
                    return
            self._put({"type": "error", "code": "disconnected"})
        except (ValueError, OSError):
            self._put({"type": "error", "code": "disconnected"})
        finally:
            self.sent.set()
            try:
                self.proc.stdin.close()
            except BrokenPipeError:
                pass
            self.proc.stdout.close()
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                stop_process(self.proc)

    def control(self, command):
        if not self.sent.is_set() or self.closed.is_set():
            return False
        try:
            self.proc.stdin.write(_frame(command))
            self.proc.stdin.flush()
            return True
        except (ValueError, OSError):
            return False

    def close(self):
        self.closed.set()
        self.interrupt()

    def interrupt(self):
        # SIGTERM triggers the engine's cancellation and client teardown. No
        # command, signal or provider session identifier comes from the WebView.
        if self.proc.poll() is None:
            try:
                self.proc.terminate()
            except ProcessLookupError:
                pass
