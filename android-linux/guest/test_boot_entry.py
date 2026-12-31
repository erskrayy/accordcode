import pathlib
import subprocess
import textwrap
import unittest

ROOT = pathlib.Path(__file__).parent
ASSETS = ROOT.parent.parent / "android/app/src/main/assets/embedded-guest"

class BootEntryTest(unittest.TestCase):
    def test_asset_consistency(self):
        for name in ("user-data", "provision.sh", "bootstrap.py", "accordcode-embedded.service"):
            self.assertEqual((ROOT / name).read_bytes(), (ASSETS / name).read_bytes())

    def test_cloud_init_entry_waits_for_local_dependencies(self):
        user_data = (ROOT / "user-data").read_text()
        bootcmd = textwrap.dedent(user_data.split("bootcmd:\n  - |\n", 1)[1])
        launcher = bootcmd.split("<<'ACCORD_LAUNCHER'\n", 1)[1].split("\nACCORD_LAUNCHER\n", 1)[0]
        unit = bootcmd.split("<<'ACCORD_UNIT'\n", 1)[1].split("\nACCORD_UNIT\n", 1)[0]
        self.assertIn("After=local-fs.target systemd-udevd.service cloud-init.service cloud-init-network.service", unit)
        self.assertFalse(any(line.startswith(("Wants=network-online", "After=network-online")) for line in unit.splitlines()))
        self.assertIn("ACCORD_BOOT: port-missing", launcher)
        service=(ROOT / "accordcode-embedded.service").read_text()
        self.assertNotIn("network-online.target", service)
        self.assertIn("[ -c /dev/virtio-ports/accordcode.bootstrap ]", bootcmd)
        self.assertIn("/dev/disk/by-label/CIDATA", launcher)
        for body in (bootcmd, launcher, (ROOT / "provision.sh").read_text()):
            subprocess.run(["bash", "-n"], input=body, encoding="utf-8", check=True)

if __name__ == "__main__":
    unittest.main()
