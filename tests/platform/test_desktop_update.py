#!/usr/bin/env python3
"""Pure update checker tests; no network or GUI required."""
import io
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch, MagicMock

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "desktop"))
import update_check

class UpdateTest(unittest.TestCase):
    def test_version_and_manifest(self):
        text='[workspace]\n[workspace.package]\nversion = "0.1.10"\n[workspace.dependencies]\nversion = "99.0.0"'
        self.assertEqual(update_check.source_version(text),"0.1.10")
        self.assertGreater(update_check.version("0.1.10"), update_check.version("0.1.9"))
        with self.assertRaises(ValueError):
            update_check.source_version('[dependencies]\nversion = "99.0.0"')
        with self.assertRaises(ValueError):
            update_check.version("0.1.5-malicious")
    def test_check(self):
        response=MagicMock()
        response.__enter__.return_value=io.BytesIO(b'[workspace.metadata.accordcode]\nrelease_epoch = 1\n[workspace.package]\nversion = "0.0.2"\n')
        with patch.object(update_check.subprocess,"check_output",return_value="accordcode 0.0.1 (contract 1)"), patch.object(update_check,"build_opener") as opener:
            opener.return_value.open.return_value=response
            self.assertEqual(update_check.check("/test/bin"),("0.0.1","0.0.2",True))
            request=opener.return_value.open.call_args.args[0]
            self.assertEqual(request.full_url,update_check.SOURCE)
            self.assertNotIn("Authorization",request.headers)
            response.__enter__.return_value=io.BytesIO(b'[workspace.package]\nversion = "1.0.8"\n')
            self.assertFalse(update_check.check("/test/bin")[2])
    def test_package_manager_update(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source_text, command = update_check.update_instructions(root)
            self.assertEqual(command, update_check.INSTALL_COMMAND)
            self.assertIn("CLI and Desktop", source_text)
            (root / "install-method").write_text("pacman\n")
            package_text, command = update_check.update_instructions(root)
            self.assertIsNone(command)
            self.assertIn("AUR", package_text)
            self.assertIn("Do not run", package_text)
    def test_redirect(self):
        with self.assertRaises(OSError):
            update_check.NoRedirect().redirect_request(None,None,302,"",{}, "https://evil.invalid/")
if __name__=="__main__":
    unittest.main()
