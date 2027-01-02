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


CHATGPT_PLAN_SCOPES = frozenset(("openid", "profile", "email", "offline_access",
                                "resource.invoke", "chatgpt.tokens.use.direct"))


def plan_profile_id(value):
    return isinstance(value, str) and bool(re.fullmatch(r"[a-f0-9]{32}", value))


def parse_chatgpt_begin(data, returning=False):
    """Only the fixed official authorization endpoint may receive browser data.

    Never place an access token or refresh token in an authorization URL.
    A retained ID-token hint, if provided on reauthorization, remains native.
    """
    if not isinstance(data, dict) or set(data) != {"flow_id", "authorization_url", "expires_in"}:
        raise ValueError("Invalid ChatGPT sign-in start")
    ident, raw, expires = data["flow_id"], data["authorization_url"], data["expires_in"]
    if (not pending_oauth_id(ident) or type(expires) is not int or not 1 <= expires <= 180
            or not isinstance(raw, str) or not 1 <= len(raw) <= 32768
            or not raw.isascii() or any(ord(char) < 33 or ord(char) == 127 for char in raw)):
        raise ValueError("Invalid ChatGPT sign-in start")
    url = urlsplit(raw)
    if (url.scheme, url.netloc, url.path, url.fragment) != (
            "https", "auth.openai.com", "/api/accounts/authorize", ""):
        raise ValueError("Unexpected authorization origin")
    pairs = parse_qsl(url.query, strict_parsing=True, keep_blank_values=True, max_num_fields=12)
    query = dict(pairs)
    required = {"client_id", "ext_agent_host_id", "response_type", "redirect_uri", "scope",
                "resource", "state", "nonce", "code_challenge_method", "code_challenge"}
    optional = {"id_token_hint", "login_hint"} if returning else {"agent_name_hint"}
    if (len(query) != len(pairs) or not required <= query.keys()
            or query.keys() - required - optional
            or query["response_type"] != "code"
            or query["resource"] != "https://api.openai.com/v1"
            or query["code_challenge_method"] != "S256"
            or not re.fullmatch(r"[A-Za-z0-9_-]{43}", query["code_challenge"])
            or not re.fullmatch(r"[A-Za-z0-9_-]{32,128}", query["state"])
            or not re.fullmatch(r"[A-Za-z0-9_-]{32,128}", query["nonce"])
            or query["state"] == query["nonce"]
            or not re.fullmatch(r"urn:uuid:[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}", query["ext_agent_host_id"])
            or set(query["scope"].split()) != CHATGPT_PLAN_SCOPES
            or len(query["scope"].split()) != len(CHATGPT_PLAN_SCOPES)):
        raise ValueError("Invalid ChatGPT authorization parameters")
    redirect = re.fullmatch(r"http://127\.0\.0\.1:([1-9][0-9]{0,4})/auth/callback", query["redirect_uri"])
    if not redirect or not 1 <= int(redirect[1]) <= 65535:
        raise ValueError("Invalid loopback callback")
    if returning:
        if query["client_id"] == "dynamic_agent_client" or not re.fullmatch(r"[A-Za-z0-9_-]{1,512}", query["client_id"]):
            raise ValueError("Invalid registered client")
        hint = query.get("id_token_hint")
        if hint is not None and (len(hint) > 16384 or not re.fullmatch(
                r"[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+", hint)):
            raise ValueError("Invalid identity hint")
        email = query.get("login_hint")
        if email is not None and (not 1 <= len(email) <= 320 or any(
                ord(char) < 32 or 127 <= ord(char) <= 159 for char in email)):
            raise ValueError("Invalid login hint")
    elif query["client_id"] != "dynamic_agent_client" or query.get("agent_name_hint") != "AccordCode":
        raise ValueError("Invalid new registration")
    safe_url = "https://auth.openai.com/api/accounts/authorize?" + urlencode(pairs)
    return ident, safe_url, expires


