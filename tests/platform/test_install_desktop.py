"""Source installer regression. No network, accounts or user directories.

A small checked-in fixture and a fake Cargo produce version-matched CLI files.
The actual desktop Python host is staged and its real --version is checked.
Run with GTK dependencies installed to exercise complete Linux generations.
"""
import os
import hashlib
import re
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
INSTALL = ROOT / "scripts/install.sh"


def run(args, cwd=None, **kwargs):
    return subprocess.run(args, cwd=cwd, text=True, capture_output=True, **kwargs)


def gtk_available():
    return run(["/usr/bin/python3", "-I", "-c",
                "import gi; gi.require_version('Gtk','3.0'); gi.require_version('WebKit2','4.1'); "
                "gi.require_version('AyatanaAppIndicator3','0.1'); from gi.repository import Gtk, WebKit2, AyatanaAppIndicator3"]).returncode == 0


class Install(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.src = self.root / "source"
        self.src.mkdir()
        self.home = self.root / "home"
        self.home.mkdir()
        self.bindir = self.home / ".local/bin"
        self.bindir.mkdir(parents=True)
        self.app = self.home / ".local/share/accordcode-app"
        self.data = self.home / ".local/share/accordcode/connections"
        self.data.mkdir(parents=True)
        self.saved = self.data / "config.json"
        self.saved.write_text("original settings")
        self.fake = self.root / "fixture-bin"
        self.fake.mkdir()
        cargo = self.fake / "cargo"
        cargo.write_text("""#!/usr/bin/env python3
import os, pathlib, re, sys
if os.getenv("FAIL_BUILD"):
    raise SystemExit(1)
version = re.search(r'^version = "([^"]+)"', pathlib.Path("Cargo.toml").read_text(), re.M)[1]
dest = pathlib.Path(sys.argv[sys.argv.index("--target-dir") + 1]) / "release/accordcode"
dest.parent.mkdir(parents=True, exist_ok=True)
dest.write_text('#!/bin/sh\\nprintf "%s\\\\n" "accordcode ' + version + ' (contract 1)"\\n')
dest.chmod(0o755)
""")
        cargo.chmod(0o755)
        (self.src / "Cargo.toml").write_text('[workspace.package]\nversion = "0.1.2"\n')
        shutil.copytree(ROOT / "desktop", self.src / "desktop", ignore=shutil.ignore_patterns("__pycache__"))
        shutil.copytree(ROOT / "assets", self.src / "assets")
        self.env = dict(os.environ, HOME=str(self.home), XDG_DATA_HOME=str(self.home / ".local/share"),
                        PATH=str(self.fake) + os.pathsep + os.environ["PATH"])
        # This private temporary HOME must work even on a pacman-managed host.
        self.env["ACCORDCODE_ALLOW_PARALLEL_INSTALL"] = "1"
        # Fixture must never inherit an external installer target.
        self.env.pop("ACCORDCODE_UPDATE_MANIFEST", None)
        self.env.pop("ACCORDCODE_BIN", None)
        self.env.pop("ACCORDCODE_INSTALL_DIR", None)
        self.assertEqual(run(["git", "init", "-q", str(self.src)]).returncode, 0)
        self.git("config", "user.name", "Fixture")
        self.git("config", "user.email", "fixture@example.invalid")
        self.commit()

    def git(self, *args):
        result = run(["git", *args], self.src)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout.strip()

    def commit(self):
        self.git("add", ".")
        self.git("commit", "-qm", "fixture")
        return self.git("rev-parse", "HEAD")

    def install(self, *args, env=None):
        return run(["bash", str(INSTALL), "--source", str(self.src), *args], env=env or self.env)

    def exercise(self, desktop):
        opts = () if desktop else ("--cli-only",)
        old = self.bindir / "accordcode"
        old.write_text("old launcher")
        # Old desktop launcher may be a symlink created by an earlier package.
        if desktop:
            (self.bindir / "accordcode-desktop").symlink_to("/old/accordcode-desktop")
        first = self.install(*opts)
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        current = self.app / "current"
        previous = current.resolve()
        self.assertTrue(previous.is_dir())
        self.assertEqual(old.resolve(), previous / "accordcode")
        self.assertTrue(any(p.read_text() == "old launcher" for p in (self.app / "backups").glob("*/accordcode")))
        if desktop:
            desktop_entry = self.bindir / "accordcode-desktop"
            self.assertEqual(desktop_entry.resolve(), previous / "desktop/desktop.py")
            version = run([str(desktop_entry), "--version"], env=self.env)
            self.assertEqual(version.returncode, 0, version.stderr)
            self.assertIn(self.git("rev-parse", "HEAD"), version.stdout)
            menu = self.home / ".local/share/applications/accordcode.desktop"
            self.assertIn(str(desktop_entry), menu.read_text())
        self.assertEqual(self.saved.read_text(), "original settings")

        # A later Cargo version, then a failed build and version mismatch.
        (self.src / "Cargo.toml").write_text('[workspace.package]\nversion = "0.1.3"\n')
        revision = self.commit()
        fail = self.install(*opts, env=dict(self.env, FAIL_BUILD="1"))
        self.assertNotEqual(fail.returncode, 0)
        self.assertEqual(current.resolve(), previous)
        self.assertNotEqual(self.install(*opts, "--version", "999.0.0").returncode, 0)
        self.assertEqual(current.resolve(), previous)
        result = self.install(*opts)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotEqual(current.resolve(), previous)
        self.assertEqual(old.resolve(), current.resolve() / "accordcode")
        self.assertIn("0.1.3", run([str(old), "--version"], env=self.env).stdout)
        if desktop:
            self.assertEqual(desktop_entry.resolve(), current.resolve() / "desktop/desktop.py")
            self.assertIn(revision, run([str(desktop_entry), "--version"], env=self.env).stdout)
            self.assertNotEqual(self.install("--cli-only").returncode, 0)
            self.assertEqual(desktop_entry.resolve(), current.resolve() / "desktop/desktop.py")
        self.assertTrue(previous.exists())
        self.assertEqual(self.saved.read_text(), "original settings")

    def test_piped_bootstrap_checks_published_client_pin(self):
        # A local source-only update must not make the piped stable bootstrap
        # compare an already-published client against the checkout's digest.
        body = b"print('published client fixture')\n"
        fixture = self.root / "published-client.py"
        fixture.write_bytes(body)
        curl = self.fake / "curl"
        curl.write_text("""#!/usr/bin/env python3
import os, pathlib, sys
pathlib.Path(sys.argv[sys.argv.index('-o') + 1]).write_bytes(
    pathlib.Path(os.environ['BOOTSTRAP_FIXTURE']).read_bytes())
""")
        curl.chmod(0o755)
        script = INSTALL.read_text()
        local = re.search(r"(?m)^client_sha=([a-f0-9]{64})$", script)
        self.assertIsNotNone(local)
        self.assertEqual(local.group(1), hashlib.sha256(
            (ROOT / "desktop/release_client.py").read_bytes()).hexdigest())
        script, count = re.subn(r"(?m)^remote_client_sha=[a-f0-9]{64}$",
                                "remote_client_sha=" + hashlib.sha256(body).hexdigest(),
                                script)
        self.assertEqual(count, 1)
        env = dict(self.env, BOOTSTRAP_FIXTURE=str(fixture))
        ok = run(["bash", "-s"], input=script, env=env)
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertIn("published client fixture", ok.stdout)
        fixture.write_bytes(b"print('tampered code')\n")
        bad = run(["bash", "-s"], input=script, env=env)
        self.assertNotEqual(bad.returncode, 0)
        self.assertNotIn("tampered code", bad.stdout)

    def test_cli_source_upgrade_and_rollback(self):
        self.exercise(False)

    @unittest.skipUnless(gtk_available(), "GTK/WebKit dependencies missing")
    def test_desktop_exec_quoting_with_custom_directory(self):
        # Filename shell metacharacters must survive desktop-entry parsing,
        # not become commands/expansions or invalidate the launcher.
        folder = self.home / ('bin space ' + chr(92) + chr(34) + chr(36) + chr(96))
        result = self.install("--dir", str(folder))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        menu = self.home / ".local/share/applications/accordcode.desktop"
        probe = """import gi, sys
from gi.repository import GLib
key = GLib.KeyFile()
key.load_from_file(sys.argv[1], GLib.KeyFileFlags.NONE)
ok, argv = GLib.shell_parse_argv(key.get_string("Desktop Entry", "Exec"))
assert ok and argv == [sys.argv[2]], argv
"""
        parsed = run(["/usr/bin/python3", "-I", "-c", probe, str(menu),
                      str(folder / "accordcode-desktop")], env=self.env)
        self.assertEqual(parsed.returncode, 0, parsed.stderr)

    @unittest.skipUnless(gtk_available(), "GTK/WebKit dependencies missing")
    def test_desktop_and_cli_share_generation(self):
        self.exercise(True)


if __name__ == "__main__":
    unittest.main()
