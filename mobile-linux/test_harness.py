import hashlib
import base64
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import harness


class HarnessTests(unittest.TestCase):
    def test_interrupted_download(self):
        dest = self.home / "artifact"
        def reset(*args, **kwargs):
            self.assertFalse(dest.exists())
            dest.write_bytes(b"partial")
            raise subprocess.CalledProcessError(56, "curl")
        with patch.object(harness.sp, "run", side_effect=reset) as run:
            with self.assertRaisesRegex(RuntimeError, "Download interrupted"):
                harness.download("https://github.com/example", dest, 1024)
            self.assertEqual(run.call_count, 2)

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.home = Path(self.tmp.name)
        self.root = self.home / "storage"
        self.bin = self.home / "bin"

    def fixture(self, version="1.2.3", bad=False, filename="opencode"):
        data = f'#!/bin/sh\nprintf "%s\\n" "{version if not bad else "9.9.9"}"\n'.encode()
        archive = self.home / f"asset-{version}-{bad}.tgz"
        with tarfile.open(archive, "w:gz") as tf:
            member = tarfile.TarInfo(filename)
            member.size = len(data)
            member.mode = 0o755
            tf.addfile(member, io.BytesIO(data))
        return archive

    def install(self, version="1.2.3", bad=False, bad_hash=False):
        fixture = self.fixture(version, bad)
        digest = hashlib.sha256(fixture.read_bytes()).hexdigest()
        resolved = (version, "0"*64 if bad_hash else digest, "https://github.com/official", fixture.stat().st_size, "github_release_sha256")
        with patch.object(harness, "github", return_value=resolved), patch.object(harness, "download", side_effect=lambda url, dest, maxsize: dest.write_bytes(fixture.read_bytes())), patch.object(harness.shutil, "which", return_value=None):
            return harness.install(self.root, self.bin, "opencode", version, "aarch64")

    def test_install_update_retains_old_generation(self):
        initial = self.install()
        old = (self.bin / "opencode").resolve()
        self.assertEqual(initial["version"], "1.2.3")
        self.assertEqual(harness.status(self.root, self.bin, "opencode")["state"], "managed")
        current = self.install("1.2.4")
        self.assertEqual(current["version"], "1.2.4")
        self.assertTrue(old.is_file())
        self.assertNotEqual(old, (self.bin / "opencode").resolve())

    def test_hash_failure_preserves_existing(self):
        self.install()
        prior = (self.bin / "opencode").resolve()
        with self.assertRaisesRegex(RuntimeError, "checksum"):
            self.install("1.2.4", bad_hash=True)
        self.assertEqual(prior, (self.bin / "opencode").resolve())

    def test_wrong_executable_version(self):
        self.install()
        prior = (self.bin / "opencode").resolve()
        with self.assertRaisesRegex(RuntimeError, "expected version"):
            self.install("1.2.4", bad=True)
        self.assertEqual(prior, (self.bin / "opencode").resolve())

    def test_existing_external_installation_untouched(self):
        self.bin.mkdir()
        (self.bin / "opencode").write_text("unmanaged")
        with self.assertRaisesRegex(RuntimeError, "external"):
            self.install()
        self.assertEqual((self.bin / "opencode").read_text(), "unmanaged")

    def test_traversal_archive(self):
        archive = self.fixture(filename="../outside")
        with self.assertRaisesRegex(RuntimeError, "Unsafe"):
            harness.unpack(archive, self.home / "dest")

    def test_link_archive(self):
        archive = self.home / "link.tgz"
        with tarfile.open(archive, "w:gz") as tf:
            item = tarfile.TarInfo("link")
            item.type = tarfile.SYMTYPE
            item.linkname = "/etc/passwd"
            tf.addfile(item)
        with self.assertRaisesRegex(RuntimeError, "Unsafe"):
            harness.unpack(archive, self.home / "dest")

    def test_release_metadata_digest_required(self):
        metadata = {"tag_name": "v1.2.3", "assets": [{"name": "opencode-linux-arm64.tar.gz", "digest": "", "size": 50}]}
        with patch.object(harness, "fetch_json", return_value=metadata):
            with self.assertRaisesRegex(RuntimeError, "SHA-256"):
                harness.github("opencode", "latest", "aarch64", self.home)

    def test_git_release_wrong_url_refused(self):
        metadata = {"tag_name": "v1.2.3", "assets": [{"name": "opencode-linux-arm64.tar.gz", "digest": "sha256:" + "a"*64, "size": 50, "browser_download_url": "https://attacker.invalid/file"}]}
        with patch.object(harness, "fetch_json", return_value=metadata):
            with self.assertRaisesRegex(RuntimeError, "URL"):
                harness.github("opencode", "latest", "aarch64", self.home)

    def test_strict_armor_decode(self):
        data = b"123456789"
        # Standard CRC24 check value (RFC 4880).
        crc = bytes.fromhex("21cf02")
        armor = b"-----BEGIN PGP PUBLIC KEY BLOCK-----\n\n" + base64.b64encode(data) + b"\n=" + base64.b64encode(crc) + b"\n-----END PGP PUBLIC KEY BLOCK-----\n"
        self.assertEqual(harness.dearmor_public_key(armor), data)
        with self.assertRaisesRegex(RuntimeError, "CRC"):
            harness.dearmor_public_key(armor.replace(base64.b64encode(crc), b"AAAA"))
        with self.assertRaisesRegex(RuntimeError, "armor"):
            harness.dearmor_public_key(b"extra\n" + armor)

    def test_memory_requirement(self):
        with patch.object(harness, "memory_mib", return_value=1500):
            result = harness.status(self.root, self.bin, "claude")
            self.assertFalse(result["launch_ready"])
            self.assertEqual(result["minimum_guest_mib"], 4096)

    def test_secret_env_not_forwarded(self):
        with patch.dict(os.environ, {"OPENAI_API_KEY": "fixture", "ANTHROPIC_API_KEY": "fixture", "PATH": "/malicious/project"}):
            env = harness.clean_env("codex")
            self.assertNotIn("OPENAI_API_KEY", env)
            self.assertNotIn("ANTHROPIC_API_KEY", env)
            self.assertNotIn("/malicious/project", env["PATH"])

    def test_cli_requires_explicit_confirmation(self):
        result = subprocess.run([sys.executable, str(Path(harness.__file__)), "install", "codex"], text=True, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("--yes", result.stderr)

    def test_status_entrypoint(self):
        result = subprocess.run([sys.executable, str(Path(harness.__file__)), "status"], text=True, capture_output=True, check=True)
        self.assertEqual({i["client"] for i in json.loads(result.stdout)}, set(harness.CLIENTS))

    def test_symlink_parent_refused(self):
        target = self.home / "other"
        target.mkdir()
        (self.home / "link").symlink_to(target)
        with self.assertRaisesRegex(RuntimeError, "Unsafe"):
            harness.private_dir(self.home / "link" / "child")

if __name__ == "__main__":
    unittest.main()
