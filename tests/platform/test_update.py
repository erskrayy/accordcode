#!/usr/bin/env python3
"""Tests `accordcode update` and scripts/install.sh against a loopback mock release server."""
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = os.environ.get("ACCORDCODE_BIN", str(ROOT / "target/debug/accordcode"))

FAKE_BINARY = b"#!/bin/sh\necho accordcode-mock-new-binary\n"
OLD_BINARY = b"#!/bin/sh\necho old-binary\n"


class Handler(BaseHTTPRequestHandler):
    files = {}

    def log_message(self, *args):
        pass

    def do_GET(self):
        name = self.path.lstrip("/")
        if name.startswith("bad-"):
            name = name[4:]
            body = self.files.get(name, b"")
            body = body + b"corrupted"
        else:
            body = self.files.get(name)
        if body is None:
            self.send_response(404)
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def host_target():
    machine = platform.machine().lower()
    arch = {
        "x86_64": "x86_64",
        "amd64": "x86_64",
        "aarch64": "aarch64",
        "arm64": "aarch64",
    }.get(machine, machine)
    system = platform.system().lower()
    if system == "linux":
        return f"{arch}-unknown-linux-gnu"
    if system == "darwin":
        return f"{arch}-apple-darwin"
    return f"{arch}-unknown-{system}"


