import json
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path
import bootstrap


class ProtocolTest(unittest.TestCase):
    def request(self, **kwargs):
        req = dict(version=1, token="a"*64, keyring="b"*64, project="MineFame")
        req.update(kwargs)
        return json.dumps(req).encode()

    def test_valid(self):
        self.assertEqual(bootstrap.parse(self.request())["project"], "MineFame")

    def test_reject_invalid(self):
        for req in (self.request(version=True), self.request(version=2),
                    self.request(token="abc"), self.request(keyring="X"*64),
                    self.request(project="../host"), self.request(project="/etc"),
                    self.request(project="a"*65), self.request(extra="secret"),
                    b"x"*513, b'[]'):
            with self.subTest(req=req):
                with self.assertRaises((ValueError, TypeError)):
                    bootstrap.parse(req)

    def test_workspace(self):
        with tempfile.TemporaryDirectory() as d, patch.object(bootstrap,"HOME",Path(d)):
            workspace=bootstrap.workspace("MineFame")
            self.assertEqual(workspace, Path(d)/"Projects"/"MineFame")
            (Path(d)/"Projects"/"outside").symlink_to("/tmp")
            with self.assertRaises(ValueError):
                bootstrap.workspace("outside")


if __name__ == "__main__":
    unittest.main()