def chatgpt_request(origin, token, action, payload):
    """Owner-only fixed local RPC. No redirect or external URL."""
    match = re.fullmatch(r"http://127\.0\.0\.1:([0-9]{1,5})", origin)
    if (not match or not 1 <= int(match[1]) <= 65535
            or not isinstance(token, str) or not re.fullmatch(r"[A-Fa-f0-9]{32,128}", token)
            or action not in {"start", "finish", "cancel", "signout"}):
        raise ValueError("Invalid ChatGPT sign-in request")
    field = "profile_id" if action in {"start", "signout"} else "flow_id"
    if not isinstance(payload, dict) or set(payload) != {field}:
        raise ValueError("Invalid ChatGPT sign-in form")
    value = payload[field]
    if field == "flow_id":
        valid = pending_oauth_id(value)
    else:
        valid = plan_profile_id(value) or (action == "start" and value is None)
    if not valid:
        raise ValueError("Invalid ChatGPT account or authorization")
    client = HTTPConnection("127.0.0.1", int(match[1]), timeout=200 if action == "finish" else 45)
    try:
        body = json.dumps(payload).encode("utf-8")
        client.request("POST", "/api/v1/desktop/oauth/chatgpt/" + action, body=body,
                       headers={"Authorization": "Bearer " + token, "Content-Type": "application/json",
                                "X-AccordCode-Native": "chatgpt-oauth"})
        response = client.getresponse()
        data = response.read(65537)
        if response.status != 200 or len(data) > 65536:
            raise ValueError("ChatGPT sign-in request failed")
        result = json.loads(data)
        if not isinstance(result, dict):
            raise ValueError("Invalid ChatGPT sign-in result")
        if action == "finish" and (set(result) != {"ok", "profile_id", "catalog_ready"} or result["ok"] is not True
                or not plan_profile_id(result["profile_id"]) or type(result["catalog_ready"]) is not bool):
            raise ValueError("Invalid ChatGPT sign-in completion")
        if action == "signout" and (set(result) != {"ok", "revocation_confirmed"}
                or result["ok"] is not True or type(result["revocation_confirmed"]) is not bool):
            raise ValueError("Invalid ChatGPT sign-out completion")
        return result
    finally:
        client.close()

