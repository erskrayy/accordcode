import base64
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time
import unittest

import harness_pty


class TerminalTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.home = Path(self.temp.name)
        self.project = self.home / "Projects/default"
        self.project.mkdir(parents=True)
        self.bin = self.home / ".local/bin"
        self.bin.mkdir(parents=True)
        generation = self.home / (".local/share/accordcode-harnesses/opencode/1.2.3-" + "a"*64)
        generation.mkdir(parents=True)
        executable = generation / "opencode"
        executable.write_text("""#!/bin/sh
test -t 0 && test -t 1 || exit 17
printf '%s\\n' "$$" > fixture.pid
printf 'TTY_OK:%s:%s\\n' "$(pwd)" "$*"
printf 'INITIAL:'
stty size
read -r line
printf 'INPUT:%s\\n' "$line"
printf 'RESIZED:'
stty size
case "$line" in
    hold) sleep 300 & child=$!; printf "%s\\n" "$child" > fixture.child; wait "$child" ;;
esac
""")
        executable.chmod(0o700)
        receipt = {"client": "opencode", "version": "1.2.3", "sha256": "a"*64, "provenance": "fixture"}
        (generation / "accordcode-receipt.json").write_text(json.dumps(receipt))
        (self.bin / "opencode").symlink_to(executable)

    def launch(self, action="run", project="default"):
        env = dict(os.environ, HOME=str(self.home))
        p = subprocess.Popen([sys.executable, str(Path(harness_pty.__file__)), action, "opencode",
                              "--project", project, "--rows", "31", "--cols", "102"],
                             env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, bufsize=0)
        self.addCleanup(self.close, p)
        self.pending = bytearray()
        return p

    def close(self, p):
        if p.poll() is None:
            p.terminate()
            try:
                p.wait(timeout=4)
            except subprocess.TimeoutExpired:
                p.kill()
                p.wait()
        for f in (p.stdin, p.stdout, p.stderr):
            if f and not f.closed:
                f.close()

    def send(self, p, kind, **fields):
        p.stdin.write((json.dumps({"type": kind, **fields}) + "\n").encode())

    def read_frame(self, p, deadline):
        while b"\n" not in self.pending:
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([p.stdout], [], [], remaining)[0]:
                self.fail("PTY frame timeout")
            data = os.read(p.stdout.fileno(), 65536)
            if not data:
                self.fail("PTY unexpectedly disconnected")
            self.pending.extend(data)
        line, _, rest = self.pending.partition(b"\n")
        self.pending = bytearray(rest)
        return json.loads(line)

    def until_output(self, p, wanted):
        data = b""
        deadline = time.monotonic() + 5
        while wanted not in data:
            frame = self.read_frame(p, deadline)
            if frame["type"] == "output":
                data += base64.b64decode(frame["data"])
            elif frame["type"] == "exit":
                self.fail("CLI exited early")
        return data

    def wait_dead(self, pid):
        for _ in range(50):
            try:
                stat = Path(f"/proc/{pid}/stat").read_text().split(") ", 1)[1]
                if stat.startswith("Z "):
                    return
            except FileNotFoundError:
                return
            time.sleep(0.05)
        self.fail("Vendor fixture process survived transport close")

    def test_run_interactive_resize_and_exit(self):
        p = self.launch()
        first = self.read_frame(p, time.monotonic() + 5)
        self.assertEqual(first["type"], "ready")
        self.assertIn(b"TTY_OK:", self.until_output(p, b"31 102"))
        self.send(p, "resize", rows=42, cols=120)
        self.send(p, "input", data=base64.b64encode(b"hello\n").decode())
        output = self.until_output(p, b"42 120")
        self.assertIn(b"INPUT:hello", output)
        frame = self.read_frame(p, time.monotonic() + 5)
        self.assertEqual(frame, {"type": "exit", "code": 0})
        self.assertEqual(p.wait(timeout=4), 0)

    def test_login_native_arguments(self):
        p = self.launch("login")
        data = self.until_output(p, b"31 102")
        self.assertIn(b":auth login", data)
        self.send(p, "input", data=base64.b64encode(b"done\n").decode())
        self.assertEqual(p.wait(timeout=5), 0)

    def test_cancel_terminates_session(self):
        p = self.launch()
        self.until_output(p, b"31 102")
        pid = int((self.project / "fixture.pid").read_text())
        self.send(p, "input", data=base64.b64encode(b"hold\n").decode())
        self.until_output(p, b"INPUT:hold")
        deadline = time.monotonic() + 2
        while not (self.project / "fixture.child").exists() and time.monotonic() < deadline:
            time.sleep(0.02)
        child = int((self.project / "fixture.child").read_text())
        self.send(p, "cancel")
        self.assertEqual(p.wait(timeout=4), 0)
        self.wait_dead(pid)
        self.wait_dead(child)

    def test_disconnect_terminates_session(self):
        p = self.launch()
        self.until_output(p, b"31 102")
        pid = int((self.project / "fixture.pid").read_text())
        p.stdin.close()
        self.assertEqual(p.wait(timeout=4), 0)
        self.wait_dead(pid)

    def test_unknown_frame_closes_session(self):
        p = self.launch()
        self.until_output(p, b"31 102")
        pid = int((self.project / "fixture.pid").read_text())
        self.send(p, "exec", command="/bin/sh")
        self.assertNotEqual(p.wait(timeout=4), 0)
        self.wait_dead(pid)

    def test_project_traversal_refused(self):
        p = self.launch(project="../")
        self.assertNotEqual(p.wait(timeout=4), 0)
        self.assertFalse((self.project / "fixture.pid").exists())

    def test_input_and_size_bounds(self):
        for frame in (b'{"type":"resize","rows":100000,"cols":80}',
                      b'{"type":"input","data":"not-base64!"}',
                      b'{"type":"input","data":""}',
                      b'{"type":"cancel","extra":true}'):
            with self.assertRaises((RuntimeError, ValueError)):
                harness_pty.decode(frame)


if __name__ == "__main__":
    unittest.main()
