#!/usr/bin/env python3
"""Private stdio-only PTY transport for one original managed guest harness."""
from __future__ import annotations

import argparse
import base64
import binascii
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import sys
import termios
import time

import harness

MAX_FRAME = 96 * 1024
MAX_INPUT = 64 * 1024
MAX_QUEUE = 1024 * 1024
CHUNK = 8192
SESSION_MAX = 24 * 60 * 60


def dimension(n, name):
    if isinstance(n, bool) or not isinstance(n, int) or not 1 <= n <= 500:
        raise RuntimeError(f"Invalid terminal {name} (1–500)")
    return n


def resize(fd, rows, cols):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", dimension(rows, "rows"),
                                                  dimension(cols, "columns"), 0, 0))


def packet(kind, **fields):
    return (json.dumps({"type": kind, **fields}, separators=(",", ":")) + "\n").encode()


def decode(line):
    if len(line) > MAX_FRAME:
        raise RuntimeError("Oversized terminal frame")
    obj = json.loads(line)
    if not isinstance(obj, dict):
        raise RuntimeError("Invalid terminal frame")
    kind = obj.get("type")
    if kind == "input" and set(obj) == {"type", "data"}:
        encoded = obj["data"]
        if not isinstance(encoded, str):
            raise RuntimeError("Invalid terminal input")
        data = base64.b64decode(encoded, validate=True)
        if not data or len(data) > MAX_INPUT:
            raise RuntimeError("Invalid terminal input size")
        return kind, data
    if kind == "resize" and set(obj) == {"type", "rows", "cols"}:
        return kind, (dimension(obj["rows"], "rows"), dimension(obj["cols"], "columns"))
    if kind == "cancel" and set(obj) == {"type"}:
        return kind, None
    raise RuntimeError("Unsupported terminal frame")


def signal_session(pid, sig):
    # PTY fork creates a new session. Signal only processes in that session
    # belonging to our guest UID, including child job-control process groups.
    # Do not signal unrelated sessions, global process names, or system tasks.
    try:
        session = os.getsid(pid)
    except ProcessLookupError:
        return
    if session != pid:
        return
    for entry in Path("/proc").iterdir():
        if not entry.name.isdigit() or entry.name == str(os.getpid()):
            continue
        try:
            if entry.stat().st_uid == os.getuid() and os.getsid(int(entry.name)) == session:
                os.kill(int(entry.name), sig)
        except (OSError, ValueError):
            continue