def discover_connection_models(origin, token, payload):
    """Native-only draft provider discovery; never persist the draft API key.

    Bound both request and response, and keep the provider key out of any
    browser bridge, logging, diagnostics or error string.
    """
    match = re.fullmatch(r"http://127\.0\.0\.1:([0-9]{1,5})", origin)
    if (not match or not 1 <= int(match[1]) <= 65535
            or not isinstance(token, str) or not re.fullmatch(r"[A-Fa-f0-9]{32,128}", token)):
        raise ValueError("Invalid local discovery destination")
    required = {"name", "base_url", "protocol"}
    if (not isinstance(payload, dict) or not required <= payload.keys()
            or payload.keys() - required - {"api_key", "profile_id"}):
        raise ValueError("Invalid discovery form")
    name, base, protocol = (payload[field] for field in ("name", "base_url", "protocol"))
    def invalid_char(c):
        return ord(c)<32 or 127<=ord(c)<=159 or 0x202a<=ord(c)<=0x202e or 0x2066<=ord(c)<=0x2069
    if (not isinstance(name, str) or not 1 <= len(name.encode("utf-8")) <= 120
            or not name.strip() or any(invalid_char(c) for c in name)
            or not isinstance(base, str) or not 1 <= len(base.encode("utf-8")) <= 2048
            or any(c.isspace() or invalid_char(c) for c in base)
            or "\\" in base or not isinstance(protocol, str)
            or protocol not in {"open_ai_chat_completions", "open_ai_responses", "anthropic_messages"}):
        raise ValueError("Invalid discovery form")
    try:
        url = urlsplit(base)
        if (not url.hostname or url.username is not None or url.password is not None
                or "?" in base or "#" in base or url.scheme not in {"http", "https"}
                or url.port is not None and not 1 <= url.port <= 65535):
            raise ValueError("Invalid provider endpoint")
    except ValueError:
        raise ValueError("Invalid provider endpoint") from None
    # Rust performs the final validated URL parse. Only the explicit local
    # development-address exception may use cleartext HTTP.
    if url.scheme == "http":
        import ipaddress
        try:
            loopback = ipaddress.ip_address(url.hostname).is_loopback
        except ValueError:
            loopback = url.hostname.lower() == "localhost"
        if not loopback:
            raise ValueError("Use HTTPS for non-local providers")
    key = payload.get("api_key", "")
    ident = payload.get("profile_id")
    if (not isinstance(key, str) or len(key)>4096 or any(not 33 <= ord(c) <= 126 for c in key)
            or "profile_id" in payload and (not isinstance(ident,str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,128}",ident))
            or not key and ident is None):
        raise ValueError("Enter an API key or choose an existing connection")
    body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
    if len(body)>20*1024:
        raise ValueError("Discovery form too large")
    client = HTTPConnection("127.0.0.1", int(match[1]), timeout=35)
    try:
        client.request("POST", "/api/v1/desktop/connections/discover", body=body,
                       headers={"Authorization":"Bearer "+token,
                                "Content-Type":"application/json",
                                "X-AccordCode-Native":"model-discovery"})
        response = client.getresponse()
        raw = response.read(2*1024*1024+1)
        if response.status != 200 or len(raw)>2*1024*1024:
            raise ValueError("Could not check provider models")
        result = json.loads(raw)
        if not isinstance(result,dict):
            raise ValueError("Invalid model response")
        codes = {"unauthorized", "models_unsupported", "invalid_endpoint", "dns", "tls",
                 "timeout", "unreachable", "secret_unavailable", "provider_error",
                 "rate_limited", "empty_catalog", "key_required", "profile_changed", "invalid_profile"}
        if result.get("ok") is False and set(result)=={"ok","code"} and result["code"] in codes:
            return result
        models = result.get("models")
        if result.get("ok") is not True or set(result)!={"ok","models"} or not isinstance(models,list) or not 1<=len(models)<=1024:
            raise ValueError("Invalid model response")
        unique = set()
        def valid(value):
            return (isinstance(value,str) and 1<=len(value.encode("utf-8"))<=256 and value.strip()==value
                    and not any(ord(c)<32 or 127<=ord(c)<=159 or 0x202a<=ord(c)<=0x202e or 0x2066<=ord(c)<=0x2069 for c in value)
                    and (not key or key not in value) and token not in value)
        clean=[]
        for row in models:
            if not isinstance(row,dict) or not {"id"}<=row.keys() or row.keys()-{"id","display_name"}:
                raise ValueError("Invalid model response")
            model_id=row["id"]
            if not valid(model_id):
                raise ValueError("Invalid model response")
            if model_id in unique:
                continue
            unique.add(model_id)
            display=row.get("display_name")
            clean.append({"id":model_id, "display_name":display if valid(display) else None})
        return {"ok":True,"models":clean}
    except (OSError, ValueError, TypeError, UnicodeError):
        # Never pass parser or HTTP exception contents to a UI or diagnostics:
        # a malicious response can try to make those contain a credential.
        raise ValueError("Could not check provider models") from None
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

# Dictation is a native-host operation, not an engine/tool API. The WebView can
# request only fixed actions after a user gesture; it cannot select files,
# executables, network destinations, languages, or arbitrary CLI arguments.
VOICE_MAX_SECONDS = 60
VOICE_RATE = 16000
VOICE_MODEL_SHA256 = "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe"
VOICE_MODEL_SIZE = 147951465
VOICE_SETUP = ("Offline dictation needs PulseAudio or PipeWire-Pulse, whisper-cli "
               "and the verified multilingual base model. See Desktop README: Voice dictation.")


def voice_environment():
    # No provider keys, custom library injection, or remote PulseAudio server.
    return {"PATH": "/usr/bin:/usr/local/bin", "HOME": str(Path.home()),
            "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8", "PULSE_CLIENTCONFIG": "/dev/null"}


def voice_config(project):
    import hashlib
    import stat
    project = Path(project).resolve()
    home = Path.home().resolve()
    def trusted(name):
        for folder in (Path("/usr/bin"), Path("/usr/local/bin"), home / ".local/bin"):
            path = folder / name
            try:
                real = path.resolve(strict=True)
                info = real.stat()
                if (not real.is_relative_to(project) and stat.S_ISREG(info.st_mode)
                        and not info.st_mode & 0o022 and info.st_uid in (0, os.getuid())
                        and os.access(real, os.X_OK)):
                    return str(real)
            except (OSError, RuntimeError):
                continue
        raise ValueError(VOICE_SETUP)

    if not hasattr(os, "memfd_create"):
        raise ValueError("Offline dictation needs Linux anonymous-memory file support.")
    record, whisper, pactl = trusted("parec"), trusted("whisper-cli"), trusted("pactl")
    runtime = Path("/run/user") / str(os.getuid())
    socket = runtime / "pulse/native"
    try:
        info = socket.stat()
        if not stat.S_ISSOCK(info.st_mode) or info.st_uid != os.getuid():
            raise ValueError("No local PulseAudio or PipeWire-Pulse microphone service.")
    except OSError:
        raise ValueError("No local PulseAudio or PipeWire-Pulse microphone service.") from None
    server = "unix:" + str(socket)
    try:
        source = subprocess.check_output([pactl, "--server=" + server, "get-default-source"],
                                         env=voice_environment(), cwd=home, timeout=3,
                                         stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL).decode().strip()
        if not re.fullmatch(r"[a-zA-Z0-9._:-]{1,256}", source) or source.endswith(".monitor"):
            raise ValueError("Select a microphone, not a desktop-audio monitor, in your sound settings.")
    except (OSError, UnicodeError, subprocess.SubprocessError):
        raise ValueError("No accessible default microphone.") from None
    data = Path(os.environ.get("XDG_DATA_HOME", str(home / ".local/share")))
    model = data / "accordcode/voice/ggml-base.bin"
    try:
        model = model.resolve(strict=True)
        info = model.stat()
        if (not data.is_absolute() or model.is_relative_to(project) or not stat.S_ISREG(info.st_mode)
                or info.st_mode & 0o022 or info.st_uid not in (0, os.getuid())
                or info.st_size != VOICE_MODEL_SIZE):
            raise ValueError(VOICE_SETUP)
        with model.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != VOICE_MODEL_SHA256:
                raise ValueError("Offline Whisper model checksum does not match. See Desktop README.")
    except OSError:
        raise ValueError(VOICE_SETUP) from None
    return (record, whisper, str(model), server, source)


def voice_event_script(detail):
    # JSON serialization escapes quotes and controls. This is data, never HTML.
    return "window.dispatchEvent(new CustomEvent('accordcode:voice',{detail:" + json.dumps(
        detail, ensure_ascii=True) + "}))"


class VoiceSession:
    """One bounded, cancellable recording; no audio or transcript file on disk."""
    def __init__(self, project, emit, config=voice_config):
        self.project, self.emit, self.config = project, emit, config
        self.stop_requested = threading.Event()
        self.canceled = threading.Event()
        self.done = threading.Event()
        self.worker = threading.Thread(target=self._run, name="accord-voice", daemon=False)

    def start(self):
        self.worker.start()

    def stop(self):
        self.stop_requested.set()

    def cancel(self):
        self.canceled.set()
        self.stop_requested.set()

    def send(self, state, **data):
        if not self.canceled.is_set():
            self.emit({"state": state, **data})

    def _process(self, argv, **kwargs):
        return subprocess.Popen(argv, cwd=Path.home(), env=voice_environment(),
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, **kwargs)

    @staticmethod
    def _terminate(process):
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=1)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=2)
        process.stdout.close()

    def _capture(self, command):
        pcm = bytearray()
        proc = self._process(command)
        try:
            self.send("recording")
            deadline = time.monotonic() + VOICE_MAX_SECONDS
            with selectors.DefaultSelector() as selector:
                selector.register(proc.stdout, selectors.EVENT_READ)
                while not self.stop_requested.is_set() and time.monotonic() < deadline:
                    if not selector.select(timeout=0.1):
                        if proc.poll() is not None:
                            raise ValueError("Microphone recording failed.")
                        continue
                    data = os.read(proc.stdout.fileno(), min(8192, VOICE_RATE * 2 * VOICE_MAX_SECONDS - len(pcm)))
                    if not data:
                        raise ValueError("Microphone recording failed.")
                    pcm.extend(data)
                    if len(pcm) >= VOICE_RATE * 2 * VOICE_MAX_SECONDS:
                        break
        finally:
            self._terminate(proc)
        return pcm[:len(pcm) & ~1]

    def _transcribe(self, whisper, model, pcm):
        import wave
        fd = os.memfd_create("accord-voice", flags=os.MFD_CLOEXEC)
        try:
            with os.fdopen(os.dup(fd), "wb") as stream:
                with wave.open(stream, "wb") as wav:
                    wav.setnchannels(1)
                    wav.setsampwidth(2)
                    wav.setframerate(VOICE_RATE)
                    wav.writeframes(pcm)
            os.lseek(fd, 0, os.SEEK_SET)
            # Fixed local CLI inference. Only the anonymous WAV fd reaches the
            # process. Do not select translation, diarization or remote APIs.
            proc = self._process([whisper, "-m", model, "-f", f"/proc/self/fd/{fd}",
                                  "-l", "auto", "-nt", "-np", "-t", "4"],
                                 pass_fds=(fd,))
            output = bytearray()
            try:
                deadline = time.monotonic() + 180
                with selectors.DefaultSelector() as selector:
                    selector.register(proc.stdout, selectors.EVENT_READ)
                    while not self.canceled.is_set() and time.monotonic() < deadline:
                        if not selector.select(timeout=0.1):
                            if proc.poll() is not None:
                                break
                            continue
                        chunk = os.read(proc.stdout.fileno(), 4096)
                        if not chunk:
                            break
                        output.extend(chunk)
                        if len(output) > 32768:
                            raise ValueError("Voice transcript is too long.")
                if self.canceled.is_set():
                    return ""
                if time.monotonic() >= deadline:
                    raise ValueError("Local transcription timed out.")
                if proc.wait(timeout=2) != 0:
                    raise ValueError("Local transcription failed. Check your Whisper installation.")
            finally:
                self._terminate(proc)
            text = output.decode("utf-8", errors="replace").strip()
            # Plain draft data only; strip terminal/control characters.
            text = "".join(c for c in text if c in "\n\t" or ord(c) >= 32 and not 127 <= ord(c) <= 159)
            return text.strip()
        finally:
            os.close(fd)

    def _run(self):
        try:
            record, whisper, model, server, source = self.config(self.project)
            if self.stop_requested.is_set():
                self.send("idle")
                return
            pcm = self._capture([record, "--server=" + server, "--device=" + source, "--raw", "--format=s16le",
                                 "--rate=16000", "--channels=1", "--latency-msec=100",
                                 "--client-name=AccordCode", "--stream-name=Voice dictation"])
            if self.canceled.is_set():
                return
            if len(pcm) < VOICE_RATE // 2:
                raise ValueError("Recording too short. Try again.")
            self.send("transcribing")
            transcript = self._transcribe(whisper, model, pcm)
            if not transcript:
                raise ValueError("No speech recognized.")
            self.send("result", text=transcript)
        except ValueError as exc:
            self.send("error", message=str(exc))
        except (OSError, RuntimeError, subprocess.SubprocessError):
            self.send("error", message="Offline voice dictation is unavailable.")
        finally:
            self.done.set()