def main():
    temp = Path(tempfile.mkdtemp(prefix="accordcode-update-"))
    server = None
    try:
        target = host_target()
        sha = hashlib.sha256(FAKE_BINARY).hexdigest()
        Handler.files["accordcode-new"] = FAKE_BINARY
        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        port = server.server_address[1]
        threading.Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{port}"
        manifest = {
            "release_epoch": 1,
            "version": "9.9.9",
            "notes": "mock release",
            "targets": {
                target: {
                    "url": f"{base}/accordcode-new",
                    "sha256": sha,
                    "size": len(FAKE_BINARY),
                }
            },
        }
        manifest_good = temp / "manifest-good.json"
        manifest_good.write_text(json.dumps(manifest))
        manifest_bad = temp / "manifest-bad.json"
        bad = json.loads(json.dumps(manifest))
        bad["targets"][target]["sha256"] = "0" * 64
        bad["targets"][target]["url"] = f"{base}/bad-accordcode-new"
        manifest_bad.write_text(json.dumps(bad))
        Handler.files["manifest.json"] = json.dumps(manifest).encode()
        # manifest file name in Handler.files
        Handler.files["manifest-good.json"] = manifest_good.read_bytes()
        Handler.files["manifest-bad.json"] = manifest_bad.read_bytes()

        # Update --check
        result = subprocess.run(
            [BIN, "update", "--check", "--manifest", f"{base}/manifest.json", "--target", target, "--json"],
            capture_output=True, text=True, check=True,
        )
        checked = json.loads(result.stdout)
        assert checked["update_available"] is True, checked
        assert checked["latest_version"] == "9.9.9", checked
        version = subprocess.check_output([BIN, "--version"], text=True).split()[1]
        assert checked["current_version"] == version, checked

        legacy = temp / "legacy.json"
        legacy.write_text(json.dumps({"version": "1.0.8"}))
        old = subprocess.check_output([BIN, "update", "--check", "--manifest", str(legacy), "--json"], text=True)
        assert json.loads(old)["update_available"] is False

        # Update --apply into temporary binary.
        bin_dir = temp / "bin"
        bin_dir.mkdir()
        target_bin = bin_dir / "accordcode"
        target_bin.write_bytes(OLD_BINARY)
        os.chmod(target_bin, 0o755)
        result = subprocess.run(
            [BIN, "update", "--apply", "--manifest", str(manifest_good), "--target", target,
             "--binary", str(target_bin), "--json"],
            capture_output=True, text=True, check=True,
        )
        updated = json.loads(result.stdout)
        assert updated["updated"] is True, updated
        assert target_bin.read_bytes() == FAKE_BINARY
        assert (os.stat(target_bin).st_mode & 0o777) == 0o755

        # Corrupted download must leave the current binary untouched.
        before = target_bin.read_bytes()
        result = subprocess.run(
            [BIN, "update", "--apply", "--manifest", str(manifest_bad), "--target", target,
             "--binary", str(target_bin)],
            capture_output=True, text=True,
        )
        assert result.returncode != 0, result
        assert target_bin.read_bytes() == before

        # Manifest with non-loopback HTTP URL is rejected.
        insecure = json.loads(json.dumps(manifest))
        insecure["targets"][target]["url"] = "http://example.com/accordcode"
        insecure_path = temp / "manifest-insecure.json"
        insecure_path.write_text(json.dumps(insecure))
        result = subprocess.run(
            [BIN, "update", "--check", "--manifest", str(insecure_path), "--target", target],
            capture_output=True, text=True,
        )
        assert result.returncode != 0, result

        # install.sh fresh install into temporary directory.
        install_dir = temp / "install"
        env = dict(os.environ, ACCORDCODE_INSTALL_DIR=str(install_dir))
        script = str(ROOT / "scripts/install.sh")
        subprocess.run(
            ["bash", script, "--manifest", f"{base}/manifest-good.json", "--target", target, "--dir", str(install_dir)],
            check=True, capture_output=True, text=True, env=env,
        )
        installed = install_dir / "accordcode"
        assert installed.read_bytes() == FAKE_BINARY, installed
        assert (os.stat(installed).st_mode & 0o777) == 0o755

        # install.sh update with a different binary succeeds atomically.
        second = b"#!/bin/sh\necho second-binary\n"
        Handler.files["accordcode-second"] = second
        manifest2 = json.loads(json.dumps(manifest))
        manifest2["version"] = "10.0.0"
        manifest2["targets"][target]["url"] = f"{base}/accordcode-second"
        manifest2["targets"][target]["sha256"] = hashlib.sha256(second).hexdigest()
        manifest2["targets"][target]["size"] = len(second)
        manifest2_path = temp / "manifest2.json"
        manifest2_path.write_text(json.dumps(manifest2))
        subprocess.run(
            ["bash", script, "--manifest", str(manifest2_path), "--target", target, "--dir", str(install_dir)],
            check=True, capture_output=True, text=True, env=env,
        )
        assert installed.read_bytes() == second

        # install.sh rejects a bad hash and preserves the existing binary.
        before = installed.read_bytes()
        result = subprocess.run(
            ["bash", script, "--manifest", str(manifest_bad), "--target", target, "--dir", str(install_dir)],
            capture_output=True, text=True, env=env,
        )
        assert result.returncode != 0, result
        assert installed.read_bytes() == before
        # No temp or backup files remain next to the installed binary.
        assert sorted(path.name for path in install_dir.iterdir()) == ["accordcode"]

        # install.sh refuses symlinked target.
        symlink_dir = temp / "symlink-install"
        symlink_dir.mkdir()
        real = symlink_dir / "real"
        real.write_text("real")
        os.symlink(real, symlink_dir / "accordcode")
        result = subprocess.run(
            ["bash", script, "--manifest", str(manifest_good), "--target", target, "--dir", str(symlink_dir)],
            capture_output=True, text=True, env=env,
        )
        assert result.returncode != 0, result
        assert real.read_text() == "real"

        print("Update/install mock release tests passed")
    finally:
        if server:
            server.shutdown()
        shutil.rmtree(temp, ignore_errors=True)


if __name__ == "__main__":
    main()
    # Keep the unified source installer regression in the existing CI entrypoint.
    subprocess.run([sys.executable, str(ROOT / "tests/platform/test_install_desktop.py")], check=True)
    subprocess.run([sys.executable, str(ROOT / "tests/platform/test_desktop_update.py")], check=True)
    # This real workspace-isolation test is credential-free and runs in CI.
    subprocess.run([sys.executable, str(ROOT / "tests/platform/test_device_scope.py")], check=True)