def reap(pid, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        try:
            got, status = os.waitpid(pid, os.WNOHANG)
        except ChildProcessError:
            return None
        if got:
            return status
        time.sleep(0.02)
    return None


def cleanup(pid, master):
    # Give normal CLI teardown a short chance before killing its terminal session.
    signal_session(pid, signal.SIGHUP)
    signal_session(pid, signal.SIGTERM)
    end = time.monotonic() + 0.4
    while time.monotonic() < end:
        time.sleep(0.02)
    signal_session(pid, signal.SIGKILL)
    try:
        os.close(master)
    except OSError:
        pass
    return reap(pid, 1.0)


def serve(client, action, project, rows, cols):
    root = Path.home() / ".local/share/accordcode-harnesses"
    bindir = Path.home() / ".local/bin"
    if not harness.status(root, bindir, client)["launch_ready"]:
        raise RuntimeError("Harness must be managed and meet guest memory requirements")
    # Validate before fork; child repeats these constraints in harness.run_cli.
    projects = Path.home() / "Projects"
    cwd = projects / project
    if not harness.PROJECT.fullmatch(project) or projects.resolve() != projects or cwd.resolve() != cwd or not cwd.is_dir():
        raise RuntimeError("Choose an existing non-symlink project directory")
    # Set initial winsize before the native program observes terminal dimensions.
    read_sync, write_sync = os.pipe()
    pid, master = pty.fork()
    if pid == 0:
        os.close(write_sync)
        try:
            if os.read(read_sync, 1) != b"1":
                os._exit(1)
            os.close(read_sync)
            # The Android terminal renderer should implement xterm escapes.
            os.environ["TERM"] = "xterm-256color"
            os.environ["COLORTERM"] = "truecolor"
            harness.run_cli(root, bindir, client, project, action == "login")
        except (RuntimeError, OSError):
            # No traceback or credential-bearing command arguments.
            os.write(2, b"Could not start the native guest harness.\r\n")
        os._exit(1)

    os.close(read_sync)
    stop = False
    def stopped(*_):
        nonlocal stop
        stop = True
    signals = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
    for sig in signals:
        signal.signal(sig, stopped)
    pending = bytearray()
    inbound = bytearray()
    outbound = bytearray(packet("ready", client=client, action=action))
    deadline = time.monotonic() + SESSION_MAX
    eof = False
    child_dead = False
    status = None
    exit_deadline = None
    try:
        resize(master, rows, cols)
        os.write(write_sync, b"1")
        os.close(write_sync)
        write_sync = -1
        for fd in (0, 1, master):
            os.set_blocking(fd, False)
        while not stop:
            now = time.monotonic()
            if now >= deadline:
                break
            if not child_dead:
                # Inspect child without reaping so cleanup can still address its
                # original session until all remaining terminal jobs terminate.
                info = os.waitid(os.P_PID, pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
                if info:
                    child_dead = True
                    status = info.si_status if info.si_code == os.CLD_EXITED else 128 + info.si_status
                    exit_deadline = now + 2
            if child_dead and (eof or now >= exit_deadline):
                if not pending:
                    outbound.extend(packet("exit", code=status))
                    # Flush bounded output then end; a blocked peer cannot keep
                    # the child or transport alive indefinitely.
                    end = now + 2
                    while outbound and time.monotonic() < end:
                        if select.select([], [1], [], 0.1)[1]:
                            del outbound[:os.write(1, outbound[:CHUNK])]
                    break
                pending.clear()
            r = [0]
            if not eof and len(outbound) < MAX_QUEUE - 2 * CHUNK:
                r.append(master)
            w = ([1] if outbound else []) + ([master] if pending and not eof and not child_dead else [])
            readable, writable, _ = select.select(r, w, [], 0.1)
            if 0 in readable:
                piece = os.read(0, CHUNK)
                if not piece:
                    break  # disconnected: no persistent shell or session
                inbound.extend(piece)
                while b"\n" in inbound:
                    line, _, suffix = inbound.partition(b"\n")
                    inbound = bytearray(suffix)
                    kind, value = decode(line)
                    if kind == "cancel":
                        stop = True
                        break
                    if child_dead:
                        continue
                    if kind == "resize":
                        resize(master, *value)
                    else:
                        if len(pending) + len(value) > MAX_QUEUE:
                            raise RuntimeError("Terminal input queue exceeded")
                        pending.extend(value)
                if len(inbound) > MAX_FRAME:
                    raise RuntimeError("Oversized terminal frame")
            if stop:
                break
            if master in readable:
                try:
                    data = os.read(master, CHUNK)
                except OSError as exc:
                    if exc.errno != errno.EIO:
                        raise
                    data = b""
                if not data:
                    eof = True
                else:
                    outbound.extend(packet("output", data=base64.b64encode(data).decode("ascii")))
            if master in writable:
                try:
                    del pending[:os.write(master, pending[:CHUNK])]
                except OSError as exc:
                    if exc.errno != errno.EIO:
                        raise
                    pending.clear()
            if 1 in writable:
                del outbound[:os.write(1, outbound[:CHUNK])]
    finally:
        if write_sync >= 0:
            os.close(write_sync)
        cleanup(pid, master)


def main():
    os.umask(0o077)
    if os.getuid() == 0:
        raise RuntimeError("Do not run a harness PTY as root")
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("action", choices=("login", "run"))
    p.add_argument("client", choices=harness.CLIENTS)
    p.add_argument("--project", required=True)
    p.add_argument("--rows", type=int, default=24)
    p.add_argument("--cols", type=int, default=80)
    a = p.parse_args()
    if os.isatty(0) or os.isatty(1):
        raise RuntimeError("PTY transport needs private framed stdio pipes, not a human terminal")
    serve(a.client, a.action, a.project, dimension(a.rows, "rows"), dimension(a.cols, "columns"))


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, OSError, ValueError, binascii.Error, ChildProcessError, json.JSONDecodeError):
        # Do not print raw frames, output, provider secrets or tracebacks.
        print("Guest harness terminal closed or invalid request.", file=sys.stderr)
        sys.exit(1)
