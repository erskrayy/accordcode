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
VOICE_SETUP = ("The local Whisper model is missing or failed verification. "
               "Download the verified model to enable offline dictation.")


def voice_model_path(project=None):
    import hashlib
    import stat
    home=Path.home().resolve()
    data=Path(os.environ.get("XDG_DATA_HOME",str(home / ".local/share")))
    if not data.is_absolute():
        raise ValueError("Invalid local voice data directory.")
    model=data / "accordcode/voice/ggml-base.bin"
    if project is not None and model.resolve().is_relative_to(Path(project).resolve()):
        raise ValueError("The voice model must be stored outside the opened project.")
    try:
        model=model.resolve(strict=True)
        info=model.stat()
        if (not stat.S_ISREG(info.st_mode) or info.st_mode & 0o022
                or info.st_uid not in (0,os.getuid()) or info.st_size != VOICE_MODEL_SIZE):
            raise ValueError(VOICE_SETUP)
        with model.open("rb") as stream:
            if hashlib.file_digest(stream,"sha256").hexdigest()!=VOICE_MODEL_SHA256:
                raise ValueError(VOICE_SETUP)
    except (OSError,RuntimeError):
        raise ValueError(VOICE_SETUP) from None
    return model


def voice_environment():
    # No provider keys, custom library injection, or remote PulseAudio server.
    return {"PATH": "/usr/bin:/usr/local/bin", "HOME": str(Path.home()),
            "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8", "PULSE_CLIENTCONFIG": "/dev/null"}


