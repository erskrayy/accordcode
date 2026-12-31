"""Default curl installer regression: local fixture transport, no real account."""
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import tarfile
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/install.sh"
NAME = "AccordCode-0.0.1-linux-x86_64.tar.gz"
RAW = "https://raw.githubusercontent.com/erskrayy/accordcode/main/scripts/install.sh"


def gtk_available():
    return subprocess.run(["/usr/bin/python3", "-I", "-c",
        "import gi; gi.require_version('Gtk','3.0'); gi.require_version('WebKit2','4.1'); "
        "gi.require_version('AyatanaAppIndicator3','0.1'); from gi.repository import Gtk, WebKit2, AyatanaAppIndicator3"],
        capture_output=True).returncode == 0


class RemoteInstall(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = pathlib.Path(self.temp.name)
        self.home = self.root / "home"
        self.home.mkdir()
        self.fixture = self.root / "fixture"
        self.fixture.mkdir()
        self.bin = self.root / "bin"
        self.bin.mkdir()
        curl = self.bin / "curl"
        curl.write_text("""#!/usr/bin/env python3
import os,pathlib,shutil,sys
args=sys.argv[1:]
url=next(x for x in args if x.startswith('https://'))
if url == 'https://raw.githubusercontent.com/erskrayy/accordcode/main/scripts/install.sh':
    sys.stdout.buffer.write(pathlib.Path(os.environ['RAW_SCRIPT']).read_bytes())
    raise SystemExit(0)
if not url.startswith('https://github.com/erskrayy/accordcode/releases/latest/download/'):
    raise SystemExit(9)
if os.getenv('FAIL_FIXTURE'): raise SystemExit(22)
src=pathlib.Path(os.environ['FIXTURE_DIR'])/url.rsplit('/',1)[1]
shutil.copyfile(src,args[args.index('-o')+1])
""")
        curl.chmod(0o755)
        # A default install may not invoke Cargo or Git.
        for command in ("git", "cargo"):
            p = self.bin / command
            p.write_text("#!/bin/sh\nexit 99\n")
            p.chmod(0o755)
        self.env = dict(os.environ, HOME=str(self.home),
                        XDG_DATA_HOME=str(self.home / ".local/share"),
                        PATH=str(self.bin) + ":" + os.environ["PATH"],
                        FIXTURE_DIR=str(self.fixture), RAW_SCRIPT=str(SCRIPT),
                        ACCORDCODE_ALLOW_PARALLEL_INSTALL="1")
        for key in ("ACCORDCODE_INSTALL_DIR", "ACCORDCODE_UPDATE_MANIFEST"):
            self.env.pop(key, None)
        self.current = self.home / ".local/share/accordcode-app/current"

    def bundle(self, revision, invalid_member=False, omitted_checksum=None, duplicate_checksum=False,
               wrong_inner_version=False):
        base = self.root / NAME[:-7]
        if base.exists():
            shutil.rmtree(base)
        base.mkdir()
        shutil.copytree(ROOT / "desktop", base / "desktop", ignore=shutil.ignore_patterns("__pycache__"))
        shutil.copytree(ROOT / "assets", base / "assets")
        for folder in ("desktop", "assets"):
            keep = {"desktop.py", "native_clients.py", "native_rpc.py", "update_check.py"} if folder == "desktop" else {"accordcode-logo.png", "accordcode-logo.svg"}
            for p in (base / folder).iterdir():
                if p.name not in keep:
                    shutil.rmtree(p) if p.is_dir() else p.unlink()
        (base / "scripts").mkdir()
        shutil.copy2(SCRIPT, base / "scripts/install.sh")
        (base / "Cargo.toml").write_text('[workspace.package]\nversion = "' +
            ("9.9.9" if wrong_inner_version else "0.0.1") + '"\n')
        (base / "revision").write_text(revision + "\n")
        (base / "accordcode").write_text("#!/bin/sh\nprintf '%s\\n' 'accordcode 0.0.1 (contract 1)'\n")
        (base / "accordcode").chmod(0o755)
        lines = [hashlib.sha256(p.read_bytes()).hexdigest() + "  " + str(p.relative_to(base))
                 for p in sorted(base.rglob("*")) if p.is_file()
                 and str(p.relative_to(base)) != omitted_checksum]
        if duplicate_checksum:
            lines.append(lines[0])
        (base / "SHA256SUMS").write_text("\n".join(lines) + "\n")
        target = self.fixture / NAME
        with tarfile.open(target, "w:gz") as tar:
            tar.add(base, arcname=base.name)
            if invalid_member:
                p = self.root / "bad"
                p.write_text("unsafe")
                tar.add(p, arcname=base.name + "/../../escape")
        m = {"schema": 1, "platform": "linux-x86_64", "version": "0.0.1",
             "revision": revision, "file": NAME, "size": target.stat().st_size,
             "sha256": hashlib.sha256(target.read_bytes()).hexdigest()}
        (self.fixture / "linux-install-manifest.json").write_text(json.dumps(m))

    def install(self, env=None, extra=(), desktop=False, raw=False, shell="bash"):
        opts = [] if desktop else ["--cli-only"]
        opts += list(extra)
        command = ["bash", str(SCRIPT), *opts]
        if raw:
            # Exercise the documented raw script entry point, not just
            # direct invocation. Shell parsing is identical for bash/fish.
            import shlex
            pipeline = "curl -fsSL " + RAW + " | bash -s -- " + " ".join(map(shlex.quote, opts))
            command = [shell, "-c", pipeline]
        return subprocess.run(command, env=env or self.env, capture_output=True, text=True)

    def test_install_update_same_version_and_fail_closed(self):
        self.bundle("a" * 40)
        r = self.install()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        first = self.current.resolve()
        repeated = self.install(raw=True)
        self.assertEqual(repeated.returncode, 0, repeated.stdout + repeated.stderr)
        self.assertEqual(self.current.resolve(), first)
        self.assertEqual(len([p for p in first.parent.iterdir() if p.is_dir()]), 1)
        config = self.home / ".local/share/accordcode/settings.json"
        config.parent.mkdir(); config.write_text("my data")
        self.bundle("b" * 40)
        r = self.install()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        second = self.current.resolve()
        self.assertNotEqual(first, second)
        self.assertTrue(first.exists())
        self.assertEqual(config.read_text(), "my data")
        self.assertNotEqual(self.install(dict(self.env, FAIL_FIXTURE="1")).returncode, 0)
        self.assertEqual(self.current.resolve(), second)
        with (self.fixture / NAME).open("ab") as f: f.write(b"tamper")
        self.assertNotEqual(self.install().returncode, 0)
        self.assertEqual(self.current.resolve(), second)
        self.bundle("c"*40, invalid_member=True)
        self.assertNotEqual(self.install().returncode, 0)
        self.assertEqual(self.current.resolve(), second)
        self.assertFalse((self.root / "escape").exists())

    def test_incomplete_checksums_and_wrong_manifest_fail_closed(self):
        self.bundle("a" * 40)
        r = self.install(raw=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        first = self.current.resolve()
        for kwargs in ({"omitted_checksum": "desktop/desktop.py"}, {"duplicate_checksum": True},
                       {"wrong_inner_version": True}):
            self.bundle("b" * 40, **kwargs)
            self.assertNotEqual(self.install(raw=True).returncode, 0, kwargs)
            self.assertEqual(self.current.resolve(), first)
        self.bundle("c" * 40)
        manifest = self.fixture / "linux-install-manifest.json"
        m = json.loads(manifest.read_text())
        m["release_epoch"] = 0
        manifest.write_text(json.dumps(m))
        self.assertNotEqual(self.install().returncode, 0)
        self.assertEqual(self.current.resolve(), first)
        self.bundle("c" * 40)
        m = json.loads(manifest.read_text())
        m["release_epoch"] = 1
        manifest.write_text(json.dumps(m))
        for opts in (("--version", "9.9.9"), ("--version", "0.0.1", "--version", "0.0.1"),
                     ("--dir", str(first)), ("--dir",)):
            self.assertNotEqual(self.install(extra=opts).returncode, 0, opts)
            self.assertEqual(self.current.resolve(), first)
        good = self.install(extra=("--version", "0.0.1"))
        self.assertEqual(good.returncode, 0, good.stdout + good.stderr)
        self.assertNotEqual(self.current.resolve(), first)

    def test_repair_damaged_generation(self):
        self.bundle("a" * 40)
        good = self.install()
        self.assertEqual(good.returncode, 0, good.stderr)
        first = self.current.resolve()
        (first / "accordcode").write_text("damaged")
        good = self.install()
        self.assertEqual(good.returncode, 0, good.stderr)
        self.assertNotEqual(self.current.resolve(), first)
        self.assertIn("0.0.1", subprocess.check_output([str(self.home / ".local/bin/accordcode"), "--version"], text=True))

    def test_standalone_legacy_atomic_install_and_invalid_urls(self):
        target = "x86_64-unknown-linux-gnu"
        binary = self.root / "artifact with spaces"
        binary.write_bytes(b"fixture executable")
        manifest = self.root / "standalone.json"
        m = {"version": "0.0.1", "release_epoch": 1, "targets": {target: {
            "url": str(binary), "sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "size": binary.stat().st_size}}}
        bindir = self.root / "standalone-bin"
        def standalone(manifest_data):
            manifest.write_text(json.dumps(manifest_data))
            return subprocess.run(["bash", str(SCRIPT), "--manifest", str(manifest),
                "--target", target, "--dir", str(bindir)], env=self.env,
                capture_output=True, text=True)
        result = standalone(m)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        installed = bindir / "accordcode"
        self.assertEqual(installed.read_bytes(), binary.read_bytes())
        for changes in ({"url": "http://localhost:dummy@example.invalid/artifact"},
                        {"url": "https://user:pass@example.invalid/artifact"},
                        {"sha256": "0" * 64}, {"size": True}, {"size": 1},
                        {"url": str(binary) + "\nignored"}):
            bad = json.loads(json.dumps(m))
            bad["targets"][target].update(changes)
            self.assertNotEqual(standalone(bad).returncode, 0, changes)
            self.assertEqual(installed.read_bytes(), binary.read_bytes())
            self.assertEqual(sorted(p.name for p in bindir.iterdir()), ["accordcode"])
        before = installed.read_bytes()
        binary.write_bytes(b"next executable")
        m["targets"][target].update(sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), size=binary.stat().st_size)
        self.assertEqual(standalone(m).returncode, 0)
        self.assertNotEqual(installed.read_bytes(), before)
        self.assertEqual(installed.read_bytes(), binary.read_bytes())

    @unittest.skipUnless(gtk_available(), "GTK/WebKit dependencies missing")
    def test_documented_default_raw_desktop_install(self):
        self.bundle("a" * 40)
        result = self.install(raw=True, desktop=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        previous = self.current.resolve()
        self.assertIn("a" * 40, subprocess.check_output(
            [str(self.home / ".local/bin/accordcode-desktop"), "--version"], text=True))
        self.bundle("b" * 40)
        result = self.install(raw=True, desktop=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotEqual(self.current.resolve(), previous)
        self.assertTrue(previous.is_dir())

    @unittest.skipUnless(shutil.which("fish"), "Fish shell missing")
    def test_raw_from_fish(self):
        self.bundle("a" * 40)
        result = self.install(raw=True, shell="fish")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
