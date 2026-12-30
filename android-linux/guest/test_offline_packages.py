"""Test the exact Python verifier embedded in the guest provision script."""
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest

SOURCE = Path(__file__).with_name("provision.sh").read_text()
VERIFIER = SOURCE.split("<<'ACCORD_OFFLINE_PY'\n", 1)[1].split("\nACCORD_OFFLINE_PY", 1)[0]
NAME = "fixture_1_arm64.deb"
DATA = b"fixture only"
PIN = {"filename": NAME, "size": len(DATA), "sha256": hashlib.sha256(DATA).hexdigest(),
       "url": "https://deb.debian.org/debian/pool/main/f/fixture/" + NAME}


def check(entries, packages=None, raw_manifest=None):
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        manifest, archive, destination = (base / "manifest.json", base / "packages.tar", base / "dest")
        destination.mkdir()
        manifest.write_text(raw_manifest or json.dumps({"version": 1, "architecture": "arm64",
                                                         "packages": packages if packages is not None else [PIN]}))
        with tarfile.open(archive, "w", format=tarfile.USTAR_FORMAT) as tf:
            for name, data, kind in entries:
                member = tarfile.TarInfo(name)
                member.type = kind
                member.size = len(data)
                if kind == tarfile.SYMTYPE:
                    member.linkname = "/etc/passwd"
                tf.addfile(member, io.BytesIO(data))
        result = subprocess.run([sys.executable, "-c", VERIFIER, str(manifest), str(archive), str(destination)],
                                capture_output=True)
        return result.returncode, {p.name: p.read_bytes() for p in destination.iterdir()}


class OfflineVerifierTest(unittest.TestCase):
    def test_valid(self):
        self.assertEqual(check([(NAME, DATA, tarfile.REGTYPE)]), (0, {NAME: DATA}))

    def test_checksum_mismatch(self):
        self.assertNotEqual(check([(NAME, b"x"*len(DATA), tarfile.REGTYPE)])[0], 0)

    def test_paths_duplicates_and_links(self):
        for entries in (
                [("../"+NAME, DATA, tarfile.REGTYPE)],
                [(NAME, DATA, tarfile.REGTYPE), (NAME, DATA, tarfile.REGTYPE)],
                [(NAME, b"", tarfile.SYMTYPE)],
                [(NAME, DATA, tarfile.REGTYPE), ("extra.deb", DATA, tarfile.REGTYPE)],
                []):
            with self.subTest(entries=entries):
                self.assertNotEqual(check(entries)[0], 0)

    def test_manifest_pins(self):
        for packages in ([PIN, PIN], [dict(PIN, filename="../"+NAME)],
                         [dict(PIN, url="https://untrusted.invalid/"+NAME)],
                         [dict(PIN, size=True)]):
            with self.subTest(packages=packages):
                self.assertNotEqual(check([(NAME, DATA, tarfile.REGTYPE)], packages=packages)[0], 0)
        bad='{"version":1,"version":1,"architecture":"arm64","packages":'+json.dumps([PIN])+'}'
        self.assertNotEqual(check([(NAME, DATA, tarfile.REGTYPE)], raw_manifest=bad)[0], 0)


if __name__ == "__main__":
    unittest.main()
