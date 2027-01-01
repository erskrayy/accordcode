"""Reproducible packaging, owner approval and signature gates."""
import json
import shutil
import sys
import unittest
from release_fixture import Fixture, BUNDLE, client, run


class PackageLinux(Fixture):
    def test_exact_commit_reproducibility_and_offline(self):
        second = self.root/"second"
        self.package(second)
        for path in second.iterdir():
            self.assertEqual(path.read_bytes(), (self.original/path.name).read_bytes(), path.name)
        self.assertEqual(self.data["revision"], self.rev)
        self.assertEqual(self.data["artifacts"][BUNDLE]["sha256"], client.digest(self.archive))
        cdx = json.loads((second/"release.cdx.json").read_bytes())
        self.assertEqual(cdx["bomFormat"], "CycloneDX")
        self.assertGreater(len(cdx["components"]), 250)
        provenance = json.loads((second/"provenance.json").read_bytes())
        self.assertEqual(provenance["predicate"]["buildDefinition"]["externalParameters"]["revision"], self.rev)
        self.assertFalse((second/client.LINUX).exists())
        self.assertNotEqual(run("bash", self.installer, "--bundle", second/BUNDLE, "--cli-only",
                                env=self.env).returncode, 0)
        self.seal(second, self.key)
        run("bash", self.installer, "--bundle", second/BUNDLE, "--cli-only", env=self.env, check=True)
        self.assertEqual((self.current/"revision").read_text().strip(), self.rev)

    def test_wrong_owner_and_modified_artifact(self):
        before = self.manifest.read_bytes()
        self.assertNotEqual(self.seal(self.dist, self.wrong, False).returncode, 0)
        self.archive.write_bytes(b"modified")
        self.assertNotEqual(self.seal(self.dist, self.key, False).returncode, 0)
        self.assertEqual(self.manifest.read_bytes(), before)
        self.assertNotEqual(run(sys.executable, "-IB", self.tool, "pin", self.key).returncode, 0)
        self.assertNotEqual(run(sys.executable, "-IB", self.tool, "sign", self.dist, "--approve", "0"*64,
                                "--key", self.key).returncode, 0)

    def test_dirty_and_interrupted_output(self):
        file = self.repo/"Cargo.toml"
        before = file.read_bytes()
        try:
            file.write_bytes(before+b"\n")
            self.assertIn("Commit changes", self.package(self.root/"dirty", False).stderr)
        finally:
            file.write_bytes(before)
        saved = self.archive.read_bytes()
        self.assertNotEqual(self.package(self.dist, False).returncode, 0)
        self.assertEqual(saved, self.archive.read_bytes())

    def test_bootstrap_digest_before_python_in_bash_and_fish(self):
        import os
        from pathlib import Path
        command = self.seal(self.dist, self.key).stdout.splitlines()[-1]
        curl = self.root/"curl"
        curl.write_text('#!/bin/sh\ncp "$PAYLOAD" client\n')
        curl.chmod(0o700)
        env = dict(self.env, PATH=str(self.root)+":"+os.environ["PATH"], PAYLOAD=str(self.dist/"release_client.py"))
        for shell in (["bash"] + (["fish"] if shutil.which("fish") else [])):
            with self.subTest(shell=shell):
                result = run(shell, "-c", command+" --help", env=env)
                self.assertEqual(result.returncode, 0, result.stderr)
                fake = self.root/"fake"
                fake.write_text("raise SystemExit(0)")
                self.assertNotEqual(run(shell, "-c", command+" --help",
                                        env=dict(env, PAYLOAD=str(fake))).returncode, 0)


if __name__ == "__main__":
    unittest.main()
