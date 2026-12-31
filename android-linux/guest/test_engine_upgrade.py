"""Durable engine upgrade transaction and bootstrap hash wire tests."""
import hashlib
import io
import json
import os
from pathlib import Path
import tempfile
import sys
import unittest
from unittest.mock import patch, Mock
import bootstrap

SOURCE = Path(__file__).with_name("provision.sh").read_text()
CODE = SOURCE.split("<<'ACCORD_ENGINE_UPGRADE_PY'\n",1)[1].split("\nACCORD_ENGINE_UPGRADE_PY",1)[0]


def executable(path, body):
    path.write_text("#!/bin/sh\n"+body+"\n")
    path.chmod(0o755)


class TransactionTest(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory()
        self.base=Path(self.tmp.name)
        self.state=self.base/"state"; self.state.mkdir()
        self.runtime=self.base/"runtime"; self.runtime.mkdir()
        self.seed=self.base/"seed"; self.seed.mkdir()
        self.scope={"__name__":"fixture"}
        exec(compile(CODE,"<guest-upgrade>","exec"),self.scope)
        self.files={k:self.runtime/k for k in ("engine","bootstrap","service")}
        executable(self.files["engine"],'echo old-version; exit 0')
        self.files["bootstrap"].write_text("old bootstrap")
        self.files["service"].write_text("old service")
        executable(self.seed/"accordcode-linux-aarch64",'echo "accordcode 0.0.1 (contract 1)"; exit 0')
        (self.seed/"bootstrap.py").write_text("new bootstrap")
        (self.seed/"accordcode-embedded.service").write_text("new service")
        self.harness=self.base/"harness"
        for name in ("harness.py","harness_pty.py"):
            (self.seed/name).write_text("never execute "+name)
        (self.seed/"harness.sha256").write_text("".join(self.hash(self.seed/name)+"  "+name+"\n" for name in ("harness.py","harness_pty.py")))
        self.old=self.hash(self.files["engine"])
        self.new=self.hash(self.seed/"accordcode-linux-aarch64")
        (self.seed/"engine.sha256").write_text(self.new+"  accordcode-linux-aarch64\n")
        self.marker=self.state/"provisioned-v1"; self.marker.write_text(self.old+"\n")
        self.flag=self.runtime/".upgrade-pending"
        self.pending=self.state/"engine-upgrade-pending"
        self.rollback=self.state/"engine-upgrade-rollback-v1"
        self.run=self.base/"run"; self.run.mkdir()
        self.dropin=self.base/"dropin"/"upgrade.conf"
        self.ack=self.run/"upgrade-committed"
        self.receipt=self.run/"upgrade-ready"
        self.commands=[]
        self.events=[]
        self.scope.update(STATE=self.state,MARKER=self.marker,PENDING=self.pending,ROLLBACK=self.rollback,
                          FLAG=self.flag,DROPIN=self.dropin,RUN=self.run,ACK=self.ack,RECEIPT=self.receipt,
                          FILES=self.files,HARNESS_DIR=self.harness,HARNESS_OWNER=os.getuid(),HARNESS_GROUP=os.getgid(),ctl=lambda *args:self.commands.append(args),
                          emit=lambda *args,**kwargs:self.events.append((args,kwargs)))
        self.old_bytes={k:v.read_bytes() for k,v in self.files.items()}
        self.user=self.base/"user-project"; self.user.mkdir()
        (self.user/"preserve").write_text("untouched")
    def tearDown(self):
        self.tmp.cleanup()
    @staticmethod
    def hash(p):
        return hashlib.sha256(p.read_bytes()).hexdigest()
    def check_old(self):
        self.assertEqual(self.marker.read_text(),self.old+"\n")
        self.assertEqual({k:v.read_bytes() for k,v in self.files.items()},self.old_bytes)
        self.assertFalse(self.pending.exists())
        self.assertFalse(self.flag.exists())
        self.assertFalse(self.dropin.exists())
        self.assertEqual((self.user/"preserve").read_text(),"untouched")
    def successful_receipt(self,target):
        # Old marker must remain throughout swap and health probe.
        self.assertEqual(self.marker.read_text(),self.old+"\n")
        self.assertEqual(target,self.new)
        self.assertTrue(self.pending.exists())
        self.assertTrue(self.flag.exists())
        self.assertEqual(self.hash(self.files["engine"]),self.new)
        self.assertIn(self.new,self.dropin.read_text())
        self.assertEqual((self.harness/"harness.py").read_bytes(),(self.seed/"harness.py").read_bytes())
        self.assertEqual((self.harness/"harness_pty.py").stat().st_mode & 0o777,0o644)
    def use_same_engine(self):
        # Seed already has the exact installed engine; only support files differ.
        self.files["engine"].write_bytes((self.seed/"accordcode-linux-aarch64").read_bytes())
        self.old=self.new
        self.marker.write_text(self.new+"\n")
        self.old_bytes["engine"]=self.files["engine"].read_bytes()

    def test_same_engine_support_repair_commits_after_health(self):
        self.use_same_engine()
        def receipt(target):
            self.successful_receipt(target)
            self.assertFalse((self.pending/"health-commit.sha256").exists())
        self.scope["wait_receipt"]=receipt
        self.scope["upgrade"](self.seed)
        self.assertEqual(self.files["bootstrap"].read_text(),"new bootstrap")
        self.assertEqual(self.files["service"].read_text(),"new service")
        self.assertTrue((self.rollback/"health-commit.sha256").is_file())
        self.assertFalse(self.pending.exists())

    def test_harness_only_repair_does_not_skip_matching_engine_and_support(self):
        self.use_same_engine()
        self.files["bootstrap"].write_bytes((self.seed/"bootstrap.py").read_bytes())
        self.files["service"].write_bytes((self.seed/"accordcode-embedded.service").read_bytes())
        self.harness.mkdir(mode=0o755)
        (self.harness/"harness.py").write_text("stale signed script")
        (self.harness/"harness_pty.py").write_text("stale signed PTY")
        self.scope["wait_receipt"]=self.successful_receipt
        self.scope["upgrade"](self.seed)
        self.assertEqual((self.harness/"harness.py").read_bytes(),(self.seed/"harness.py").read_bytes())
        self.assertTrue((self.rollback/"health-commit.sha256").is_file())
        self.commands.clear()
        # With the exact current payload, ordinary startup must not start a
        # new upgrade transaction or re-provision existing user data.
        self.scope["upgrade"](self.seed)
        self.assertNotIn(("stop","accordcode-embedded.service"),self.commands)
        self.assertIn(("start","--no-block","accordcode-embedded.service"),self.commands)
        self.assertEqual((self.user/"preserve").read_text(),"untouched")

    def test_same_engine_swapped_without_receipt_recovers_old_support(self):
        self.use_same_engine()
        self.scope["prepare"](self.seed,self.old,self.new)
        self.scope["atomic_write"](self.flag,(self.new+"\n").encode(),0o644)
        for name,path in self.files.items():
            self.scope["atomic_copy"](self.pending/("new-"+name),path,self.scope["MODES"][name])
        self.scope["recover"]()
        self.check_old()

    def test_same_engine_proven_health_recovery(self):
        self.use_same_engine()
        self.scope["prepare"](self.seed,self.old,self.new)
        self.scope["atomic_write"](self.flag,(self.new+"\n").encode(),0o644)
        for name,path in self.files.items():
            self.scope["atomic_copy"](self.pending/("new-"+name),path,self.scope["MODES"][name])
        journal_digest=self.hash(self.pending/"journal.json")
        self.scope["atomic_write"](self.pending/"health-commit.sha256",(journal_digest+"\n").encode(),0o600)
        self.scope["recover"]()
        self.assertEqual(self.files["bootstrap"].read_text(),"new bootstrap")
        self.assertFalse(self.pending.exists())

    def test_success_commit_and_previous_runtime_preserved(self):
        self.scope["wait_receipt"]=self.successful_receipt
        self.scope["upgrade"](self.seed)
        self.assertEqual(self.marker.read_text(),self.new+"\n")
        self.assertEqual(self.ack.read_text(),self.new+"\n")
        self.assertEqual(self.files["bootstrap"].read_text(),"new bootstrap")
        self.assertEqual(self.hash(self.rollback/"old-engine"),self.old)
        self.assertFalse(self.pending.exists())
        self.assertFalse(self.flag.exists())
        self.assertFalse(self.dropin.exists())
        self.assertEqual((self.user/"preserve").read_text(),"untouched")
        self.assertIn(("stop","accordcode-embedded.service"),self.commands)
    def test_health_failure_rolls_back_all_runtime_files(self):
        def bad_receipt(target):
            self.successful_receipt(target)
            raise RuntimeError("fixture failure")
        self.scope["wait_receipt"]=bad_receipt
        with self.assertRaises(RuntimeError):
            self.scope["upgrade"](self.seed)
        self.check_old()
        self.assertFalse(self.ack.exists())
    def test_corrupt_harness_rejected_before_service_stop(self):
        (self.seed/"harness_pty.py").write_text("corrupt")
        with self.assertRaises(ValueError):
            self.scope["upgrade"](self.seed)
        self.check_old()
        self.assertFalse(self.harness.exists())
        self.assertNotIn(("stop","accordcode-embedded.service"),self.commands)

    def test_failed_version_preflight_does_not_swap(self):
        executable(self.seed/"accordcode-linux-aarch64","exit 7")
        (self.seed/"engine.sha256").write_text(self.hash(self.seed/"accordcode-linux-aarch64")+"  accordcode-linux-aarch64\n")
        with self.assertRaises(Exception):
            self.scope["upgrade"](self.seed)
        self.check_old()
        self.assertNotIn(("stop","accordcode-embedded.service"),self.commands)
    def test_wrong_version_preflight_does_not_swap(self):
        executable(self.seed/"accordcode-linux-aarch64",'echo "accordcode 0.1.7 (contract 1)"; exit 0')
        (self.seed/"engine.sha256").write_text(self.hash(self.seed/"accordcode-linux-aarch64")+"  accordcode-linux-aarch64\n")
        with self.assertRaises(ValueError):
            self.scope["upgrade"](self.seed)
        self.check_old()
        self.assertNotIn(("stop","accordcode-embedded.service"),self.commands)
    def test_interrupted_partial_swap_recovers_old_runtime(self):
        self.scope["prepare"](self.seed,self.old,self.new)
        self.scope["atomic_write"](self.flag,(self.new+"\n").encode(),0o644)
        self.scope["atomic_copy"](self.pending/"new-engine",self.files["engine"],0o755)
        self.scope["recover"]()
        self.check_old()
    def test_interrupted_after_health_commit_keeps_committed_runtime(self):
        self.scope["prepare"](self.seed,self.old,self.new)
        self.scope["atomic_write"](self.flag,(self.new+"\n").encode(),0o644)
        for name,path in self.files.items():
            self.scope["atomic_copy"](self.pending/("new-"+name),path,self.scope["MODES"][name])
        self.scope["write_marker"](self.new)
        self.scope["recover"]()
        self.assertEqual(self.marker.read_text(),self.new+"\n")
        self.assertEqual(self.hash(self.files["engine"]),self.new)
        self.assertFalse(self.flag.exists()); self.assertFalse(self.pending.exists())
        self.assertEqual(self.hash(self.rollback/"old-engine"),self.old)


class BootstrapHashTest(unittest.TestCase):
    def test_hash_ready_wire(self):
        r,w=os.pipe()
        try:
            bootstrap.status(w,"progress",phase="engine-upgrade-ready",engine_sha256="a"*64)
            message=json.loads(os.read(r,512))
            self.assertEqual(message,{"version":1,"status":"progress","phase":"engine-upgrade-ready","engine_sha256":"a"*64})
            with self.assertRaises(ValueError):
                bootstrap.status(w,"progress",phase="engine-upgrade-ready",engine_sha256="secret")
        finally:
            os.close(w);os.close(r)
    def test_bootstrap_support_hash_wire(self):
        r,w=os.pipe()
        try:
            bootstrap.status(w,"progress",phase="engine-upgrade-ready",engine_sha256="a"*64,bootstrap_sha256="b"*64)
            self.assertEqual(json.loads(os.read(r,512))["bootstrap_sha256"],"b"*64)
            with self.assertRaises(ValueError):
                bootstrap.status(w,"ready",bootstrap_sha256="b"*64)
        finally:
            os.close(r);os.close(w)

    def test_upgrade_bootstrap_failure_is_left_to_root_rollback(self):
        r,w=os.pipe()
        child=Mock()
        child.stdin=io.BytesIO()
        child.stdout=io.BytesIO(b"failed:engine\n")
        child.wait.return_value=1
        child.poll.return_value=1
        request={"version":1,"token":"a"*64,"keyring":"b"*64,"project":"fixture"}
        try:
            with patch.object(sys,"argv",["bootstrap.py"]), patch.object(os,"geteuid",return_value=1000), \
                 patch.dict(os.environ,{"ACCORDCODE_UPGRADE_HASH":"c"*64,"XDG_RUNTIME_DIR":str(bootstrap.RUN)}), \
                 patch.object(bootstrap,"wait_for_upgrade_worker",return_value="c"*64), \
                 patch.object(bootstrap,"handshake",return_value=(w,request.copy())), \
                 patch.object(bootstrap.subprocess,"Popen",return_value=child), \
                 patch.object(bootstrap,"status") as status:
                self.assertEqual(bootstrap.main(),1)
                # The root worker detects the stopped service and restores the
                # prior runtime before it alone announces the terminal failure.
                status.assert_not_called()
        finally:
            os.close(r)
    def test_pending_runtime_expected_hash(self):
        with tempfile.TemporaryDirectory() as d:
            flag=Path(d)/"pending";flag.touch()
            with patch.object(bootstrap,"UPGRADE_FLAG",flag), patch.object(bootstrap,"installed_engine_hash",return_value="a"*64),\
                 patch.dict(os.environ,{"ACCORDCODE_UPGRADE_HASH":"a"*64}):
                self.assertEqual(bootstrap.wait_for_upgrade_worker(),"a"*64)
            with patch.object(bootstrap,"UPGRADE_FLAG",flag), patch.object(bootstrap,"installed_engine_hash",return_value="b"*64),\
                 patch.dict(os.environ,{"ACCORDCODE_UPGRADE_HASH":"a"*64}):
                with self.assertRaises(bootstrap.StartupFailure):
                    bootstrap.wait_for_upgrade_worker()


if __name__=="__main__":
    unittest.main()
