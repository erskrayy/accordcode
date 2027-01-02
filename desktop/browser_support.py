"""Private, bounded transport for the isolated native browser (Linux only)."""
import ipaddress
import json
import os
import re
import select
import socket
import socketserver
import struct
import tempfile
import threading
import time
from pathlib import Path
from urllib.parse import unquote, urlsplit, urlunsplit

MAX_REQUEST = 8192
MAX_RESPONSE = 65536
REQUEST_TIMEOUT = 75
HOST = re.compile(r"(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", re.I)
PRIVATE_SUFFIX = (".localhost", ".local", ".internal", ".lan", ".home", ".test", ".invalid")
SENSITIVE = re.compile(r"(?:^|[/.?=_-])(?:login|signin|sign-in|oauth2?|auth|authorize|password|reset-password|secret|token|payment|checkout|billing|2fa|mfa|captcha|account|accounts)(?:$|[/.?=_-])", re.I)


def public_hostname(raw):
    """No literal addresses, single labels, local DNS names, Unicode or trailing dots."""
    if not isinstance(raw, str) or not raw.isascii() or not HOST.fullmatch(raw):
        raise ValueError("A public DNS hostname is required")
    host = raw.lower()
    if host.endswith(PRIVATE_SUFFIX):
        raise ValueError("Local/private hostnames are not allowed")
    try:
        ipaddress.ip_address(host)
    except ValueError:
        # Legacy numeric IPv4 spellings (including hex/octal) must not be interpreted by resolver.
        if all(re.fullmatch(r"(?:0x[0-9a-f]+|[0-9]+)", part) for part in host.split(".")):
            raise ValueError("IP literals are not allowed")
    else:
        raise ValueError("IP literals are not allowed")
    return host


def sensitive_url(host, path):
    # Decode percent-escapes before checking private/authentication route names.
    for _ in range(3):
        path = unquote(path)
    return bool(SENSITIVE.search(host + path))


def public_url(raw, *, agent=False):
    """Strict public HTTPS URL policy. User may navigate manually; assistant gets no auth URL."""
    if (not isinstance(raw, str) or not 1 <= len(raw) <= 4096 or
            not raw.isascii() or any(ord(c) < 33 or ord(c) == 127 for c in raw) or "\\" in raw):
        raise ValueError("Invalid browser URL")
    url = urlsplit(raw)
    if url.scheme != "https" or not url.netloc or url.username is not None or url.password is not None:
        raise ValueError("Only public HTTPS pages are supported")
    host = public_hostname(url.hostname)
    if url.port not in (None, 443) or url.netloc.lower() not in (host, host + ":443"):
        raise ValueError("Only standard HTTPS port 443 is allowed")
    if agent and (url.query or url.fragment or sensitive_url(host, url.path)):
        raise ValueError("Assistant navigation to credential-like or parameterized URLs is not allowed")
    return urlunsplit(("https", host, url.path or "/", url.query, url.fragment))


def origin(raw):
    return urlsplit(public_url(raw)).hostname


def shareable(raw):
    try:
        public_url(raw, agent=True)
        return True
    except (ValueError, TypeError):
        return False


def safe_display_url(raw):
    try:
        url = urlsplit(public_url(raw))
    except (ValueError, TypeError):
        return ""
    # No query/fragments from user navigation, even if a page includes them in its own label.
    return urlunsplit(("https", url.hostname, url.path or "/", "", "")) if not sensitive_url(url.hostname, url.path) else "https://" + url.hostname + "/[private]"


