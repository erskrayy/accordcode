import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
import argparse
import hashlib
import vm

class VMTest(unittest.TestCase):
    def test_official_digest_parsing(self):
        digest = "a" * 128
        self.assertEqual(vm.expected_digest(f"{digest}  {vm.IMAGE}\n"), digest)
        for invalid in ("bad", f"abc {vm.IMAGE}", f"{digest}  {vm.IMAGE}\n{digest}  {vm.IMAGE}"):
            with self.assertRaises(RuntimeError):
                vm.expected_digest(invalid)

    def test_checksum(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "image"
            path.write_bytes(b"vm-fixture")
            vm.verify_image(path, hashlib.sha512(path.read_bytes()).hexdigest())
            with self.assertRaises(RuntimeError):
                vm.verify_image(path, "0" * 128)

    def test_project_names(self):
        for valid in ("a", "minefame-prod", "AccordCode_1"):
            self.assertEqual(vm.project(valid), valid)
        for invalid in ("../a", ".", "..", "a/b", "a\\b", "a;id", "a b", "-foo", "x"*65, ""):
            with self.assertRaises(argparse.ArgumentTypeError):
                vm.project(invalid)

    def test_vm_is_local_only(self):
        cmd = vm.qemu_command(Path("/tmp/vm"), 1536, Path("/firmware.fd"))
        self.assertEqual(cmd[0], "qemu-system-aarch64")
        self.assertIn("virt", cmd)
        self.assertIn("user,id=net0,hostfwd=tcp:127.0.0.1:2222-:22", cmd)
        self.assertNotIn("-virtfs", cmd)
        self.assertNotIn("-fsdev", cmd)
        self.assertNotIn("-enable-kvm", cmd)
        self.assertIn("if=none,id=seed,format=raw,readonly=on,file=/tmp/vm/seed.iso", cmd)
        with self.assertRaises(RuntimeError):
            vm.qemu_command(Path("/tmp/vm,other"), 1536, Path("/firmware.fd"))
        with self.assertRaises(RuntimeError):
            vm.qemu_command(Path("/tmp/vm"), 8192, Path("/firmware.fd"))

    def test_pinned_ssh_loopback_forward(self):
        with patch.object(vm.sp, "run") as run:
            vm.ssh(Path("/tmp/vm"), "echo hi", forward=True)
            argv = run.call_args.args[0]
            self.assertIn("StrictHostKeyChecking=yes", argv)
            self.assertIn("UserKnownHostsFile=/tmp/vm/known_hosts", argv)
            self.assertIn("127.0.0.1:8787:127.0.0.1:8787", argv)
            self.assertIn("ExitOnForwardFailure=yes", argv)
            self.assertIn("accord@127.0.0.1", argv)
            self.assertEqual(argv[1:3], ["-F","/dev/null"])

    def test_cloud_config_no_phone_mounts(self):
        config = vm.cloud_config("ssh-ed25519 FAKE", "fake-host-private", "ssh-ed25519 HOST")
        self.assertTrue(config["disable_root"])
        self.assertFalse(config["ssh_pwauth"])
        self.assertEqual(config["users"][0]["ssh_authorized_keys"], ["ssh-ed25519 FAKE"])
        self.assertIn("bubblewrap", config["packages"])
        self.assertEqual(config["ssh_keys"]["ed25519_private"], "fake-host-private")
        self.assertNotIn("mounts", config)
        scripts = {f["path"]: f["content"] for f in config["write_files"]}
        serve = scripts["/usr/local/bin/accordcode-vm-serve"]
        self.assertIn("--unshare-all", serve)
        self.assertIn("refusing to run tools", serve)
        self.assertIn("--no-network", serve)
        self.assertIn("--host 127.0.0.1", serve)
        self.assertIn("secret-tool lookup", serve)
        self.assertIn("O_NOFOLLOW", scripts["/usr/local/bin/accordcode-vm-import"])

if __name__ == "__main__":
    unittest.main()
