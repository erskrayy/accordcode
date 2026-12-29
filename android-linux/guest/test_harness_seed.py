"""Fresh manager provisioning uses the same verified code as upgrade."""
import hashlib
import os
from pathlib import Path
import tempfile
import unittest

SOURCE = Path(__file__).with_name("provision.sh").read_text()
CODE = SOURCE.split("<<'ACCORD_HARNESS_INSTALL_PY'\n",1)[1].split("\nACCORD_HARNESS_INSTALL_PY",1)[0]

class HarnessSeedTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.base = Path(self.tmp.name)
        self.seed = self.base / "seed"
        self.seed.mkdir()
        self.dest = self.base / "manager"
        self.scope = {"__name__":"fixture"}
        stub = CODE.rsplit("deploy_harness(harness_payload(",1)[0]
        exec(compile(stub, "<fresh manager>", "exec"), self.scope)
        self.scope.update(HARNESS_DIR=self.dest,HARNESS_OWNER=os.getuid(),HARNESS_GROUP=os.getgid())
        self.names = ("harness.py","harness_pty.py")
        for name in self.names:
            (self.seed / name).write_text("never executed:"+name)
        (self.seed / "harness.sha256").write_text(self.sums())
    def tearDown(self):
        self.tmp.cleanup()
    def sums(self):
        return "".join(hashlib.sha256((self.seed / n).read_bytes()).hexdigest()+"  "+n+"\n" for n in self.names)
    def deploy(self):
        self.scope["deploy_harness"](self.scope["harness_payload"](self.seed))
    def test_fresh_valid_manager(self):
        self.deploy()
        self.assertEqual(self.dest.stat().st_mode & 0o777,0o755)
        for name in self.names:
            self.assertEqual((self.dest/name).read_bytes(),(self.seed/name).read_bytes())
            self.assertEqual((self.dest/name).stat().st_mode & 0o777,0o644)
        self.deploy()
    def test_hash_and_exact_filename_rejection(self):
        (self.seed/"harness_pty.py").write_text("corrupt")
        with self.assertRaises(ValueError): self.deploy()
        self.assertFalse(self.dest.exists())
        (self.seed/"harness.sha256").write_text(self.sums()+"a"*64+"  ../../evil\n")
        with self.assertRaises(ValueError): self.deploy()
        self.assertFalse(self.dest.exists())
    def test_noncanonical_manifest_rejected(self):
        (self.seed/"harness.sha256").write_bytes(self.sums().replace("\n","\r\n").encode())
        with self.assertRaises(ValueError): self.deploy()
        self.assertFalse(self.dest.exists())
    def test_symlink_rejected(self):
        outside=self.base/"outside";outside.write_text("untouched")
        (self.seed/"harness.py").unlink()
        (self.seed/"harness.py").symlink_to(outside)
        (self.seed/"harness.sha256").write_text(self.sums())
        with self.assertRaises(ValueError): self.deploy()
        self.assertEqual(outside.read_text(),"untouched")
    def test_destination_directory_symlink_rejected(self):
        outside=self.base/"outside";outside.mkdir()
        self.dest.symlink_to(outside)
        with self.assertRaises(ValueError): self.deploy()
        self.assertEqual(list(outside.iterdir()),[])
    def test_upgrade_and_fresh_verifier_identical(self):
        upgrade=SOURCE.split("<<'ACCORD_ENGINE_UPGRADE_PY'\n",1)[1].split("\nACCORD_ENGINE_UPGRADE_PY",1)[0]
        helper=CODE.split("# Verified, signed-APK",1)[1].split("\ndeploy_harness(harness_payload(",1)[0].strip()
        self.assertIn(helper,upgrade)