def redact_text(raw, limit=12000):
    if not isinstance(raw, str):
        return ""
    raw = re.sub(r"[\x00-\x09\x0b-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]", " ", raw[:limit * 2])
    raw = re.sub(r"https?://[^\s<>'\"]+", lambda m: safe_display_url(m.group()) or "[URL]", raw)
    # Defense in depth: no form values are read. Mask recognizable credentials/OTP in visible text too.
    raw = re.sub(r"(?im)\b(?:api[ _-]?key|password|secret|(?:access|refresh|session|bearer)[ _-]?token|verification[ _-]?code|one[ _-]?time[ _-]?code)\b\s*[:=]\s*[^\n]+", "[private]", raw)
    raw = re.sub(r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b|\b[A-Fa-f0-9]{32,}\b|\b[A-Za-z0-9_-]{48,}\b", "[private]", raw)
    return raw[:limit]


def parse_request(value):
    """Reject arbitrary commands, JS, selectors, text input or credentials."""
    if not isinstance(value, dict) or not isinstance(value.get("action"), str):
        raise ValueError("Invalid browser action")
    action = value["action"]
    fields = {
        "read": {"action"}, "back": {"action"}, "forward": {"action"},
        "reload": {"action"}, "navigate": {"action", "url"},
        "click": {"action", "snapshot", "id"}, "scroll": {"action", "direction"},
    }.get(action)
    if fields is None or set(value) != fields:
        raise ValueError("Unexpected browser action or arguments")
    if action == "navigate":
        return {"action": action, "url": public_url(value["url"], agent=True)}
    if action == "click":
        if (not isinstance(value["snapshot"], str) or not re.fullmatch(r"[a-f0-9]{32}", value["snapshot"]) or
                type(value["id"]) is not int or not 1 <= value["id"] <= 120):
            raise ValueError("Click requires exact latest snapshot and element ID")
    if action == "scroll" and value["direction"] not in ("up", "down"):
        raise ValueError("Scroll must be up or down")
    return value


def global_address(raw):
    address = ipaddress.ip_address(raw)
    if getattr(address, "ipv4_mapped", None) is not None:
        address = address.ipv4_mapped
    return (address.is_global and not address.is_multicast and not address.is_reserved and
            not address.is_loopback and not address.is_link_local and not address.is_unspecified)


def connect_public(host, port=443):
    """Resolve once; pin each actual TCP connect to a vetted sockaddr. No DNS re-resolution."""
    host = public_hostname(host)
    if port != 443:
        raise ValueError("Only port 443")
    records = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM, proto=socket.IPPROTO_TCP)
    if not records or any(not global_address(r[4][0]) for r in records):
        raise ValueError("Destination resolves to non-public IP")
    for family, socktype, proto, _, addr in records[:16]:
        target = socket.socket(family, socktype, proto)
        try:
            target.settimeout(8)
            target.connect(addr)
            if not global_address(target.getpeername()[0]):
                raise ValueError("Connected IP is not public")
            target.settimeout(20)
            return target
        except (OSError, ValueError):
            target.close()
    raise OSError("Unable to reach public host")


