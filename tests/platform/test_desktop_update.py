#!/usr/bin/env python3
"""Official immutable release checker tests; no network or GUI required."""
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch, MagicMock
from urllib.request import Request

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "desktop"))
import update_check


def sample(**changes):
    return dict(schema=1, release_epoch=1, platform="linux-x86_64", version="0.0.1",
                revision="a"*40, sha256="b"*64, size=123,
                file="AccordCode-0.0.1-linux-x86_64.tar.gz") | changes


class UpdateTest(unittest.TestCase):
    def test_version_and_manifest(self):
        self.assertGreater(update_check.version("0.1.10"), update_check.version("0.1.9"))
        self.assertEqual(update_check.release_manifest(json.dumps(sample()).encode()), sample())
        previous = sample()
        previous.pop("release_epoch")
        self.assertEqual(update_check.release_manifest(json.dumps(previous).encode()), previous)
        for changes in ({"version": "0.1.5-malicious"}, {"schema": True},
                        {"platform": "linux-aarch64"}, {"release_epoch": 0},
                        {"release_epoch": True}, {"sha256": "bad"}, {"revision": "bad"},
                        {"size": True}, {"size": 0}, {"size": 134217729},
                        {"file": "../escape.tar.gz"}):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                update_check.release_manifest(json.dumps(sample(**changes)).encode())
        for data in (b"", b"[" + b" "*65537, b"[]", b'{"revision":"a","revision":"b"}'):
            with self.assertRaises(ValueError):
                update_check.release_manifest(data)

    def test_check_compares_release_revision_and_version(self):
        response = MagicMock()
        with tempfile.TemporaryDirectory() as root,              patch.object(update_check.subprocess, "check_output", return_value="accordcode 0.0.1 (contract 1)"),              patch.object(update_check, "build_opener") as opener:
            manifest = sample()
            (Path(root)/"revision").write_text(manifest["revision"]+"\n")
            opener.return_value.open.return_value = response
            def check(data):
                response.__enter__.return_value = io.BytesIO(json.dumps(data).encode())
                return update_check.check("/test/bin", root)
            actual = check(manifest)
            self.assertEqual(actual.status, "current")
            self.assertEqual(actual.current_revision, actual.latest_revision)
            request = opener.return_value.open.call_args.args[0]
            self.assertEqual(request.full_url, update_check.MANIFEST)
            self.assertNotIn("Authorization", request.headers)
            self.assertNotIn(manifest["revision"], request.full_url)
            actual = check(sample(revision="c"*40))
            self.assertEqual(actual.status, "different_build")
            self.assertFalse(actual.available)  # may be a newer private QA build
            self.assertTrue(actual.can_install)
            actual = check(sample(version="0.0.2", file="AccordCode-0.0.2-linux-x86_64.tar.gz"))
            self.assertTrue(actual.available)
            self.assertEqual(check(sample(version="0.0.0", file="AccordCode-0.0.0-linux-x86_64.tar.gz")).status, "ahead")
            (Path(root)/"revision").unlink()
            self.assertEqual(check(manifest).status, "unknown_revision")

    def test_package_manager_update(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source_text, command = update_check.update_instructions(root)
            self.assertEqual(command, update_check.INSTALL_COMMAND)
            self.assertIn("CLI and Desktop", source_text)
            (root / "install-method").write_text("pacman\n")
            package_text, command = update_check.update_instructions(root)
            self.assertIsNone(command)
            self.assertIn("AUR", package_text)
            self.assertIn("Do not run", package_text)

    def test_redirect(self):
        req = Request(update_check.MANIFEST)
        redirect = update_check.ReleaseRedirect()
        for url in [
            "https://github.com/erskrayy/accordcode/releases/download/v0.0.1/linux-install-manifest.json",
            "https://release-assets.githubusercontent.com/github-production-release-asset/123/abc12-3def?sig=fixture",
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/123/abc12-3def?sig=fixture",
        ]:
            with self.subTest(url=url):
                self.assertEqual(redirect.redirect_request(req,None,302,"",{},url).full_url, url)
        for url in [
            "http://github.com/erskrayy/accordcode/releases/download/v0.0.1/linux-install-manifest.json",
            "https://evil.invalid/",
            "https://github.com/another/repo/releases/download/v0.0.1/linux-install-manifest.json",
            "https://github.com@evil.invalid/erskrayy/accordcode/releases/download/v0.0.1/linux-install-manifest.json",
            "https://github.com/erskrayy/accordcode/releases/download/v0.0.1/other.json",
            "https://release-assets.githubusercontent.com/unexpected?sig=fixture",
        ]:
            with self.subTest(url=url), self.assertRaises(OSError):
                redirect.redirect_request(req,None,302,"",{},url)

if __name__=="__main__":
    unittest.main()
