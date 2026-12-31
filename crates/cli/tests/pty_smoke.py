#!/usr/bin/env python3
"""PTY smoke: ACCORDCODE_BIN=/path/to/accordcode python3 crates/cli/tests/pty_smoke.py."""
import os
import fcntl
import struct
import termios
import pty
import select
import signal
import subprocess
import tempfile
import time

binary = os.environ.get("ACCORDCODE_BIN", "target/debug/accordcode")
binary = os.path.abspath(binary)
with tempfile.TemporaryDirectory(prefix="accordcode-pty-") as temp:
    os.chmod(temp, 0o700)
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 120, 0, 0))
    env = dict(os.environ, HOME=temp, XDG_CONFIG_HOME=temp, XDG_DATA_HOME=temp,
               ACCORDCODE_STORAGE=os.path.join(temp, "storage"), TERM="xterm-256color")
    for key in ("DBUS_SESSION_BUS_ADDRESS", "WAYLAND_DISPLAY", "DISPLAY"):
        env.pop(key, None)
    process = subprocess.Popen([binary, "--cwd", temp], stdin=slave, stdout=slave,
                               stderr=slave, env=env, start_new_session=True)
    os.close(slave)
    output = bytearray()
    try:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and b"Trust" not in output and process.poll() is None:
            if select.select([master], [], [], 0.1)[0]:
                try:
                    output.extend(os.read(master, 65536))
                except OSError:
                    break
        if b"Trust" not in output:
            raise AssertionError(f"Trust prompt missing; exit={process.poll()} output={bytes(output[-1000:])!r}")
        os.write(master, b"\r")
        time.sleep(0.2)
        os.write(master, b"\x1bOP")  # F1 opens chat without a configured provider.
        chat_output = bytearray()
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and b"Ask anything" not in chat_output and process.poll() is None:
            if select.select([master], [], [], 0.1)[0]:
                try:
                    chat_output.extend(os.read(master, 65536))
                except OSError:
                    break
        if b"Ask anything" not in chat_output:
            raise AssertionError(f"Chat did not open; output={bytes(chat_output[-1500:])!r}")
        os.write(master, b"draft\x03")
        process.wait(timeout=5)
        if process.returncode != 0:
            raise AssertionError(f"Ctrl+C exit={process.returncode}")
        print("PTY trust, chat, draft and Ctrl+C: OK")
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
        os.close(master)
