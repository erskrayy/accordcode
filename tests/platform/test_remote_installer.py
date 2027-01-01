"""Signed install, adversarial archives, interrupted transactions and real HTTP ranges."""
import copy
import fcntl
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest import mock
from release_fixture import Fixture, client, BUNDLE, CLI, ROOT, run


class Remote(Fixture):
    def test_no_unsigned_fallback_and_signature_before_download(self):
        good = self.manifest.read_bytes()
        self.assertNotEqual(run("bash", ROOT/"scripts/install.sh", "--bundle", self.archive,
                                "--cli-only", env=self.env).returncode, 0)
        self.manifest.write_bytes(good+b" ")
        self.assertIn("signature", self.install(success=False).stderr)
        self.resign(key=self.wrong)
        self.assertIn("signature", self.install(success=False).stderr)
        self.manifest.with_suffix(".json.sig").unlink()
        self.install(success=False)
        self.assertFalse(self.current.exists())
        self.assertFalse((self.app/".downloads").exists())

    def test_schema_duplicate_stale_future_and_identity(self):
        now = int(time.time())
        raw = self.manifest.read_bytes()
        for change in [{"release_epoch": True}, {"schema": 1}, {"version": "0.0.0"}, {"build": 10020},
                       {"version": "0.0.01"}, {"extra": "override"}, {"revision": "b"*40},
                       {"build": 10022}, {"issued": now-1000, "expires": now-1},
                       {"issued": now+86400}, {"expires": now+86400*40}]:
            self.resign(json.dumps(self.data | change).encode())
            self.install(success=False)
        self.resign(b'{"build":987,'+raw[1:])
        self.assertIn("Duplicate", self.install(success=False).stderr)
        self.assertFalse(self.current.exists())

    def test_repair_idempotent_path_and_floor(self):
        self.install()
        first = self.current.resolve()
        self.install()
        self.assertEqual(self.current.resolve(), first)
        (first/"accordcode").write_text("damaged")
        self.install()
        self.assertNotEqual(first, self.current.resolve())
        active = self.current.resolve()
        for flags in [("--version", "1.2.3"), ("--version", "0.0.1", "--version", "0.0.1"),
                      ("--dir", str(active)), ("--dir",), ("--target", "x")]:
            self.install(*flags, success=False)
        self.data["revision"] = "e"*40
        self.resign()
        self.assertIn("Rollback", self.install(success=False).stderr)
        self.assertEqual(active, self.current.resolve())

    def test_signed_same_version_upgrade_then_replay_after_restore(self):
        newer = self.root/"new-repo"
        output = self.root/"new-candidate"
        run("git", "clone", "-q", "--no-local", self.repo, newer, check=True)
        cargo = newer/"Cargo.toml"
        cargo.write_text(cargo.read_text().replace("build = 10021", "build = 10022"))
        run("git", "-c", "user.name=QA", "-c", "user.email=qa@example.invalid",
            "commit", "-qam", "Next fixture build", cwd=newer, check=True)
        run("bash", newer/"scripts/package-linux.sh", output, env=self.buildenv, check=True)
        run(sys.executable, "-IB", newer/"scripts/release.py", "sign", output, "--key", self.key,
            "--approve", client.digest(output/"candidate.json"), check=True)
        self.install()
        first = self.current.resolve()
        self.install(source=output/client.LINUX)
        second = self.current.resolve()
        self.assertNotEqual(first, second)
        self.assertEqual(json.loads((second/"release.json").read_bytes())["build"], 10022)
        self.assertIn("Rollback", self.install(success=False).stderr)
        self.assertEqual(self.current.resolve(), second)
        client.atomic(self.current, link=first)
        self.assertIn("Rollback", self.install(success=False).stderr)
        self.assertEqual(self.current.resolve(), first)
        self.install(source=output/client.LINUX)
        self.assertEqual((self.current/"revision").read_bytes(), (second/"revision").read_bytes())

    def test_local_build_floor_and_signed_development_separation(self):
        newer = self.root/"new-repo"
        run("git", "clone", "-q", "--no-local", self.repo, newer, check=True)
        cargo = newer/"Cargo.toml"
        cargo.write_text(cargo.read_text().replace("build = 10021", "build = 10022"))
        run("git", "-c", "user.name=QA", "-c", "user.email=qa@example.invalid",
            "commit", "-qam", "Local newer fixture", cwd=newer, check=True)
        env = dict(self.env, PATH=self.buildenv["PATH"], ACCORD_QA_LOCAL_SOURCE="1")
        result = run("bash", self.installer, "--source", newer, "--cli-only", env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        original = self.current.resolve()
        self.assertEqual(client.source_build(original)["build"], 10022)
        refusal = self.install(success=False)
        self.assertIn("downgrade installed local build", refusal.stderr)
        self.assertEqual(self.current.resolve(), original)
        # Separate signed installation may not be silently replaced by development source.
        app, bin_dir, menu = self.root/"signed-app", self.root/"signed-bin", self.root/"signed-menu"
        paths = ("--app-dir", app, "--dir", bin_dir, "--menu-dir", menu)
        self.install(*paths)
        before = (app/"current").resolve()
        result = run("bash", self.installer, "--source", newer, "--cli-only", *paths, env=env)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("development source install", result.stderr)
        self.assertEqual((app/"current").resolve(), before)

    def test_legacy_digest_only_cannot_enter_cli_through_environment(self):
        target = self.root/"bin"
        path = self.root/"legacy.json"
        path.write_text(json.dumps({"release_epoch": 1, "version":"9.9.9",
            "targets":{client.host():{"url":str(self.dist/CLI), "sha256":client.digest(self.dist/CLI),
                                      "size":(self.dist/CLI).stat().st_size}}}))
        result = run("bash", self.installer, "--dir", target,
                     env=dict(self.env,ACCORDCODE_UPDATE_MANIFEST=str(path)))
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse((target/"accordcode").exists())

    def test_tamper_cannot_reach_extraction_or_execution(self):
        self.install()
        old = self.current.resolve()
        obj = bytearray(self.archive.read_bytes())
        obj[10] ^= 128
        self.archive.write_bytes(obj)
        self.assertIn("SHA-256", self.install(success=False).stderr)
        self.assertEqual(self.current.resolve(), old)
        self.archive.write_bytes(b"short")
        self.install(success=False)
        self.assertEqual(self.current.resolve(), old)

    def test_signed_hostile_archives(self):
        self.install()
        old = self.current.resolve()
        root = BUNDLE[:-7]
        with tarfile.open(self.archive) as tar:
            rows = [(m, tar.extractfile(m).read() if m.isfile() else None) for m in tar]
        for kind in ("traversal", "absolute", "symlink", "hardlink", "fifo", "device", "duplicate", "pax",
                     "oversize", "checksum", "missing", "extra", "inner-version", "shim", "tail"):
            with self.subTest(kind=kind):
                with tarfile.open(self.archive, "w:gz", format=tarfile.USTAR_FORMAT) as tar:
                    for m, content in rows:
                        item = copy.copy(m)
                        if kind == "missing" and m.name.endswith("/desktop.py"):
                            continue
                        if kind == "checksum" and m.name.endswith("/SHA256SUMS"):
                            content = b"f"*len(content)
                        if kind == "inner-version" and m.name.endswith("/Cargo.toml"):
                            content = content.replace(b"0.0.1", b"9.9.9")
                        if kind == "shim" and m.name == root+"/install.sh":
                            content = b"x"*len(content)
                        tar.addfile(item, None if content is None else io.BytesIO(content))
                    if kind not in ("checksum", "missing", "inner-version", "shim", "tail"):
                        name = {"traversal": root+"/../../escape", "absolute": "/tmp/fake",
                                "duplicate": root+"/revision"}.get(kind, root+"/extra")
                        item = tarfile.TarInfo(name)
                        item.type = {"symlink": tarfile.SYMTYPE, "hardlink": tarfile.LNKTYPE, "fifo": tarfile.FIFOTYPE,
                                     "device": tarfile.CHRTYPE, "pax": tarfile.XHDTYPE}.get(kind, tarfile.REGTYPE)
                        if kind == "oversize":
                            item.size = 512 << 20
                        if kind in ("symlink", "hardlink"):
                            item.linkname = "/tmp/fake"
                        tar.addfile(item)
                if kind == "tail":
                    with self.archive.open("ab") as f:
                        f.write(b"bad")
                self.data["artifacts"][BUNDLE] = dict(size=self.archive.stat().st_size, sha256=client.digest(self.archive))
                self.data["build"] += 1
                self.resign()
                failed = self.install(success=False)
                self.assertNotIn("Rollback", failed.stderr)
                self.assertNotIn("Engine build", failed.stderr)
                if kind == "shim":
                    self.assertIn("Unexpected bundle installer entry point", failed.stderr)
                self.assertEqual(old, self.current.resolve())
                self.assertFalse((self.root/"escape").exists())

    def test_lock_and_launcher_failure_rollback(self):
        self.install()
        old = self.current.resolve()
        with client.locked(self.app):
            self.install(success=False)
        launcher = self.home/".local/bin/accordcode"
        launcher.unlink()
        launcher.write_text("previous launcher")
        stage = self.app/"fixture"
        stage.mkdir()
        (stage/"accordcode").write_text("staged")
        real = client.atomic
        def fail(path, *args, **kwargs):
            if path == self.current:
                raise OSError("simulated failure before switch")
            real(path, *args, **kwargs)
        with mock.patch.object(client, "atomic", fail), self.assertRaises(OSError):
            client.commit(self.app, stage, {launcher:self.current/"accordcode"})
        self.assertEqual(launcher.read_text(), "previous launcher")
        self.assertEqual(self.current.resolve(), old)
        self.assertFalse((self.app/".transaction").exists())

    def test_kill_between_launcher_and_switch(self):
        self.install()
        current = self.current.resolve()
        launcher = self.home/".local/bin/accordcode"
        launcher.unlink()
        launcher.write_text("before kill")
        code = """import os,sys,signal
from pathlib import Path
import release_client as client
app,launcher=map(Path,sys.argv[1:])
stage=app/"fixture"
stage.mkdir()
(stage/"accordcode").write_text("stage")
real=client.atomic
def die(path,*args,**kwargs):
    if path == app/"current": os.kill(os.getpid(),signal.SIGKILL)
    real(path,*args,**kwargs)
client.atomic=die
with client.locked(app):
    client.commit(app,stage,{launcher:app/"current/accordcode"})
"""
        result = run(sys.executable, "-c", code, self.app, launcher, cwd=ROOT/"desktop")
        self.assertEqual(result.returncode, -9, result.stderr)
        self.assertTrue((self.app/".transaction").exists())
        self.manifest.write_bytes(b"fail after recovery")
        self.install(success=False)
        self.assertEqual(launcher.read_text(), "before kill")
        self.assertEqual(self.current.resolve(), current)
        self.assertFalse((self.app/".transaction").exists())

    def test_interrupted_download_resume_and_no_downgrade(self):
        self.install()
        old = self.current.resolve()
        ranges = []
        dist = self.dist
        class Handler(BaseHTTPRequestHandler):
            broken = True
            def log_message(self, *args):
                pass
            def do_GET(self):
                body = (dist/self.path.lstrip("/")).read_bytes()
                if self.path.endswith(".gz"):
                    header = self.headers.get("Range")
                    ranges.append(header)
                    start = int(header[6:-1]) if header else 0
                    self.send_response(206 if header else 200)
                    if header:
                        self.send_header("Content-Range", f"bytes {start}-{len(body)-1}/{len(body)}")
                    self.send_header("Content-Length", str(len(body)-start))
                    self.end_headers()
                    self.wfile.write(body[start:start+300] if self.broken else body[start:])
                else:
                    self.send_response(200)
                    self.end_headers()
                    self.wfile.write(body)
        with ThreadingHTTPServer(("127.0.0.1",0), Handler) as server:
            threading.Thread(target=server.serve_forever,daemon=True).start()
            url = f"http://127.0.0.1:{server.server_port}/{client.LINUX}"
            self.install(source=url, success=False)
            self.assertEqual(old, self.current.resolve())
            self.assertEqual(ranges, [None,"bytes=300-","bytes=600-"])
            Handler.broken = False
            self.install(source=url)
            self.assertEqual(ranges[-1], "bytes=900-")
            self.assertEqual(old, self.current.resolve())
            server.shutdown()

    @unittest.skipUnless(shutil.which("fish"), "Fish required")
    def test_fish_pipe_and_verified_helper(self):
        fake = self.root/"curl"
        fake.write_text('#!/bin/sh\nfor last; do :; done\ncp "$HELPER" "$last"\n')
        fake.chmod(0o700)
        env = dict(self.env, HELPER=str(self.dist/"release_client.py"), SH=str(self.installer),
                   BUNDLE=str(self.archive), PATH=str(self.root)+":"+self.env["PATH"])
        result = run("fish", "-N", "-c", 'cat "$SH" | bash -s -- --bundle "$BUNDLE" --cli-only', env=env)
        self.assertEqual(result.returncode, 0, result.stderr)

    @unittest.skipUnless(run("/usr/bin/python3", "-I", "-c", "from gi.repository import WebKit2,AyatanaAppIndicator3").returncode==0,
                         "GTK and WebKit required")
    def test_desktop_pair_cannot_split(self):
        self.install(desktop=True)
        first = self.current.resolve()
        self.install(success=False)
        self.assertEqual(first, self.current.resolve())
        self.assertIn(self.rev, run(self.home/".local/bin/accordcode-desktop", "--version", env=self.env).stdout)


if __name__ == "__main__":
    unittest.main()