class _TunnelHandler(socketserver.StreamRequestHandler):
    """TLS CONNECT only. Never decrypt, inspect or log HTTPS content."""
    def setup(self):
        super().setup()
        self.connection.settimeout(5)

    def handle(self):
        if not self.server.slots.acquire(blocking=False):
            return
        try:
            header = self.rfile.readline(MAX_REQUEST + 1)
            match = re.fullmatch(rb"CONNECT ([a-z0-9.-]+):443 HTTP/1\.[01]\r?\n", header, re.I)
            if not match:
                self.wfile.write(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                return
            total = len(header)
            while True:
                line = self.rfile.readline(MAX_REQUEST + 1)
                total += len(line)
                if total > MAX_REQUEST or not line:
                    return
                if line in (b"\r\n", b"\n"):
                    break
            host = match[1].decode("ascii")
            try:
                target = connect_public(host)
            except (OSError, ValueError):
                self.wfile.write(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                return
            with target:
                self.connection.settimeout(20)
                self.wfile.write(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                # WebKit sends its TLS ClientHello only after the CONNECT response.
                while not self.server.closed.is_set():
                    peers = [self.connection, target]
                    ready, _, _ = select.select(peers, [], [], 30)
                    if not ready:
                        return
                    for incoming in ready:
                        data = incoming.recv(65536)
                        if not data:
                            return
                        outgoing = target if incoming is self.connection else self.connection
                        outgoing.sendall(data)
        except (OSError, ValueError):
            return
        finally:
            self.server.slots.release()


class PublicProxy(socketserver.ThreadingTCPServer):
    daemon_threads = True
    allow_reuse_address = False

    def __init__(self):
        self.slots = threading.BoundedSemaphore(32)
        self.closed = threading.Event()
        super().__init__(("127.0.0.1", 0), _TunnelHandler)
        self.worker = threading.Thread(target=self.serve_forever, kwargs={"poll_interval": .2}, daemon=True)
        self.worker.start()

    @property
    def uri(self):
        return "http://127.0.0.1:" + str(self.server_address[1])

    def stop(self):
        self.closed.set()
        self.shutdown()
        self.server_close()


class BrowserRequest:
    """One bounded action; cancellation invalidates UI approval before dispatch."""
    def __init__(self, value):
        self.value = value
        self.done = threading.Event()
        self.cancelled = threading.Event()
        self.result = None
        self.abort_ui = None
        self.deadline = time.monotonic() + REQUEST_TIMEOUT

    def alive(self):
        return not self.cancelled.is_set() and time.monotonic() < self.deadline

    def finish(self, result):
        if not self.done.is_set() and self.alive():
            self.result = result
            self.done.set()


class BrowserEndpoint:
    """Only the exact trusted Rust server process may enter this per-workspace channel."""
    def __init__(self, dispatch, schedule):
        self.dispatch = dispatch
        self.schedule = schedule
        self.pid = None
        self.closed = threading.Event()
        self.directory = tempfile.TemporaryDirectory(prefix="accord-browser-", dir="/tmp")
        self.path = str(Path(self.directory.name) / "control.sock")
        try:
            self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self.socket.bind(self.path)
            os.chmod(self.path, 0o600)
            self.socket.listen(2)
            self.socket.settimeout(.4)
        except OSError:
            if hasattr(self, "socket"):
                self.socket.close()
            self.directory.cleanup()
            raise
        self.thread = threading.Thread(target=self._serve, daemon=True)
        self.thread.start()

    def _serve(self):
        while not self.closed.is_set():
            try:
                conn, _ = self.socket.accept()
            except TimeoutError:
                continue
            except OSError:
                return
            with conn:
                try:
                    pid, uid, _gid = struct.unpack("3i", conn.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
                    if not self.pid or pid != self.pid or uid != os.getuid():
                        continue
                    conn.settimeout(4)
                    # One line, one request. No read side-channel or reusable credentials.
                    content = bytearray()
                    while b"\n" not in content:
                        chunk = conn.recv(4096)
                        if not chunk:
                            break
                        content.extend(chunk)
                        if len(content) > MAX_REQUEST:
                            raise ValueError("Request too large")
                    if not content.endswith(b"\n") or content.count(b"\n") != 1:
                        raise ValueError("Invalid browser request")
                    value = parse_request(json.loads(content))
                    request = BrowserRequest(value)
                    self.schedule(self.dispatch, request)
                    while not request.done.is_set() and request.alive() and not self.closed.is_set():
                        ready, _, _ = select.select([conn], [], [], .15)
                        if ready:
                            # EOF or extra bytes cancel. Never accept another request on this socket.
                            break
                    if not request.done.is_set():
                        request.cancelled.set()
                        if request.abort_ui:
                            self.schedule(request.abort_ui)
                        continue
                    result = json.dumps(request.result, ensure_ascii=False).encode("utf-8")
                    if len(result) > MAX_RESPONSE:
                        result = b'{"ok":false,"error":"Browser result exceeded limit"}'
                    conn.sendall(result + b"\n")
                except (OSError, ValueError, UnicodeError, json.JSONDecodeError):
                    try:
                        conn.sendall(b'{"ok":false,"error":"Invalid or unavailable browser action"}\n')
                    except OSError:
                        pass

    def stop(self):
        self.closed.set()
        self.socket.close()
        self.directory.cleanup()
