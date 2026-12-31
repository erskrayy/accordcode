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
                        FIXTURE_DIR=str(self.fixture), ACCORDCODE_ALLOW_PARALLEL_INSTALL="1")
        for key in ("ACCORDCODE_INSTALL_DIR", "ACCORDCODE_UPDATE_MANIFEST"):
            self.env.pop(key, None)
        self.current = self.home / ".local/share/accordcode-app/current"

    def bundle(self, revision, invalid_member=False):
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
        (base / "Cargo.toml").write_text('[workspace.package]\nversion = "0.0.1"\n')
        (base / "revision").write_text(revision + "\n")
        (base / "accordcode").write_text("#!/bin/sh\nprintf '%s\\n' 'accordcode 0.0.1 (contract 1)'\n")
        (base / "accordcode").chmod(0o755)
        lines = [hashlib.sha256(p.read_bytes()).hexdigest() + "  " + str(p.relative_to(base))
                 for p in sorted(base.rglob("*")) if p.is_file()]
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

    def install(self, env=None):
        return subprocess.run(["bash", str(SCRIPT), "--cli-only"],
                              env=env or self.env, capture_output=True, text=True)

    def test_install_update_same_version_and_fail_closed(self):
        self.bundle("a" * 40)
        r = self.install()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        first = self.current.resolve()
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


if __name__ == "__main__":
    unittest.main()