def voice_config(project):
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
        return None

    if not hasattr(os, "memfd_create"):
        raise ValueError("Offline dictation needs Linux anonymous-memory file support.")
    tools={name:trusted(name) for name in ("parec","whisper-cli","pactl")}
    missing=[name for name,path in tools.items() if not path]
    if missing:
        raise ValueError("Missing or untrusted voice tools: "+", ".join(missing)
                         +". On Arch: sudo pacman -S --needed libpulse whisper-cpp. No model redownload is needed.")
    record,whisper,pactl=(tools[name] for name in ("parec","whisper-cli","pactl"))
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
    model = voice_model_path(project)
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
            # On Arch parec is commonly a symlink to pacat. The trusted absolute
            # executable resolves that symlink, losing the argv[0] recording mode.
            # Always request capture explicitly (never playback on a microphone).
            pcm = self._capture([record, "--record", "--server=" + server, "--device=" + source, "--raw", "--format=s16le",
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
    if cancel.is_set():
        return False
    try:
        voice_model_path()
    except ValueError:
        pass
    else:
        progress(VOICE_MODEL_SIZE,VOICE_MODEL_SIZE)
        return not cancel.is_set()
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

# Native notification boundary. The privileged local server returns only opaque
# run IDs; page/model text can never be placed in OS notifications.
_NOTIFICATION_ID = re.compile(r"prompt-[0-9a-f]{32}")
_NOTIFICATION_SETTINGS = "/api/v1/desktop/preferences"
_NOTIFICATION_STATUS = "/api/v1/desktop/notification-status"
_NOTIFICATION_GAP = 5.0


def _notification_get(origin, token, path):
    match = re.fullmatch(r"http://127\.0\.0\.1:([0-9]{1,5})", origin)
    if (path not in (_NOTIFICATION_SETTINGS, _NOTIFICATION_STATUS)
            or not match or not 1 <= int(match[1]) <= 65535
            or not re.fullmatch(r"[a-fA-F0-9]{32,128}", token)):
        raise ValueError("Invalid local notification endpoint")
    client = HTTPConnection("127.0.0.1", int(match[1]), timeout=2)
    try:
        client.request("GET", path, headers={"Authorization": "Bearer " + token,
                                            "Accept": "application/json"})
        response = client.getresponse()
        raw = response.read(32769)
        if response.status != 200 or len(raw) > 32768:
            raise OSError("Notification metadata unavailable")
        result = json.loads(raw)
        if not isinstance(result, dict):
            raise ValueError("Invalid notification metadata")
        return result
    finally:
        client.close()


def notification_snapshot(origin, token):
    """Fetch only settings and metadata from the owning loopback engine."""
    prefs = _notification_get(origin, token, _NOTIFICATION_SETTINGS).get("preferences", {})
    if not isinstance(prefs, dict):
        raise ValueError("Invalid notification preferences")
    enabled = prefs.get("agent_notifications") is True
    sound = prefs.get("notification_sound") is True
    volume = prefs.get("notification_volume", 70)
    if type(volume) is not int or not 0 <= volume <= 100:
        raise ValueError("Invalid notification volume")
    lang = "ru" if prefs.get("language") == "ru" else "en"
    status = _notification_get(origin, token, _NOTIFICATION_STATUS) if enabled else {}
    result = {"enabled": enabled, "sound": sound, "volume": volume, "language":lang}
    for key in ("attention", "completed"):
        values = status.get(key, [])
        if (not isinstance(values, list) or len(values)>128 or
                any(not isinstance(value,str) or not _NOTIFICATION_ID.fullmatch(value) for value in values)):
            raise ValueError("Invalid notification run identity")
        result[key] = tuple(dict.fromkeys(values))
    return result


class NotificationTracker:
    """Process-only deduplication and rate limiting; no persisted chat or event text."""

    def __init__(self):
        self.workspaces = {}
        self.last_sent = float("-inf")

    def forget_missing(self, active_keys):
        for key in set(self.workspaces)-set(active_keys):
            self.workspaces.pop(key, None)

    def observe(self, key, snapshot, focused, now=None):
        """Return at most one generic notice. Visible/focused work consumes events quietly."""
        now = time.monotonic() if now is None else now
        if not snapshot["enabled"]:
            self.workspaces.pop(key, None)
            return None
        current = {(kind, ident) for kind in ("attention", "completed") for ident in snapshot[kind]}
        state = self.workspaces.get(key)
        if state is None:
            # First enabled poll establishes a baseline: never replay old tasks.
            self.workspaces[key] = {"seen": set(current), "pending": set()}
            return None
        new = current-state["seen"]
        state["seen"].update(current)
        # Native endpoint itself retains at most 128 completion IDs.
        # Keep active IDs and a bounded tail of previously observed ones.
        if len(state["seen"])>1024:
            old = state["seen"]-current
            state["seen"] = current | set(sorted(old)[-512:])
        if focused:
            state["pending"].clear()
            return None
        state["pending"].update(new)
        state["pending"].intersection_update(current)
        if now-self.last_sent < _NOTIFICATION_GAP or not state["pending"]:
            return None
        kind = "attention" if any(item[0]=="attention" for item in state["pending"]) else "completed"
        group = {item for item in state["pending"] if item[0]==kind}
        state["pending"].difference_update(group)
        self.last_sent=now
        russian = snapshot["language"]=="ru"
        if kind=="attention":
            body = ("Требуется твоё внимание." if russian else "A task needs your attention.")
        else:
            body = ("Задача завершена." if russian else "A task has finished.")
        if len(group)>1:
            body = (("Несколько задач требуют внимания." if russian else "Tasks need your attention.")
                    if kind=="attention" else ("Несколько задач завершены." if russian else "Tasks have finished."))
        return {"kind":kind, "title":"AccordCode", "body":body,
                "sound":snapshot["sound"], "volume":snapshot["volume"]}


def _trusted_notification_binary(name):
    """Only fixed root-owned system executables; never PATH or project binaries."""
    import stat
    if name not in ("canberra-gtk-play","gnome-control-center"):
        return None
    try:
        path=Path("/usr/bin")/name
        real=path.resolve(strict=True)
        meta=real.stat()
        if (real.parent not in (Path("/usr/bin"), Path("/bin"))
                or not stat.S_ISREG(meta.st_mode) or meta.st_uid != 0
                or meta.st_mode & 0o022 or not os.access(real,os.X_OK)):
            return None
        return str(real)
    except (OSError,RuntimeError):
        return None


def notification_sound_argv(kind, volume):
    import math
    executable = _trusted_notification_binary("canberra-gtk-play")
    if executable is None or kind not in ("attention","completed") or type(volume) is not int or not 1 <= volume <=100:
        return None
    # libcanberra volume is dB gain, not system/global mixer volume.
    level = 20*math.log10(volume/100)
    sound = "message" if kind=="attention" else "complete"
    return [executable, "--id="+sound, "--volume="+format(level,".2f")]


def _notification_env():
    # Keep only local display/audio/session context. Never pass provider keys,
    # proxies, arbitrary loader overrides, project PATH or instructions.
    names={"HOME","USER","LOGNAME","LANG","LC_ALL","LC_CTYPE","DISPLAY","WAYLAND_DISPLAY",
           "XAUTHORITY","XDG_CONFIG_HOME","XDG_DATA_HOME","XDG_CACHE_HOME","XDG_RUNTIME_DIR",
           "XDG_CURRENT_DESKTOP","XDG_SESSION_TYPE","DBUS_SESSION_BUS_ADDRESS"}
    return {**{k:v for k,v in os.environ.items() if k in names},"PATH":"/usr/bin:/bin"}


def play_notification_sound(kind, volume):
    argv=notification_sound_argv(kind,volume)
    if argv is None:
        return False
    try:
        result=subprocess.run(argv, env=_notification_env(), cwd=Path.home(),
                              stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,
                              timeout=5,check=False)
        return result.returncode==0
    except (OSError,subprocess.SubprocessError):
        return False


def notification_settings_argv():
    # GNOME has a standard notifications panel. Hyprland, sway, etc. have
    # daemon-specific configuration with no uniform safe settings command.
    desktops=os.environ.get("XDG_CURRENT_DESKTOP","").upper().split(":")
    binary=_trusted_notification_binary("gnome-control-center")
    return [binary,"notifications"] if binary and "GNOME" in desktops else None


def open_notification_settings():
    argv=notification_settings_argv()
    if argv is None:
        return False
    try:
        subprocess.Popen(argv, env=_notification_env(), cwd=Path.home(), stdin=subprocess.DEVNULL,
                         stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,start_new_session=True)
        return True
    except OSError:
        return False


def notification_capabilities():
    return {"sound":_trusted_notification_binary("canberra-gtk-play") is not None,
            "system_settings":notification_settings_argv() is not None}

# MCP OAuth is native-only. No browser origin receives tokens, codes or PKCE state.
# RFC 9728, RFC 8414, RFC 8707, RFC 7636, RFC 8252, RFC 9207.
import base64
import hashlib
import http.client
import http.server
import ipaddress
import secrets
import socket
import ssl
from urllib.parse import urlunsplit, parse_qs

class McpAuthError(Exception):
    """Only fixed/safe user-facing errors. Never include remote bodies or secrets."""


def mcp_native_command(binary, storage, workspace, server_id, action, revision='-', payload=None):
    if action not in {'status','authorize','bearer','oauth','remove','revoke','refresh','cleanup'} or not re.fullmatch(r'[A-Za-z0-9_-]{1,80}',server_id):
        raise McpAuthError('Invalid native MCP authentication action.')
    if revision != '-' and not re.fullmatch(r'[0-9a-f]{64}',revision):
        raise McpAuthError('Invalid MCP configuration revision.')
    data = b'' if payload is None else (payload.encode('utf-8') if isinstance(payload,str) else json.dumps(payload,separators=(',',':')).encode('utf-8'))
    try:
        proc=subprocess.run([binary,'mcp-auth',action,str(storage),str(workspace),server_id,revision],input=data,stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=120,check=False)
        if proc.returncode != 0:
            # Native Rust errors are fixed strings. Do not forward arbitrary subprocess stderr.
            safe_messages = ('MCP configuration changed; reopen native authentication','MCP OAuth server does not advertise revocation; remove locally instead','MCP token revocation failed; credential remains disabled','MCP token revocation rejected; credential remains disabled','MCP settings are busy; refresh and retry','Trust the workspace before MCP OAuth','MCP credential exceeds OS keyring helper limit','MCP OAuth token audience or issuer mismatch','Cannot store MCP credential in OS keyring','MCP credential already expired','Invalid or misbound MCP credential','MCP secure credential unavailable','MCP secure credential missing; sign in again','MCP refresh failed; server remains disabled; sign in again','MCP refresh rejected; server remains disabled; sign in again','MCP refresh audience mismatch','MCP refresh response granted unexpected scope','MCP OAuth refused a private or non-public address','MCP OAuth DNS lookup failed','MCP OAuth DNS lookup timed out','MCP OAuth destination requires HTTPS','MCP cleanup ledger unavailable','Too many inactive MCP credentials; clean keyring entries first')
            raw=proc.stderr.decode('utf-8','replace')
            raise McpAuthError(next((m for m in safe_messages if m in raw),'MCP secure operation failed. Check the keyring and saved configuration.'))
        if len(proc.stdout)>16384: raise McpAuthError('Invalid MCP authentication status.')
        result=json.loads(proc.stdout)
        if not isinstance(result,dict) or result.get('id')!=server_id or not re.fullmatch(r'[0-9a-f]{64}',result.get('revision','')):
            raise McpAuthError('Invalid MCP authentication status.')
        # Allowlist response fields; never pass through an unexpected field.
        return {key:result[key] for key in ('id','endpoint','revision','enabled','state','kind','expires_at','revocable','refreshable','trusted','cleanup_pending','legacy_detached') if key in result}
    except (OSError,ValueError,TypeError,subprocess.TimeoutExpired):
        raise McpAuthError('MCP secure credential service unavailable; reopen Settings to verify status.') from None


def _mcp_cancel(cancel):
    if cancel is not None and cancel.is_set(): raise McpAuthError('MCP OAuth cancelled.')


# OAuth network policy v3. Keep the explicit deny ranges in sync with Rust
# mcp_auth::address_allowed; shared regression vectors enforce parity.
_MCP_DENY4=tuple(ipaddress.ip_network(v) for v in ('0.0.0.0/8','10.0.0.0/8','100.64.0.0/10','127.0.0.0/8','169.254.0.0/16','172.16.0.0/12','192.0.0.0/24','192.0.2.0/24','192.88.99.0/24','192.168.0.0/16','198.18.0.0/15','198.51.100.0/24','203.0.113.0/24','224.0.0.0/4','240.0.0.0/4'))
_MCP_DENY6=tuple(ipaddress.ip_network(v) for v in ('2001::/23','2001:db8::/32','2002::/16','3fff::/20'))
_MCP_PUBLIC6=ipaddress.ip_network('2000::/3')
def _mcp_ip_allowed(address,allow_loopback=False):
    try:ip=ipaddress.ip_address(address)
    except ValueError:return False
    if ip.version==4:return (allow_loopback and ip in ipaddress.ip_network('127.0.0.0/8')) or not any(ip in net for net in _MCP_DENY4)
    return (allow_loopback and ip==ipaddress.IPv6Address('::1')) or (ip in _MCP_PUBLIC6 and not any(ip in net for net in _MCP_DENY6))

def _mcp_loopback(host):
    if host=='localhost':return True
    try:ip=ipaddress.ip_address(host)
    except ValueError:return False
    return ip in ipaddress.ip_network('127.0.0.0/8') if ip.version==4 else ip==ipaddress.IPv6Address('::1')

def _mcp_url(raw, *, query=False):
    if not isinstance(raw,str) or not raw or len(raw)>4096 or any(ord(c)<33 or ord(c)>126 for c in raw) or '\\' in raw or '#' in raw or ('?' in raw and not query):raise McpAuthError('Invalid MCP OAuth URL.')
    try:u=urlsplit(raw);port=u.port
    except ValueError:raise McpAuthError('Invalid MCP OAuth URL.') from None
    if not raw.startswith(('https://','http://')) or u.scheme not in ('https','http') or not u.hostname or '@' in u.netloc or '%' in u.netloc or u.username is not None or u.password is not None or port==0 or u.netloc.endswith(':'):raise McpAuthError('Invalid MCP OAuth URL.')
    host=u.hostname
    if not (re.fullmatch(r'\[[0-9A-Fa-f:.]+\](?::[0-9]+)?',u.netloc) if ':' in host else re.fullmatch(r'[A-Za-z0-9.-]+(?::[0-9]+)?',u.netloc)):raise McpAuthError('Invalid MCP OAuth authority.')
    try:ipaddress.ip_address(host)
    except ValueError:
        labels=host.split('.')
        if len(host)>253 or any(not re.fullmatch(r'[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?',label) for label in labels) or re.fullmatch(r'(?:[0-9]+|0x[0-9a-f]+)',labels[-1]):raise McpAuthError('Invalid MCP OAuth host.') from None
    if u.scheme!='https' and not _mcp_loopback(host):raise McpAuthError('OAuth requires HTTPS except explicit loopback development.')
    return u

def _mcp_origin(raw):
    u=_mcp_url(raw);return (u.scheme,u.hostname,u.port or (443 if u.scheme=='https' else 80))

def _mcp_same_origin(a,b):return _mcp_origin(a)==_mcp_origin(b)

def _mcp_address(host,port,local):
    # Only explicitly configured literal loopback / localhost can use loopback.
    # A DNS name resolving to loopback is not a local-development exception.
    allow_loopback=local and _mcp_loopback(host)
    if host=='localhost':addresses=['127.0.0.1']
    else:
        try:addresses=[str(ipaddress.ip_address(host))]
        except ValueError:
            try:addresses=list(dict.fromkeys(r[4][0] for r in socket.getaddrinfo(host,port,type=socket.SOCK_STREAM)))
            except OSError:raise McpAuthError('MCP OAuth DNS lookup failed.') from None
    if not addresses:raise McpAuthError('MCP OAuth DNS lookup failed.')
    if not all(_mcp_ip_allowed(address,allow_loopback) for address in addresses):raise McpAuthError('MCP OAuth refused a private or non-public address.')
    return addresses[0]

def _mcp_destination(raw,local,cancel=None):
    _mcp_cancel(cancel);u=_mcp_url(raw);port=u.port or (443 if u.scheme=='https' else 80)
    if u.scheme=='http' and not (local and _mcp_loopback(u.hostname)):raise McpAuthError('Insecure MCP OAuth endpoint.')
    address=_mcp_address(u.hostname,port,local);_mcp_cancel(cancel);return u,port,address


def _mcp_request(raw, method='GET', form=None, body=None, *, local=False, cancel=None, context=None, headers_only=False):
    u,port,address=_mcp_destination(raw,local,cancel)
    conn=None
    try:
        if u.scheme=='https':
            class PinnedTLS(http.client.HTTPSConnection):
                def connect(self):
                    sock=socket.create_connection((address,port),timeout=6)
                    try:self.sock=self._context.wrap_socket(sock,server_hostname=self.host)
                    except BaseException:sock.close();raise
            ctx=context or ssl.create_default_context()
            if ctx.verify_mode!=ssl.CERT_REQUIRED or not ctx.check_hostname: raise McpAuthError('MCP OAuth requires certificate and hostname verification.')
            conn=PinnedTLS(u.hostname,port,timeout=6,context=ctx)
        else:
            class PinnedHTTP(http.client.HTTPConnection):
                def connect(self):self.sock=socket.create_connection((address,port),timeout=6)
            conn=PinnedHTTP(u.hostname,port,timeout=6)
        headers={'Accept':'application/json, text/event-stream','User-Agent':'AccordCode Desktop MCP OAuth'}
        if form is not None: data=urlencode(form).encode('ascii');headers['Content-Type']='application/x-www-form-urlencoded'
        elif body is not None: data=json.dumps(body,separators=(',',':')).encode('utf-8');headers['Content-Type']='application/json'
        else:data=None
        conn.request(method,urlunsplit(('', '', u.path or '/',u.query,'')),body=data,headers=headers)
        resp=conn.getresponse();code=resp.status;response_headers=resp.getheaders()
        _mcp_cancel(cancel)
        if 300<=code<400: raise McpAuthError('MCP OAuth endpoint redirected; redirects are not followed.')
        if headers_only or code!=200 and code!=201:return code,response_headers,None
        if resp.getheader('Content-Type','').split(';',1)[0].strip().lower()!='application/json': raise McpAuthError('MCP OAuth response is not JSON.')
        end=time.monotonic()+8;chunks=[];size=0
        while True:
            _mcp_cancel(cancel)
            if time.monotonic()>end:raise McpAuthError('MCP OAuth response timed out.')
            chunk=resp.read1(min(8192,65537-size))
            if not chunk:break
            size+=len(chunk)
            if size>65536:raise McpAuthError('MCP OAuth response is too large.')
            chunks.append(chunk)
        def unique_object(pairs):
            result={}
            for k,v in pairs:
                if k in result:raise ValueError('duplicate key')
                result[k]=v
            return result
        try: data=json.loads(b''.join(chunks),object_pairs_hook=unique_object)
        except (ValueError,UnicodeError):raise McpAuthError('Invalid MCP OAuth JSON response.') from None
        if not isinstance(data,dict):raise McpAuthError('Invalid MCP OAuth JSON response.')
        return code,response_headers,data
    except (OSError,http.client.HTTPException,ssl.SSLError):
        raise McpAuthError('MCP OAuth network or TLS request failed.') from None
    finally:
        if conn:conn.close()


def _mcp_well_known(raw,name,oidc=False):
    u=_mcp_url(raw);path=u.path.rstrip('/')
    return urlunsplit((u.scheme,u.netloc,(path+'/.well-known/'+name) if oidc else ('/.well-known/'+name+path),'',''))


def _mcp_challenge(headers):
    # Reject ambiguous duplicates; parse quoted parameters, including commas and escapes.
    from urllib.request import parse_http_list,parse_keqv_list
    found=[]
    for name,value in headers:
        if name.lower()!='www-authenticate':continue
        match=re.search(r'(?:^|,\s*)Bearer\s+(.+)$',value,re.I)
        if match:
            items=parse_http_list(match.group(1));pairs={}
            for item in items:
                if '=' not in item:break
                key,val=item.split('=',1);key=key.strip().lower()
                if not re.fullmatch(r'[a-z_][a-z0-9_-]*',key):break
                if key in pairs:raise McpAuthError('Ambiguous MCP OAuth challenge.')
                parsed=parse_keqv_list([f'{key}={val}']);pairs[key]=parsed[key]
            found.append(pairs)
    if len(found)>1:raise McpAuthError('Ambiguous MCP OAuth challenge.')
    return found[0] if found else {}


def _mcp_metadata_array(doc,key,*,required=False,minimum=0,maximum=64,item_limit=1024):
    if key not in doc:
        if required:raise McpAuthError('Required MCP OAuth metadata array missing: '+key)
        return None
    value=doc[key]
    if not isinstance(value,list) or not minimum<=len(value)<=maximum or any(not isinstance(v,str) or not re.fullmatch(r'[\x21-\x7e]{1,'+str(item_limit)+r'}',v) for v in value):raise McpAuthError('Invalid MCP OAuth metadata array: '+key)
    if len(set(value))!=len(value):raise McpAuthError('Duplicate MCP OAuth metadata array entries: '+key)
    return value

def _mcp_metadata_bool(doc,key):
    if key not in doc:return False
    if type(doc[key]) is not bool:raise McpAuthError('Invalid MCP OAuth metadata boolean: '+key)
    return doc[key]

def _mcp_scopes(value):
    if not isinstance(value,list) or len(value)>64 or any(not isinstance(v,str) or not re.fullmatch(r'[\x21\x23-\x5B\x5D-\x7E]{1,256}',v) for v in value) or len(set(value))!=len(value):raise McpAuthError('Invalid MCP OAuth scopes.')
    return value

def _mcp_audience_matches(value,expected):
    if isinstance(value,str):return value==expected
    return isinstance(value,list) and 1<=len(value)<=64 and all(isinstance(v,str) and 1<=len(v)<=4096 for v in value) and len(set(value))==len(value) and expected in value

def _mcp_scope_string(value):
    if not isinstance(value,str):raise McpAuthError('Invalid MCP OAuth scope response.')
    return _mcp_scopes(value.split())

def _mcp_authorization_base(raw,local,cancel=None):
    # Strictly no prefilled query, including scope/request/request_uri, encoded
    # aliases, duplicated parameters, and even an empty '?' delimiter.
    if isinstance(raw,str) and '?' in raw:raise McpAuthError('MCP authorization endpoint must not contain prefilled query parameters.')
    u,_,_=_mcp_destination(raw,local,cancel);return u


def discover_mcp_oauth(endpoint,cancel=None,context=None):
    """Explicit discovery only (GET, no credentials or MCP invocation)."""
    resource=_mcp_url(endpoint);local=_mcp_loopback(resource.hostname)
    code,headers,_=_mcp_request(endpoint,local=local,cancel=cancel,context=context,headers_only=True)
    challenge=_mcp_challenge(headers) if code==401 else {}
    advertised=challenge.get('resource_metadata')
    if advertised:
        if not _mcp_same_origin(endpoint,advertised):raise McpAuthError('MCP protected-resource metadata must match the configured origin.')
        candidates=[advertised]
    else:candidates=list(dict.fromkeys([_mcp_well_known(endpoint,'oauth-protected-resource'),urlunsplit((resource.scheme,resource.netloc,'/.well-known/oauth-protected-resource','',''))]))
    metadata=None
    for candidate in candidates:
        code,_,data=_mcp_request(candidate,local=local,cancel=cancel,context=context)
        if code==200:metadata=data;break
        if code!=404:raise McpAuthError('MCP protected-resource metadata request failed.')
    if not metadata or metadata.get('resource')!=endpoint:raise McpAuthError('MCP protected-resource metadata does not match the saved endpoint.')
    issuers=_mcp_metadata_array(metadata,'authorization_servers',required=True,minimum=1,maximum=8,item_limit=4096)
    # User selects the issuer before authorization-server metadata discovery.
    for issuer in issuers:_mcp_url(issuer)
    scopes=_mcp_metadata_array(metadata,'scopes_supported',item_limit=256)
    return {'endpoint':endpoint,'issuers':issuers,'local':local,'required_scopes':_mcp_scope_string(challenge['scope']) if 'scope' in challenge else [],'scopes':_mcp_scopes(scopes or [])}


def discover_mcp_issuer(resource,issuer,cancel=None,context=None):
    if issuer not in resource['issuers']:raise McpAuthError('MCP authorization server was not advertised.')
    if resource['local']!=_mcp_loopback(_mcp_url(resource['endpoint']).hostname):raise McpAuthError('MCP OAuth resource policy mismatch.')
    metadata=None
    for candidate in (_mcp_well_known(issuer,'oauth-authorization-server'),_mcp_well_known(issuer,'openid-configuration',True)):
        code,_,data=_mcp_request(candidate,local=resource['local'],cancel=cancel,context=context)
        if code==200:metadata=data;break
        if code!=404:raise McpAuthError('MCP authorization metadata request failed.')
    if not metadata or metadata.get('issuer')!=issuer:raise McpAuthError('MCP authorization issuer mismatch.')
    pkce=_mcp_metadata_array(metadata,'code_challenge_methods_supported',required=True,minimum=1)
    responses=_mcp_metadata_array(metadata,'response_types_supported',required=True,minimum=1)
    grants=_mcp_metadata_array(metadata,'grant_types_supported',minimum=1)
    methods=_mcp_metadata_array(metadata,'token_endpoint_auth_methods_supported',required=True,minimum=1)
    if 'S256' not in pkce or 'code' not in responses or (grants is not None and 'authorization_code' not in grants):raise McpAuthError('MCP authorization server does not advertise authorization code with S256 PKCE.')
    if 'none' not in methods:raise McpAuthError('MCP authorization server does not explicitly advertise public-client none authentication.')
    issuer_response=_mcp_metadata_bool(metadata,'authorization_response_iss_parameter_supported');cimd=_mcp_metadata_bool(metadata,'client_id_metadata_document_supported')
    endpoints={}
    for key in ('authorization_endpoint','token_endpoint','registration_endpoint','revocation_endpoint'):
        value=metadata.get(key)
        if value is None and key in ('registration_endpoint','revocation_endpoint'):continue
        if key=='authorization_endpoint':_mcp_authorization_base(value,resource['local'],cancel)
        else:_mcp_destination(value,resource['local'],cancel)
        if not _mcp_same_origin(issuer,value):raise McpAuthError('MCP OAuth endpoint is not on the selected issuer origin.')
        endpoints[key]=value
    return {**resource,**endpoints,'issuer':issuer,'issuer_response':issuer_response,'cimd':cimd}


class _McpCallback(http.server.HTTPServer):
    allow_reuse_address=False
    def get_request(self):
        connection,address=super().get_request();connection.settimeout(1.0);return connection,address


class _McpCallbackHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self,*_):pass
    def do_GET(self):
        attempt=self.server.attempt
        result=None;valid=False
        try:
            raw=urlsplit(self.path)
            params=parse_qs(raw.query,strict_parsing=True,max_num_fields=12,keep_blank_values=True)
            correct=not raw.netloc and raw.path==attempt.path and self.headers.get_all('Host')==[attempt.host] and len(self.path)<=8192 and params.get('state')==[attempt.state]
            if correct:
                valid=True
                if any(len(v)!=1 for v in params.values()) or ('iss' in params and params['iss'][0]!=attempt.discovery['issuer']) or (attempt.discovery['issuer_response'] and 'iss' not in params):result=('error','MCP OAuth callback issuer or parameters mismatch.')
                elif 'error' in params:result=('error','MCP OAuth consent denied or authorization failed.')
                elif len(params.get('code',[]))!=1 or not params['code'][0] or len(params['code'][0])>4096:result=('error','Invalid MCP authorization code.')
                else:result=('code',params['code'][0])
        except (ValueError,TypeError):pass
        if valid and attempt.callback is None:attempt.callback=result
        body=b'AccordCode received the response. You can close this tab.' if valid else b'Invalid callback. Return to the authorization tab.'
        try:
            self.send_response(200 if valid else 400);self.send_header('Content-Type','text/plain; charset=utf-8');self.send_header('Cache-Control','no-store');self.send_header('Referrer-Policy','no-referrer');self.send_header('Content-Security-Policy',"default-src 'none'");self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
        except (OSError,ConnectionError):pass


class McpOAuthAttempt:
    def __init__(self,discovery,client_id,scopes,cancel=None,context=None):
        self.discovery=discovery;self.context=context; self.callback=None;self.server=None
        if discovery['local']!=_mcp_loopback(_mcp_url(discovery['endpoint']).hostname):raise McpAuthError('MCP OAuth resource policy mismatch.')
        self.state=secrets.token_urlsafe(32);self.verifier=secrets.token_urlsafe(48)
        self.path='/mcp/oauth/callback/'+hashlib.sha256(discovery['issuer'].encode()).hexdigest()[:16]
        self.scopes=_mcp_scopes(scopes)
        if not set(discovery['required_scopes']).issubset(self.scopes):raise McpAuthError('Requested scopes must include required MCP scopes.')
        if discovery['scopes'] and not set(self.scopes).issubset(set(discovery['scopes'])|set(discovery['required_scopes'])):raise McpAuthError('Requested scope was not advertised.')
        _mcp_authorization_base(discovery['authorization_endpoint'],discovery['local'],cancel)
        try:
            self.server=_McpCallback(('127.0.0.1',0),_McpCallbackHandler);self.server.timeout=0.25;self.server.attempt=self
            self.host=f'127.0.0.1:{self.server.server_port}';self.redirect='http://'+self.host+self.path
            if not client_id:
                registration=discovery.get('registration_endpoint')
                if not registration:raise McpAuthError('Enter your registered public-client ID; registration is not advertised.')
                code,_,data=_mcp_request(registration,'POST',body={'client_name':'AccordCode Desktop','application_type':'native','redirect_uris':[self.redirect],'grant_types':['authorization_code'],'response_types':['code'],'token_endpoint_auth_method':'none'},local=discovery['local'],cancel=cancel,context=context)
                if code not in (200,201) or not data or data.get('client_secret') or data.get('token_endpoint_auth_method')!='none' or _mcp_metadata_array(data,'redirect_uris',required=True,minimum=1,item_limit=4096)!=[self.redirect]:raise McpAuthError('MCP public-client registration failed or returned incompatible redirect/credentials.')
                for key,expected in [('grant_types','authorization_code'),('response_types','code')]:
                    advertised=_mcp_metadata_array(data,key,minimum=1)
                    if advertised is not None and expected not in advertised:raise McpAuthError('MCP public-client registration returned incompatible metadata.')
                client_id=data.get('client_id')
            if not isinstance(client_id,str) or not re.fullmatch(r'[\x21-\x7E]{1,1024}',client_id):raise McpAuthError('Invalid registered MCP public-client ID.')
            if client_id.startswith('https://'):
                if not discovery['cimd']:raise McpAuthError('Issuer does not advertise Client ID Metadata Documents.')
                code,_,document=_mcp_request(client_id,local=discovery['local'],cancel=cancel,context=context)
                if code!=200 or not document or document.get('client_id')!=client_id or document.get('token_endpoint_auth_method')!='none' or 'authorization_code' not in _mcp_metadata_array(document,'grant_types',required=True,minimum=1):raise McpAuthError('Invalid public-client metadata document.')
                if not any(self._registered_redirect(r) for r in _mcp_metadata_array(document,'redirect_uris',required=True,minimum=1,item_limit=4096)):raise McpAuthError('Client metadata redirect does not match the native callback.')
            self.client_id=client_id
            u=_mcp_authorization_base(discovery['authorization_endpoint'],discovery['local'],cancel)
            params={'response_type':'code','client_id':client_id,'redirect_uri':self.redirect,'state':self.state,'code_challenge':base64.urlsafe_b64encode(hashlib.sha256(self.verifier.encode()).digest()).decode().rstrip('='),'code_challenge_method':'S256','resource':discovery['endpoint']}
            if self.scopes:params['scope']=' '.join(self.scopes)
            self.authorization_url=urlunsplit((u.scheme,u.netloc,u.path,urlencode(params),''))
        except BaseException:
            self.close();raise
    def validate_browser_destination(self,cancel=None):
        # Revalidate initial browser destination immediately before external handoff.
        _mcp_authorization_base(self.discovery['authorization_endpoint'],self.discovery['local'],cancel)
        return self.authorization_url
    def _registered_redirect(self,raw):
        try:
            registered=urlsplit(raw);actual=urlsplit(self.redirect)
            return registered.scheme==actual.scheme and registered.hostname==actual.hostname and registered.path==actual.path and not registered.query and not registered.fragment and registered.username is None and registered.password is None and (registered.port is None or registered.port==actual.port)
        except ValueError:return False
    def close(self):
        if self.server:self.server.server_close();self.server=None
        self.state='';self.verifier=''
    def finish(self,cancel=None,timeout=180):
        try:
            deadline=time.monotonic()+timeout
            while self.callback is None:
                _mcp_cancel(cancel)
                if time.monotonic()>=deadline:raise McpAuthError('MCP OAuth callback expired.')
                self.server.handle_request()
            _mcp_cancel(cancel);status,value=self.callback
            if status!='code':raise McpAuthError(value)
            code,_,data=_mcp_request(self.discovery['token_endpoint'],'POST',form={'grant_type':'authorization_code','code':value,'redirect_uri':self.redirect,'client_id':self.client_id,'code_verifier':self.verifier,'resource':self.discovery['endpoint']},local=self.discovery['local'],cancel=cancel,context=self.context)
            _mcp_cancel(cancel)
            if code!=200 or not data or str(data.get('token_type','')).lower()!='bearer':raise McpAuthError('MCP authorization-code exchange rejected.')
            token=data.get('access_token');refresh=data.get('refresh_token');expiry=data.get('expires_in')
            if not isinstance(token,str) or not re.fullmatch(r'[A-Za-z0-9._~+/=-]{16,6144}',token) or (refresh is not None and (not isinstance(refresh,str) or not re.fullmatch(r'[A-Za-z0-9._~+/=-]{16,6144}',refresh))):raise McpAuthError('Invalid MCP OAuth token response.')
            if type(expiry) is not int or not 6<=expiry<=31536000:raise McpAuthError('MCP OAuth response lacks a usable expiry.')
            for key in ('resource','audience','aud'):
                if key in data and not _mcp_audience_matches(data[key],self.discovery['endpoint']):raise McpAuthError('MCP OAuth response audience mismatch.')
            if self.scopes and 'scope' in data and not set(_mcp_scope_string(data['scope'])).issubset(self.scopes):raise McpAuthError('MCP OAuth response granted unexpected scope.')
            # Negative-only check on JWT claims; the resource server validates signature/audience.
            parts=token.split('.')
            if len(parts)==3:
                try: claims=json.loads(base64.urlsafe_b64decode(parts[1]+'='*(-len(parts[1])%4)))
                except (ValueError,UnicodeError):claims={}
                if isinstance(claims,dict):
                    aud=claims.get('aud');iss=claims.get('iss')
                    if ('aud' in claims and not _mcp_audience_matches(aud,self.discovery['endpoint'])) or (iss is not None and iss!=self.discovery['issuer']):raise McpAuthError('MCP OAuth token audience or issuer mismatch.')
                    if type(claims.get('exp')) is int:expiry=min(expiry,claims['exp']-int(time.time()))
            if expiry<=5:raise McpAuthError('MCP OAuth token already expired.')
            return {'kind':'oauth','access_token':token,'refresh_token':refresh,'resource':self.discovery['endpoint'],'issuer':self.discovery['issuer'],'client_id':self.client_id,'expires_at':int(time.time())+expiry,'revocation_endpoint':self.discovery.get('revocation_endpoint'),'token_endpoint':self.discovery['token_endpoint'],'scopes':_mcp_scope_string(data['scope']) if 'scope' in data else (self.scopes or None)}
        finally:self.close()
