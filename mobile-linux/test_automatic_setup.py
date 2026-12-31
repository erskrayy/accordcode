"""Host automation regression tests (no VM, no network, no provider keys).

Extract the helper from the actual single-file bootstrap, so tests also cover
the code delivered to older published runtime archives.
"""
import subprocess
import tempfile
import types
import unittest
from pathlib import Path
from unittest.mock import MagicMock, patch

source = (Path(__file__).parent/"bootstrap.sh").read_text()
helper = source.split("<<'PYAUTO'\n", 1)[1].split("\nPYAUTO", 1)[0]
module = types.ModuleType("automatic_setup")
exec(compile(helper, "automatic_setup.py", "exec"), module.__dict__)


class AutomaticSetupTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.state = self.root/"vm"
        self.state.mkdir(mode=0o700)
        for name in ("disk.qcow2", "seed.iso", "client", "known_hosts"):
            (self.state/name).write_text("preserve " + name)
        self.vm = MagicMock()
        self.vm.SSH_PORT = 2222
        self.vm.API_PORT = 8787
        self.vm.GUEST_PACKAGES = ("bubblewrap", "libsecret-tools")
        self.generation = self.root/"generation"
        self.generation.mkdir()
        (self.generation/"accordcode-linux-aarch64").write_text("synthetic binary")
        self.setup = module.Setup(self.vm, self.state, self.generation, "0.1.5")
        self.setup.ssh = MagicMock(return_value=subprocess.CompletedProcess([], 0, "", ""))

    def test_running_api_refuses_competing_agent(self):
        with patch.object(module, "port_open", return_value=True), patch.object(self.setup, "boot") as boot:
            self.assertEqual(self.setup.run(), 20)
            boot.assert_not_called()

    def test_automation_sequence(self):
        with patch.object(module, "port_open", return_value=False), patch.object(self.setup, "boot") as boot, patch.object(self.setup, "guest_occupied", return_value=False), patch.object(self.setup, "provision") as provision, patch.object(self.setup, "engine") as engine:
            self.assertEqual(self.setup.run(), 0)
            boot.assert_called_once()
            provision.assert_called_once()
            engine.assert_called_once()

    def test_existing_guest_agent_not_replaced(self):
        with patch.object(module, "port_open", return_value=False), patch.object(self.setup, "boot"), patch.object(self.setup, "guest_occupied", return_value=True), patch.object(self.setup, "engine") as engine:
            self.assertEqual(self.setup.run(), 20)
            engine.assert_not_called()

    def test_resume_never_initializes_existing_disk(self):
        (self.state/"qemu.pid").write_text("1024")
        before = (self.state/"disk.qcow2").read_bytes()
        with patch.object(module.os, "kill", return_value=None), patch.object(module.subprocess, "run") as run:
            self.setup.boot()
            run.assert_not_called()
        self.vm.initialize.assert_not_called()
        self.setup.ssh.assert_called_once_with("true", timeout=15, capture=True, check=False)
        self.assertEqual((self.state/"disk.qcow2").read_bytes(), before)

    def test_first_boot_initializes_only_absent_state(self):
        self.setup.state = self.root/"new-vm"
        def initialize(path):
            path.mkdir(mode=0o700)
            for name in ("disk.qcow2", "seed.iso", "client", "known_hosts"):
                (path/name).write_text("created")
        self.vm.initialize.side_effect = initialize
        with patch.object(module, "port_open", return_value=False), patch.object(module.subprocess, "run") as run:
            self.setup.boot()
            run.assert_called_once()
        self.vm.initialize.assert_called_once_with(self.setup.state)
        self.assertTrue((self.setup.state/"disk.qcow2").exists())

    def test_proven_stale_marker_restarts_only_qemu(self):
        pid = self.state/"qemu.pid"
        pid.write_text("1024")
        with patch.object(module.os, "kill", side_effect=ProcessLookupError), patch.object(module, "port_open", return_value=False), patch.object(module.subprocess, "run") as run:
            self.setup.boot()
            run.assert_called_once()
        self.assertFalse(pid.exists())
        self.vm.initialize.assert_not_called()
        self.assertEqual((self.state/"disk.qcow2").read_text(), "preserve disk.qcow2")

    def test_stale_marker_plus_ssh_port_fails_closed(self):
        pid = self.state/"qemu.pid"
        pid.write_text("1024")
        with patch.object(module.os, "kill", side_effect=ProcessLookupError), patch.object(module, "port_open", return_value=True), patch.object(module.subprocess, "run") as run:
            with self.assertRaises(RuntimeError):
                self.setup.boot()
            run.assert_not_called()
        self.assertTrue(pid.exists())

    def test_incomplete_guest_preserved(self):
        (self.state/"seed.iso").unlink()
        with self.assertRaises(RuntimeError):
            self.setup.check_state()
        self.assertEqual((self.state/"disk.qcow2").read_text(), "preserve disk.qcow2")

    def test_existing_newer_engine_not_replaced(self):
        self.setup.ssh.return_value.stdout = "accordcode 0.2.0 (contract 1)"
        with patch.object(module.subprocess, "run") as run:
            self.setup.engine()
            run.assert_not_called()
        self.setup.ssh.assert_called_once()

    def test_reset_series_stages_replacement_for_known_legacy_engine(self):
        self.setup.version = "0.0.1"
        self.setup.ssh.return_value.stdout = "accordcode 0.1.9 (contract 1)"
        with patch.object(module.subprocess, "run") as scp, self.assertRaises(RuntimeError):
            self.setup.engine()
        scp.assert_called_once()

    def test_unknown_engine_fails_without_overwriting(self):
        self.setup.ssh.return_value.stdout = "unknown custom binary"
        with self.assertRaises(RuntimeError):
            self.setup.engine()
        self.setup.ssh.assert_called_once()

    def test_staged_binary_verified_before_promote(self):
        def command(cmd, **kwargs):
            out = ("ACCORD_ENGINE_MISSING" if cmd.startswith("if test") else
                   "accordcode 9.0.0 (contract 1)" if cmd.endswith("--version") else "")
            return subprocess.CompletedProcess([], 0, out, "")
        self.setup.ssh.side_effect = command
        with patch.object(module.subprocess, "run") as scp:
            with self.assertRaises(RuntimeError):
                self.setup.engine()
            scp.assert_called_once()
        commands = [c.args[0] for c in self.setup.ssh.call_args_list]
        self.assertFalse(any(c.startswith("mv -f") for c in commands))
        self.assertTrue(commands[-1].startswith("rm -f /home/accord/.local/bin/.accordcode-new-"))

    def test_guest_package_repair(self):
        self.setup.ssh.side_effect = [
            subprocess.CompletedProcess([], 2), # cloud-init degraded
            subprocess.CompletedProcess([], 1), # missing dependencies
            subprocess.CompletedProcess([], 0), # apt retry
            subprocess.CompletedProcess([], 0), # readiness verification
        ]
        self.setup.provision()
        commands=[c.args[0] for c in self.setup.ssh.call_args_list]
        self.assertIn("sudo apt-get update && sudo apt-get install -y --no-install-recommends", commands[2])
        self.assertIn("test -x /usr/local/bin/accordcode-vm-serve", commands[-1])

    def test_host_key_mismatch_stops_setup(self):
        setup = module.Setup(self.vm, self.state, self.generation, "0.1.5")
        self.vm.ssh_options.return_value = ["-o", "StrictHostKeyChecking=yes"]
        with patch.object(module.subprocess, "run", return_value=subprocess.CompletedProcess([], 255, "", "Host key verification failed.")) as ssh:
            with self.assertRaises(RuntimeError):
                setup.ssh("true", capture=True, check=False)
            self.assertIn("StrictHostKeyChecking=yes", ssh.call_args.args[0])


if __name__ == "__main__":
    unittest.main()
