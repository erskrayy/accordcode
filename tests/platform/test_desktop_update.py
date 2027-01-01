"""Read-only desktop checks must authenticate before displaying an offer."""
import os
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

    def test_package_manager(self):
        info, command = update_check.update_instructions(self.root)
        self.assertIn("release_client.py", command)
        self.assertNotIn("curl", command)
        (self.root/"install-method").write_text("pacman")
        info, command = update_check.update_instructions(self.root)
        self.assertIsNone(command)
        self.assertIn("AUR", info)


if __name__=="__main__":
    unittest.main()
