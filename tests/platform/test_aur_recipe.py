#!/usr/bin/env python3
"""Offline AUR metadata and optional release-asset verification."""
import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
DESKTOP = ROOT / "desktop"
SRCINFO = DESKTOP / ".SRCINFO"


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def values(key):
    return re.findall(rf"^\s*{re.escape(key)}\s*=\s*(.*?)\s*$", SRCINFO.read_text(), re.M)


class RecipeTests(unittest.TestCase):
    def test_metadata(self):
        subprocess.run(["bash", "-n", str(DESKTOP / "PKGBUILD")], check=True)
        self.assertEqual(values("pkgname"), ["accordcode-desktop"])
        versions = values("pkgver")
        self.assertEqual(len(versions), 1)
        version = versions[0]
        self.assertRegex(version, r"^[0-9]+\.[0-9]+\.[0-9]+$")
        self.assertEqual(values("arch"), ["x86_64"])
        self.assertEqual(values("provides"), [f"accordcode={version}"])
        self.assertIn("accordcode", values("conflicts"))
        for dep in ("bubblewrap", "git", "ripgrep", "libsecret", "org.freedesktop.secrets", "webkit2gtk-4.1"):
            self.assertIn(dep, values("depends"))
        sources, checksums = values("source"), values("sha256sums")
        self.assertEqual(len(sources), 2)
        self.assertEqual(len(checksums), len(sources))
        self.assertTrue(sources[0].startswith("https://github.com/erskrayy/accordcode/releases/download/"))
        for checksum in checksums:
            self.assertRegex(checksum, r"^[0-9a-f]{64}$")
        self.assertEqual(sources[1], "aur-update.patch")
        self.assertEqual(checksums[1], digest(DESKTOP / sources[1]))
        recipe = (DESKTOP / "PKGBUILD").read_text()
        self.assertNotIn("$startdir/..", recipe)
        self.assertIn("cargo fetch --locked", recipe)
        self.assertIn("cargo build --release --frozen", recipe)
        self.assertIn("install-method", recipe)
        self.assertIn("assets/accordcode-logo.png", recipe)

    def test_curl_refuses_pacman_install(self):
        if os.geteuid() == 0:
            self.skipTest("source installer intentionally refuses root")
        with tempfile.TemporaryDirectory(prefix="accord-aur-policy-") as temp:
            root = Path(temp)
            mock_bin = root / "bin"
            mock_bin.mkdir()
            mock = mock_bin / "pacman"
            mock.write_text('#!/bin/sh\n[ "$1" = "-Q" ] && [ "$2" = "accordcode-desktop" ]\n')
            mock.chmod(0o700)
            env = dict(os.environ, HOME=temp, PATH=f"{mock_bin}:{os.environ['PATH']}",
                       XDG_DATA_HOME=str(root / "data"))
            env.pop("ACCORDCODE_ALLOW_PARALLEL_INSTALL", None)
            result = subprocess.run(
                ["bash", str(ROOT / "scripts/install.sh"), "--source", str(ROOT),
                 "--dir", str(root / "install")], env=env, text=True,
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=15,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("managed by pacman", result.stderr)
            self.assertFalse((root / "install").exists())
            self.assertFalse((root / "data").exists())

    def test_srcinfo_with_makepkg(self):
        # Dependency checks aren't needed for --printsrcinfo. It must not run as root.
        makepkg = shutil.which("makepkg")
        if not makepkg or os.geteuid() == 0:
            self.skipTest("makepkg unavailable or running as root")
        actual = subprocess.check_output([makepkg, "--printsrcinfo"], cwd=DESKTOP, text=True)
        self.assertEqual(SRCINFO.read_text(), actual)


def check_archive(path):
    if digest(path) != values("sha256sums")[0]:
        raise ValueError("source archive checksum does not match PKGBUILD/.SRCINFO")
    with tempfile.TemporaryDirectory(prefix="accord-aur-test-") as tmp:
        with tarfile.open(path, "r:gz") as archive:
            archive.extractall(tmp, filter="data")
        root = Path(tmp)
        dirs = list(root.iterdir())
        if len(dirs) != 1 or not dirs[0].is_dir():
            raise ValueError("expected exactly one release source root")
        release = dirs[0]
        engine = tomllib.loads((release / "Cargo.toml").read_text())["workspace"]["package"]["version"]
        if engine != values("pkgver")[0]:
            raise ValueError("source asset engine version mismatch")
        subprocess.run(["patch", "--dry-run", "-Np1", "-i", str(DESKTOP / "aur-update.patch")],
                       cwd=release, check=True)
        print(f"Verified release checksum, engine {engine}, overlay dry-run")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--source-archive", type=Path)
    args = parser.parse_args()
    if args.source_archive:
        check_archive(args.source_archive)
    unittest.main(argv=[__file__])
