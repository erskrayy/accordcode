"""Read-only desktop checks must authenticate before displaying an offer."""
import os
import shlex
import json
from pathlib import Path
import unittest
from unittest.mock import patch
from release_fixture import Fixture, client, run
import update_check


class Desktop(Fixture):
    def test_current_newer_and_rollback(self):
        self.install()
        root = self.current.resolve()
        import base64, subprocess
        pin = base64.b64encode(subprocess.check_output(["openssl","pkey","-in",self.key,"-pubout","-outform","DER"])).decode()
        with patch.object(client, "PINS", (pin,)), patch.object(update_check,"MANIFEST",str(self.manifest)):
            def check():
                return update_check.check(root/"accordcode", root)
            self.assertEqual(check().status, "current")
            self.data["revision"] = "b"*40
            self.resign()
            with self.assertRaises(ValueError):
                check()
            self.data["build"] += 1
            self.resign()
            self.assertTrue(check().available)
            self.resign(key=self.wrong)
            with self.assertRaises(ValueError):
                check()

    def test_custom_layout_command_preserves_existing_paths(self):
        app = self.root/"app directory"
        bindir = self.root/"bin 'custom'"
        menu = self.root/"menu directory"
        self.install("--app-dir", str(app), "--dir", str(bindir), "--menu-dir", str(menu))
        root = (app/"current").resolve()
        expected = {"app":app, "bin":bindir, "menu":menu}
        self.assertEqual(client.install_layout(root), expected)
        info, command = update_check.update_instructions(root)
        self.assertEqual(shlex.split(command), ["python3", "-I", "-B", str(root/"desktop/release_client.py"),
            "--app-dir", str(app), "--dir", str(bindir), "--menu-dir", str(menu)])
        self.assertFalse(self.current.exists())
        # A conflicting launcher destination must not leave a second copy.
        bad = self.root/"other-bin"
        result = self.install("--app-dir", str(app), "--dir", str(bad), "--menu-dir", str(menu), success=False)
        self.assertIn("existing installation", result.stderr)
        self.assertFalse((bad/"accordcode").exists())
        self.assertEqual((app/"current").resolve(), root)
        receipt = root/"install-layout.json"
        receipt.write_text(json.dumps({"schema":1,"app":str(self.root),"bin":str(bindir),"menu":str(menu)}))
        self.assertIsNone(update_check.update_instructions(root)[1])

    def test_unprovisioned_check_stops_before_network(self):
        with patch.object(client, "PINS", ()), patch.object(client, "metadata") as fetch:
            with self.assertRaises(client.TrustNotProvisioned):
                client.signed("https://example.invalid/manifest.json")
            fetch.assert_not_called()

    def test_package_manager(self):
        info, command = update_check.update_instructions(self.root)
        self.assertIsNone(command)  # unknown locations must not create another install
        (self.root/"install-method").write_text("pacman")
        info, command = update_check.update_instructions(self.root)
        self.assertIsNone(command)
        self.assertIn("AUR", info)


if __name__=="__main__":
    unittest.main()
