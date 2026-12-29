"""Private subprocess boundary for the GTK host; never expose it to WebKit."""
import json
import os
from pathlib import Path
import queue
import re
import selectors
import subprocess
import threading
import time

CLIENTS = {
    "codex": ("Codex CLI", "codex login"),
    "claude": ("Claude Code", "claude auth login"),
    "opencode": ("OpenCode", "opencode auth login"),
}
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
