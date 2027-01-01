"""Standalone CLI and Linux installer must share one fail-closed policy."""
import json
import os
from pathlib import Path
import unittest
from release_fixture import Fixture, ROOT, client, run, CLI


class Standalone(Fixture):
    def apply(self, *, success=True, args=()):
        exe = self.root/"bin"/"accordcode"
        result = run("bash", self.installer, "--manifest", self.manifest, "--dir", exe.parent,
                     "--target", client.host(), *args, env=self.env)
        self.assertEqual(result.returncode == 0, success, result.stdout+result.stderr)
        return exe

    def test_signed_standalone(self):
        exe = self.apply()
        self.assertEqual(exe.read_bytes(), (self.dist/CLI).read_bytes())
        self.assertEqual(exe.stat().st_mode & 0o777, 0o755)
        self.apply()
        before = exe.read_bytes()
        (self.dist/CLI).write_bytes(b"corrupt")
        self.data["build"] += 1
        self.resign()
        self.apply(success=False)
        self.assertEqual(exe.read_bytes(), before)
        self.apply(success=False, args=("--version", "1.2.3"))

    def test_wrong_version_and_duplicate_build(self):
        exe = self.apply()
        before = exe.read_bytes()
        (self.dist/CLI).write_bytes(before.replace(b"0.0.1", b"0.0.2"))
        self.data["artifacts"][CLI]["sha256"] = client.digest(self.dist/CLI)
        self.resign()
        self.apply(success=False)
        self.data["build"] += 1
        self.resign()
        self.apply(success=False)
        self.assertEqual(before, exe.read_bytes())

    def test_symlink_and_tampered_manifest(self):
        real = self.root/"real"
        real.write_text("unchanged")
        (self.root/"bin").mkdir()
        (self.root/"bin/accordcode").symlink_to(real)
        self.apply(success=False)
        self.assertEqual(real.read_text(), "unchanged")
        self.manifest.write_bytes(b'{"version":"9.9.9"}')
        self.apply(success=False)

    def test_compiled_cli_unsigned_and_wrong_pin(self):
        cli = Path(os.environ.get("ACCORDCODE_BIN", ROOT/"target/debug/accordcode"))
        if not cli.exists():
            self.skipTest("build the debug CLI to exercise the compiled entrypoint")
        target = self.root/"accordcode"
        target.write_text("previous")
        self.resign(key=self.wrong)
        for action in ("--check", "--apply"):
            self.assertNotEqual(run(cli, "update", action, "--binary", target, "--manifest", self.manifest,
                                    "--json", env=self.env).returncode, 0)
        self.assertEqual(target.read_text(), "previous")

    def test_url_policy(self):
        for url in ["https://user:pass@github.com/x", "http://example.org/a", "file:///etc/hosts",
                    "https://github.com/x\n", "http://localhost:dummy@evil.invalid/artifact"]:
            with self.assertRaises(ValueError):
                client.safe_url(url)
        redirect = client.Redirect("https://github.com/erskrayy/accordcode/releases/latest/download/manifest.json")
        for url in ["https://evil.invalid/", "https://github.com/other/repo/releases/download/v1/manifest.json",
                    "http://github.com/", "https://objects.githubusercontent.com:8443/x"]:
            with self.assertRaises(ValueError):
                redirect.redirect_request(None,None,302,"",{},url)


if __name__ == "__main__":
    unittest.main()