VOICE_MODEL_URL = ("https://huggingface.co/ggerganov/whisper.cpp/resolve/"
                   "0b364b566045a405be7225ee1e415a073e04da77/ggml-base.bin")


def install_voice_model(cancel, progress):
    """Explicit native setup only; no audio or account/network data is sent."""
    import hashlib
    import tempfile
    from urllib.request import build_opener, ProxyHandler, HTTPRedirectHandler, Request

    class ModelRedirect(HTTPRedirectHandler):
        def redirect_request(self, req, fp, code, msg, headers, newurl):
            url = urlsplit(newurl)
            if (url.scheme != "https" or not url.hostname or url.username or url.password
                    or not (url.hostname == "huggingface.co"
                            or url.hostname.endswith(".huggingface.co")
                            or url.hostname.endswith(".hf.co"))):
                raise ValueError("Unexpected offline model download destination.")
            return super().redirect_request(req, fp, code, msg, headers, newurl)

    home = Path.home()
    data = Path(os.environ.get("XDG_DATA_HOME", str(home / ".local/share")))
    if not data.is_absolute():
        raise ValueError("Invalid local data directory.")
    dest = data / "accordcode/voice"
    dest.mkdir(mode=0o700, parents=True, exist_ok=True)
    # User-owned data directory only; never use project supplied file paths.
    if dest.is_symlink() or dest.stat().st_uid != os.getuid() or dest.stat().st_mode & 0o022:
        raise ValueError("Unsafe local voice model destination.")
    opener = build_opener(ProxyHandler({}), ModelRedirect())
    digest = hashlib.sha256()
    total = 0
    temp = None
    try:
        with tempfile.NamedTemporaryFile(prefix=".voice-", dir=dest, delete=False) as out:
            temp = Path(out.name)
            deadline = time.monotonic() + 1800
            with opener.open(Request(VOICE_MODEL_URL, headers={"User-Agent": "AccordCode offline model setup"}), timeout=12) as response:
                while not cancel.is_set():
                    if time.monotonic() >= deadline:
                        raise ValueError("Offline model download timed out.")
                    chunk = response.read(1024 * 1024)
                    if not chunk:
                        break
                    total += len(chunk)
                    if total > VOICE_MODEL_SIZE:
                        raise ValueError("Unexpected offline model size.")
                    digest.update(chunk)
                    out.write(chunk)
                    progress(total, VOICE_MODEL_SIZE)
            if cancel.is_set():
                return False
            if total != VOICE_MODEL_SIZE or digest.hexdigest() != VOICE_MODEL_SHA256:
                raise ValueError("Offline model download verification failed.")
            out.flush()
            os.fsync(out.fileno())
        if cancel.is_set():
            return False
        os.replace(temp, dest / "ggml-base.bin")
        return True
    finally:
        if temp is not None:
            temp.unlink(missing_ok=True)
