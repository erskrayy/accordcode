"""Guest progress sanitization and same-instance worker handoff fixture tests."""
import ast
import contextlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import bootstrap

SOURCE = Path(__file__).with_name("provision.sh").read_text()
APT = SOURCE.split("<<'ACCORD_APT_PROGRESS_PY'\n", 1)[1].split("\nACCORD_APT_PROGRESS_PY", 1)[0]


class ProgressTest(unittest.TestCase):
    def test_apt_percent_only(self):
        tree = ast.parse(APT)
        parser = next(x for x in tree.body if isinstance(x, ast.FunctionDef) and x.name == "parse_apt_percent")
        scope = {"re": re}
        exec(compile(ast.Module(body=[parser], type_ignores=[]), "<apt-percent>", "exec"), scope)
        parse = scope["parse_apt_percent"]
        for line, expected in (
            (b"pmstatus:libgtk-4-1:arm64:42.34:Unpacking sensitive path", 42),
            (b"pmstatus:dpkg-exec:0.0000:Running dpkg", 0),
            (b"pmstatus:git:100.00:Installed", 100),
            (b"dlstatus:git:100:Downloaded", None),
            (b"pmerror:package:50:raw error text", None),
            (b"pmstatus:package:999:bad", None),
            (b"pmstatus:package:-1:bad", None),
        ):
            with self.subTest(line=line):
                self.assertEqual(parse(line), expected)

    def test_apt_supervisor_real_pipe(self):
        # Run the actual embedded supervisor with a fake local apt child that
        # writes the documented status-fd format. No OS package install occurs.
        with tempfile.TemporaryDirectory() as tmp:
            capture = Path(tmp)/"wire.jsonl"
            orig_popen, orig_open = subprocess.Popen, os.open

            def fake_popen(command, **kwargs):
                self.assertIn("/usr/bin/unshare", command)
                self.assertIn("--net", command)
                self.assertIn("2700s", command)
                fd = kwargs["pass_fds"][0]
                self.assertIn(f"APT::Status-Fd={fd}", command)
                code = ("import os,sys,time;fd=int(sys.argv[1]);"
                        "os.write(fd,b'pmstatus:libc6:arm64:19.2:private output\\n');"
                        "time.sleep(1.1);"
                        "os.write(fd,b'pmstatus:git:75.8:another secret\\n');"
                        "time.sleep(0.2)")
                return orig_popen([sys.executable, "-c", code, str(fd)], **kwargs)

            def fake_open(path, flags, *args, **kwargs):
                if str(path) == "/dev/virtio-ports/accordcode.bootstrap":
                    return orig_open(capture, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
                return orig_open(path, flags, *args, **kwargs)

            with patch.object(subprocess, "Popen", side_effect=fake_popen), \
                    patch.object(os, "open", side_effect=fake_open), \
                    patch.object(sys, "argv", ["apt-supervisor", "--no-install-recommends", "--", "/fixture.deb"]):
                with self.assertRaises(SystemExit) as stopped:
                    exec(compile(APT, "<apt-supervisor>", "exec"), {"__name__": "__main__"})
                self.assertEqual(stopped.exception.code, 0)
            messages = [json.loads(line) for line in capture.read_text().splitlines()]
            self.assertEqual([m["done"] for m in messages if "done" in m], [19, 75, 100])
            self.assertTrue(all(m["phase"] == "installing-packages" for m in messages))
            self.assertNotIn("private", capture.read_text())
            self.assertNotIn("secret", capture.read_text())

    def test_wire_status(self):
        r, w = os.pipe()
        try:
            bootstrap.status(w, "progress", phase="starting-keyring")
            bootstrap.status(w, "failed", phase="starting-keyring", code="keyring")
            with self.assertRaises(ValueError):
                bootstrap.status(w, "failed", code="raw secret error")
            with self.assertRaises(ValueError):
                bootstrap.status(w, "progress", phase="raw command output")
            os.close(w)
            w = None
            data = os.read(r, 1024)
            self.assertEqual([json.loads(line) for line in data.splitlines()], [
                {"version": 1, "status": "progress", "phase": "starting-keyring"},
                {"version": 1, "status": "failed", "phase": "starting-keyring", "code": "keyring"},
            ])
        finally:
            os.close(r)
            if w is not None:
                os.close(w)

    def test_keyring_error_sanitized(self):
        req = {"project": "Fixture", "keyring": "a"*64, "token": "b"*64, "version": 1}
        out = io.StringIO()
        with patch.object(bootstrap, "workspace", return_value=Path("/fixture")), \
                patch.object(bootstrap, "sandbox_check"), \
                patch.object(bootstrap, "activate_keyring", side_effect=ValueError("secret-bearing exception")), \
                contextlib.redirect_stdout(out):
            with self.assertRaises(bootstrap.StartupFailure) as error:
                bootstrap.run_api(req)
        self.assertEqual(error.exception.code, "keyring")
        self.assertEqual(out.getvalue(), "progress:configuring-engine\nprogress:starting-keyring\n")


class WorkerHandoffTest(unittest.TestCase):
    def test_cached_launcher_handoff(self):
        # Substitute only guest filesystem paths and guest command observations.
        # The old parent mounts CIDATA, invokes provision.sh, then unmounts it;
        # the queued worker must mount again only after parent job completion.
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            seed, commands, log = base/"seed", base/"bin", base/"commands"
            seed.mkdir()
            commands.mkdir()
            launcher = base/"worker-launcher"
            marker = base/"marker"
            engine, unit = base/"engine", base/"runtime.service"
            installed_bootstrap = base/"installed-bootstrap.py"
            installed_harness=base/"installed-harness"
            source = (SOURCE.replace("/run/accord-seed", str(seed))
                      .replace("/run/accordcode-provision-worker-launcher", str(launcher))
                      .replace("/var/lib/accordcode-embedded/provisioned-v1", str(marker))
                      .replace("/usr/local/bin/accordcode", str(engine))
                      .replace("/etc/systemd/system/accordcode-embedded.service", str(unit))
                      .replace("/usr/local/lib/accordcode-embedded/bootstrap.py", str(installed_bootstrap))
                      .replace("local installed=/usr/local/lib/accordcode name",f"local installed={installed_harness} name")
                      .replace("/dev/virtio-ports/accordcode.bootstrap", str(base/"serial")))
            entry = base/"provision.sh"
            entry.write_text(source)
            for name, script in {
                "mountpoint": "exit 0", "findmnt": "echo ro,nodev,nosuid,noexec",
                "uname": "echo aarch64", "id": 'if [ "$#" -eq 1 ]; then echo 0; else echo 1000; fi',
                "systemd-run": 'printf "queue %s\\n" "$*" >>"$LOG"',
                "systemctl": 'printf "systemctl %s\\n" "$*" >>"$LOG"',
                "mount": 'printf "mount %s\\n" "$*" >>"$LOG"',
                "umount": 'printf "umount %s\\n" "$*" >>"$LOG"',
            }.items():
                path = commands/name
                path.write_text("#!/bin/sh\n"+script+"\n")
                path.chmod(0o755)
            env = dict(os.environ, PATH=str(commands)+":"+os.environ["PATH"], LOG=str(log))
            subprocess.run(["bash", str(entry)], check=True, env=env)
            queued = log.read_text()
            self.assertIn("--no-block", queued)
            self.assertIn("--property=After=accordcode-provision.service", queued)
            self.assertIn("--property=TimeoutStartSec=55min", queued)
            self.assertIn(str(launcher), queued)
            self.assertTrue(launcher.is_file())
            subprocess.run(["bash", "-n", str(launcher)], check=True)
            # Simulate old parent unmount completing, then worker executes.
            log.write_text("parent-unmounted\n")
            (seed/"provision.sh").write_text('printf "worker %s\\n" "$*" >>"$LOG"\n')
            subprocess.run(["bash", str(launcher)], check=True, env=env)
            logged = log.read_text().splitlines()
            self.assertEqual(logged[0], "parent-unmounted")
            self.assertTrue(logged[1].startswith("mount -o ro,nodev,nosuid,noexec"))
            self.assertEqual(logged[2], "worker --worker")
            self.assertTrue(logged[3].startswith("umount "))
            # Already-successful guest must not schedule another worker.
            marker.write_text("a"*64+"\n"); (seed/"engine.sha256").write_text("a"*64+"  accordcode-linux-aarch64\n"); engine.touch(); engine.chmod(0o755); unit.touch()
            installed_bootstrap.write_text("matching bootstrap"); (seed/"bootstrap.py").write_text("matching bootstrap"); (seed/"accordcode-embedded.service").touch()
            installed_harness.mkdir()
            for name in ("harness.py","harness_pty.py"):
                (installed_harness/name).write_text("matching "+name)
                (seed/name).write_text("matching "+name)
            log.write_text("")
            subprocess.run(["bash", str(entry)], check=True, env=env)
            self.assertEqual(log.read_text(), "systemctl start --no-block accordcode-embedded.service\n")
            # A stale harness-only update must not bypass repair either.
            (seed/"harness.py").write_text("replacement harness")
            log.write_text("")
            subprocess.run(["bash",str(entry)],check=True,env=env)
            self.assertIn("--unit=accordcode-provision-worker.service",log.read_text())
            (seed/"harness.py").write_text("matching harness.py")
            # A same engine hash with differing support files must not bypass repair.
            (seed/"bootstrap.py").write_text("replacement bootstrap")
            log.write_text("")
            subprocess.run(["bash", str(entry)], check=True, env=env)
            self.assertIn("--unit=accordcode-provision-worker.service", log.read_text())


if __name__ == "__main__":
    unittest.main()
