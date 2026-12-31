"""Package an immutable committed fixture and install its matched archive.

No network, actual user data, Cargo downloads or public tags. Fake Cargo only
provides a version reporting executable; the real packaging/installer paths
and their manifests, checksums and commit identity are exercised.
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class PackageLinux(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.repo = self.root / "source"
        self.repo.mkdir()
        self.dist = self.root / "dist"
        self.fake = self.root / "fake"
        self.fake.mkdir()
        self.home = self.root / "home"
        self.home.mkdir()
        self.env = dict(os.environ, HOME=str(self.home),
                        XDG_DATA_HOME=str(self.home / ".local/share"),
                        PATH=str(self.fake) + os.pathsep + os.environ["PATH"],
                        ACCORDCODE_ALLOW_PARALLEL_INSTALL="1")
        for key in ("ACCORDCODE_BIN", "ACCORDCODE_INSTALL_DIR", "ACCORDCODE_UPDATE_MANIFEST"):
            self.env.pop(key, None)
        for rel in ("scripts/package-linux.sh", "scripts/install.sh", "scripts/build-release.sh",
                    "desktop/desktop.py", "desktop/native_clients.py", "desktop/native_rpc.py",
                    "desktop/update_check.py", "assets/accordcode-logo.png",
                    "assets/accordcode-logo.svg", "LICENSE"):
            dest = self.repo / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / rel, dest)
        (self.repo / "Cargo.toml").write_text('[workspace.package]\nversion = "0.0.1"\n[workspace.metadata.accordcode]\nrelease_epoch = 1\n')
        cargo = self.fake / "cargo"
        cargo.write_text("""#!/usr/bin/env python3
import os,pathlib,sys
assert pathlib.Path("Cargo.toml").is_file()
assert not pathlib.Path("untracked-build-override").exists()
if os.getenv("FAIL_CARGO"): raise SystemExit(2)
version = "99.0.0" if os.getenv("WRONG_VERSION") else "0.0.1"
out = pathlib.Path(sys.argv[sys.argv.index("--target-dir") + 1]) / "release" / "accordcode"
out.parent.mkdir(parents=True)
out.write_text(f'#!/bin/sh\\nprintf "%s\\\\n" "accordcode {version} (contract 1)"\\n')
out.chmod(0o755)
""")
        cargo.chmod(0o755)
        self.git("init", "-q")
        self.git("config", "user.name", "Fixture")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("add", ".")
        self.git("commit", "-qm", "immutable fixture")
        self.revision = self.git("rev-parse", "HEAD")
        # Must not influence the immutable source archive used for the build.
        (self.repo / "untracked-build-override").write_text("stray workspace data")

    def git(self, *args):
        p = subprocess.run(["git", *args], cwd=self.repo, env=self.env,
                           capture_output=True, text=True)
        self.assertEqual(p.returncode, 0, p.stderr)
        return p.stdout.strip()

    def package(self, **flags):
        return subprocess.run(["bash", str(self.repo / "scripts/package-linux.sh"), str(self.dist)],
                              cwd=self.root, env=dict(self.env, **flags),
                              capture_output=True, text=True)

    @unittest.skipUnless(os.uname().machine == "x86_64", "official Linux artifact is x86_64")
    def test_exact_commit_manifest_and_offline_install(self):
        result = self.package()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        m = json.loads((self.dist / "linux-install-manifest.json").read_text())
        archive = self.dist / m["file"]
        self.assertEqual(m["version"], "0.0.1")
        self.assertEqual(m["release_epoch"], 1)
        self.assertEqual(m["revision"], self.revision)
        self.assertEqual(m["size"], archive.stat().st_size)
        self.assertEqual(m["sha256"], hashlib.sha256(archive.read_bytes()).hexdigest())
        root = archive.name.removesuffix(".tar.gz")
        with tarfile.open(archive, "r:gz") as t:
            self.assertFalse(any("untracked-build-override" in n for n in t.getnames()))
            self.assertEqual(t.extractfile(root + "/revision").read().decode().strip(), self.revision)
            # Archive is generated entirely within this test.
            t.extractall(self.root / "unpacked", filter="data")
        bundle = self.root / "unpacked" / root
        result = subprocess.run(["bash", str(bundle / "install.sh"), "--cli-only"],
                                env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        cli = self.home / ".local/bin/accordcode"
        self.assertIn("0.0.1", subprocess.check_output([str(cli), "--version"], text=True))
        self.assertEqual((cli.resolve().parent / "revision").read_text().strip(), self.revision)
        before = archive.read_bytes()
        manifest_before = (self.dist / "linux-install-manifest.json").read_bytes()
        for flags in ({"FAIL_CARGO": "1"}, {"WRONG_VERSION": "1"}):
            self.assertNotEqual(self.package(**flags).returncode, 0)
            self.assertEqual(archive.read_bytes(), before)
            self.assertEqual((self.dist / "linux-install-manifest.json").read_bytes(), manifest_before)

    def test_legacy_manifest_requires_real_url_and_verified_outputs(self):
        fixture = self.root / "fake-binary"
        fixture.write_bytes(b"fixture")
        env = dict(self.env, ACCORDCODE_RELEASE_TARGETS="x86_64-unknown-linux-gnu",
                   ACCORDCODE_SKIP_CARGO="1", ACCORDCODE_RELEASE_BINARY=str(fixture))
        env.pop("ACCORDCODE_RELEASE_BASE_URL", None)
        command = ["bash", str(self.repo / "scripts/build-release.sh"), str(self.dist)]
        result = subprocess.run(command, env=env, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((self.dist / "manifest.json").exists())
        env["ACCORDCODE_RELEASE_BASE_URL"] = "http://localhost:dummy@example.invalid"
        self.assertNotEqual(subprocess.run(command, env=env, capture_output=True).returncode, 0)
        env["ACCORDCODE_RELEASE_BASE_URL"] = "http://127.0.0.1:8000"
        result = subprocess.run(command, env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        m = json.loads((self.dist / "manifest.json").read_text())
        entry = m["targets"]["x86_64-unknown-linux-gnu"]
        self.assertEqual(entry["url"], "http://127.0.0.1:8000/accordcode-0.0.1-x86_64-unknown-linux-gnu")
        self.assertEqual(entry["sha256"], hashlib.sha256(fixture.read_bytes()).hexdigest())
        self.assertEqual(entry["size"], fixture.stat().st_size)
        self.assertEqual((self.dist / "manifest.json").read_bytes(),
                         (self.dist / "manifest-0.0.1.json").read_bytes())

    def test_dirty_tracked_checkout_not_packaged(self):
        with (self.repo / "Cargo.toml").open("a") as f:
            f.write("\n# dirty")
        result = self.package()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Commit changes", result.stderr)


if __name__ == "__main__":
    unittest.main()
