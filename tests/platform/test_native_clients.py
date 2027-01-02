"""Private desktop IPC regressions. Set ACCORDCODE_TEST_GTK=1 under Xvfb for UI smoke."""
import io
import json
import os
import shutil
import subprocess
from pathlib import Path
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import threading

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "desktop"))
from native_rpc import (Turn, discover, read_bootstrap, launch_login,
                        parse_openrouter_begin, openrouter_request, valid_oauth_code)

ENGINE = '''#!/usr/bin/python3
import json, sys
def emit(kind, **args):
    print(json.dumps(dict(type=kind, **args)), flush=True)
assert sys.argv[1:4] == ["providers", "--stdio", "--storage"]
envelope = json.loads(sys.stdin.readline())
req = envelope["request"]
if req["type"] == "discover":
    emit("capabilities", catalog={"native":[{"client":"codex","installed":True},
                                          {"client":"opencode","installed":False}]})
    emit("finished")
else:
    assert req["type"] == "native" and req["client"] == "codex"
    if req["prompt"] == "lost":
        sys.exit(0)
    emit("session", id="fixture-id", resumed="resume" in req)
    emit("session_options", resume=True)
    if "resume" in req:
        assert req["resume"] == "fixture-id"
        emit("message", text="Follow-up")
        emit("finished")
    else:
        emit("approval", id="fixture-id", tool="Read", summary="README.md")
        reply = json.loads(sys.stdin.readline())
        if reply["type"] == "cancel":
            emit("cancelled")
        else:
            assert reply == {"type":"decide","id":"fixture-id","allow":False}
            emit("approval_closed", id="fixture-id")
            emit("message", text="Denied; no action taken.")
            emit("finished")
'''


class Fixture(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.path = Path(self.directory.name)
        self.engine = self.path / "fixture"
        self.engine.write_text(ENGINE)
        self.engine.chmod(0o700)


class Protocol(Fixture):
    def test_login_uses_fixed_vendor_argv_and_no_project_executables(self):
        project = self.path / "project"
        tools = self.path / "trusted"
        project.mkdir(); tools.mkdir()
        for directory in (project, tools):
            for name in ("opencode", "kitty", "codex", "claude"):
                f=directory/name; f.write_text("#!/bin/sh\nexit 0\n"); f.chmod(0o700)
        with patch.dict(os.environ, {"PATH":os.pathsep.join(map(str,(project,tools)))}):
            with patch("native_rpc.subprocess.Popen") as launch:
                for client, args in (("opencode",["auth","login"]),("codex",["login","--device-auth"]),("claude",["auth","login"])):
                    launch_login(client,project)
                    self.assertEqual(launch.call_args.args[0],[str(tools/"kitty"),str(tools/client),*args])
                    self.assertNotIn(str(project), launch.call_args.kwargs["env"]["PATH"])
                    self.assertNotEqual(launch.call_args.kwargs["cwd"], project)
                    self.assertNotIn("shell",launch.call_args.kwargs)
                with self.assertRaises(ValueError):
                    launch_login("opencode;anything",project)

    def test_login_does_not_inherit_other_provider_secrets_or_config(self):
        project, tools = self.path / "project", self.path / "trusted"
        project.mkdir(); tools.mkdir()
        for name in ("codex", "kitty"):
            file = tools/name
            file.write_text("#!/bin/sh\nexit 0\n")
            file.chmod(0o700)
        env = {
            "PATH": str(tools), "HOME": str(self.path), "DISPLAY": ":1",
            "OPENAI_API_KEY": "fixture-key", "OPENAI_BASE_URL": "https://example.invalid",
            "ANTHROPIC_API_KEY": "other-fixture", "CLAUDE_CONFIG_DIR": "/other/client",
            "CODEX_HOME": "/local/codex", "LD_PRELOAD": "/must/not/load",
        }
        with patch.dict(os.environ, env, clear=True), patch("native_rpc.subprocess.Popen") as launch:
            launch_login("codex", project)
            actual = launch.call_args.kwargs["env"]
            self.assertEqual(actual["CODEX_HOME"], "/local/codex")
            self.assertEqual(actual["DISPLAY"], ":1")
            for name in env.keys() - {"PATH","HOME","DISPLAY","CODEX_HOME"}:
                self.assertNotIn(name, actual)
            with patch.dict(os.environ, {"CODEX_HOME": "relative/path"}):
                with self.assertRaises(ValueError):
                    launch_login("codex", project)

    def test_openrouter_begin_validation(self):
        challenge = "a"*43
        expected = f"https://openrouter.ai/auth?code_challenge={challenge}&code_challenge_method=S256&key_label=AccordCode"
        valid = dict(id="b"*64, expires_in=600, url=expected)
        self.assertEqual(parse_openrouter_begin(valid), ("b"*64, expected, 600))
        # URL fields may be ordered differently; never pass the original raw
        # input to the browser. Reject duplicate parameters, controls, URL
        # credential/port variations, and a malicious or unrelated host.
        for value in [
            valid | {"url": expected + "&code_challenge=duplicate"},
            valid | {"url": expected + "&next=https://evil.invalid"},
            valid | {"url": expected.replace("openrouter.ai", "openrouter.ai@evil.invalid")},
            valid | {"url": expected.replace("openrouter.ai", "openrouter.ai:443")},
            valid | {"url": expected.replace("https:", "http:")},
            valid | {"url": expected.replace("/auth?", "/other?")},
            valid | {"url": expected.replace("key_label=AccordCode", "key_label=")},
            valid | {"url": expected.replace("S256", "plain")},
            valid | {"url": expected.replace(challenge, challenge[:-1])},
            valid | {"url": "\n"+expected},
            valid | {"url": expected + "#other"},
            valid | {"id": "../unexpected"}, valid | {"expires_in": True},
            valid | {"expires_in": 601}, valid | {"expires_in": 0},
        ]:
            with self.assertRaises(ValueError):
                parse_openrouter_begin(value)
        self.assertTrue(valid_oauth_code("abc_01-~"))
        for code in ("", "http://example.invalid", "a b", "a\n", "абв", "x"*4097):
            self.assertFalse(valid_oauth_code(code))

    def test_openrouter_rpc_is_local_and_single_attempt(self):
        records = []
        pending = "a"*64
        challenge = "b"*43
        token = "c"*64
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass
            def do_POST(self):
                content = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                records.append((self.path, content, self.headers["Authorization"]))
                action = self.path.rsplit("/", 1)[-1]
                if action == "begin":
                    status, result = 200, {"id": pending, "expires_in": 600,
                        "url": f"https://openrouter.ai/auth?code_challenge={challenge}&code_challenge_method=S256&key_label=AccordCode"}
                elif action == "finish":
                    status, result = 201, {"id": "test_connection", "name": "Fixture", "cleanup_pending": False}
                else:
                    status, result = 200, {"cancelled": True}
                self.send_response(status)
                self.send_header("Content-Type","application/json")
                self.end_headers()
                self.wfile.write(json.dumps(result).encode())
        server = ThreadingHTTPServer(("127.0.0.1",0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        origin = f"http://127.0.0.1:{server.server_port}"
        try:
            begin = openrouter_request(origin, token, "begin", {"name":"Fixture","model_ids":["fixture/model"]})
            self.assertEqual(parse_openrouter_begin(begin)[0], pending)
            for args in [
                ("https://example.invalid", token, "begin", {"name":"x","model_ids":["x"]}),
                (origin, token, "finish", {"id": pending, "code":"https://evil.invalid"}),
                (origin, token, "cancel", {"id":"../x"}),
                (origin, token, "begin", {"name":"x","model_ids":["x"],"base_url":"https://evil.invalid"}),
                (origin, token, "../outside", {}),
            ]:
                with self.assertRaises(ValueError):
                    openrouter_request(*args)
            self.assertEqual(len(records), 1)
            self.assertEqual(openrouter_request(origin, token, "finish", {"id":pending,"code":"fixture-code"})["id"], "test_connection")
            self.assertTrue(openrouter_request(origin, token, "cancel", {"id":pending})["cancelled"])
            self.assertEqual([x[0] for x in records], [
                "/api/v1/desktop/oauth/openrouter/begin",
                "/api/v1/desktop/oauth/openrouter/finish",
                "/api/v1/desktop/oauth/openrouter/cancel",
            ])
            self.assertTrue(all(x[2] == "Bearer "+token for x in records))
        finally:
            server.shutdown()
            server.server_close()

    def test_discovery_and_streams(self):
        self.assertTrue(discover(self.engine, self.path, self.path)["codex"]["installed"])
        for control in ({"type": "decide", "id": "fixture-id", "allow": False}, {"type": "cancel"}):
            turn = Turn(self.engine, self.path, self.path, "codex", "review")
            seen = []
            while True:
                event = turn.events.get(timeout=3)
                seen.append(event["type"])
                if event["type"] == "approval":
                    self.assertTrue(turn.control(control))
                if event["type"] in ("finished", "cancelled", "error"):
                    break
            self.assertEqual(seen[:3], ["session", "session_options", "approval"])
            expected = ["cancelled"] if control["type"] == "cancel" else ["approval_closed", "message", "finished"]
            self.assertEqual(seen[3:], expected)
            turn.thread.join(timeout=3)
            self.assertFalse(turn.thread.is_alive())
            self.assertEqual(turn.proc.returncode, 0)

    def test_disconnect_not_success(self):
        turn = Turn(self.engine, self.path, self.path, "codex", "lost")
        self.assertEqual(turn.events.get(timeout=3), {"type": "error", "code": "disconnected"})
        turn.thread.join(3)

    def test_bootstrap_bounded_and_exact(self):
        token = b"a" * 64
        for data in (b"ACCORDCODE_SERVER_URL=http://127.0.0.1:8100\nACCORDCODE_SERVER_TOKEN=" + token + b"\n",
                     b"ACCORDCODE_SERVER_URL=http://127.0.0.1:99999\nACCORDCODE_SERVER_TOKEN=" + token + b"\n",
                     b"http://127.0.0.1:8100\n" + token + b"\n", b""):
            read, write = os.pipe()
            with io.FileIO(read) as src, io.FileIO(write, "wb") as dst:
                dst.write(data)
                if data.startswith(b"ACCORDCODE_SERVER_URL=http://127.0.0.1:8100"):
                    self.assertEqual(read_bootstrap(src), ("http://127.0.0.1:8100", token.decode()))
                else:
                    with self.assertRaises(OSError):
                        read_bootstrap(src, timeout=0.05)


@unittest.skipUnless(os.environ.get("ACCORDCODE_TEST_ENGINE"), "Set to the built accordcode binary")
class RustEngine(Fixture):
    def test_all_client_adapters(self):
        binary = Path(os.environ["ACCORDCODE_TEST_ENGINE"]).resolve()
        assert binary.is_file()
        project, home, storage, path = (self.path / n for n in ("project", "home", "storage", "bin"))
        for d in (project, home, storage, path):
            d.mkdir(mode=0o700)
        fixture = Path(__file__).resolve().parents[2] / "crates/cli/tests/fixtures/native_client.py"
        for name in ("codex", "claude", "opencode"):
            shutil.copyfile(fixture, path / name)
            (path / name).chmod(0o700)
        (path / "python3").symlink_to(sys.executable)
        with patch.dict(os.environ, {"HOME": str(home), "PATH": str(path)}, clear=True):
            catalog = discover(binary, storage, project)
            self.assertEqual(set(catalog), {"codex", "claude", "opencode"})
            self.assertTrue(all(row["installed"] for row in catalog.values()))
            self.assertFalse((project / "starts").exists())
            for client in catalog:
                session = None
                for case in ("deny", "resume", "cancel"):
                    with self.subTest(client=client, case=case):
                        (project / "case").write_text(case)
                        turn = Turn(binary, storage, project, client, "fixture private prompt\nsecond line",
                                    session if case == "resume" else None)
                        output = []
                        while True:
                            event = turn.events.get(timeout=8)
                            if event["type"] == "session":
                                session = event["id"]
                            elif event["type"] == "message":
                                output.append(event["text"])
                            elif event["type"] == "approval":
                                self.assertIn("git status", event["summary"])
                                control = ({"type": "cancel"} if case == "cancel" else
                                           {"type": "decide", "id": event["id"], "allow": False})
                                self.assertTrue(turn.control(control))
                            elif event["type"] in ("finished", "error", "cancelled"):
                                self.assertEqual(event["type"], "cancelled" if case == "cancel" else "finished")
                                break
                        turn.thread.join(3)
                        self.assertFalse(turn.thread.is_alive())
                        self.assertNotIn("sk-fixture", "".join(output))


@unittest.skipUnless(os.environ.get("ACCORDCODE_TEST_GTK") == "1", "Run under GTK display / Xvfb")
class Graphical(Fixture):
    def test_cross_workspace_resume_validates_saved_session(self):
        from desktop import Desktop
        window = object()
        host = Desktop.__new__(Desktop)
        host.windows = {window: self.path}
        child = Mock()
        child.poll.return_value = None
        host.servers = {self.path: (child, "http://127.0.0.1:3456", "fixture-token", None)}
        host.new = Mock()
        output = io.BytesIO(json.dumps({"id": "archived-1", "cwd": str(self.path)}).encode())
        output.status = 200
        with patch("desktop.HTTPConnection") as http, patch("desktop.error") as error:
            client = http.return_value
            client.getresponse.return_value = output
            host.open_recent(window, "resume", "archived-1")
            client.request.assert_called_once_with("GET", "/api/v1/sessions/archived-1",
                                                   headers={"Authorization": "Bearer fixture-token"})
            host.new.assert_called_once_with(self.path, "archived-1")
            host.open_recent(window, "resume", "../bad-path")
            self.assertEqual(client.request.call_count, 1)
            self.assertEqual(host.new.call_count, 1)
            error.assert_called_once()

    def test_ui_approval_followup_and_readonly(self):
        import gi
        gi.require_version("Gtk", "3.0")
        from gi.repository import GLib, Gtk
        from native_clients import ClientWindow

        def wait(condition):
            limit = time.monotonic() + 4
            context = GLib.MainContext.default()
            while not condition():
                context.iteration(False)
                if time.monotonic() > limit:
                    self.fail("timed out waiting for GTK")
                time.sleep(0.005)

        Gtk.Settings.get_default().set_property("gtk-enable-animations", False)
        parent = Gtk.Window()
        parent.show()
        self.addCleanup(parent.destroy)
        for sandbox in ("read-only", "workspace-write"):
            panel = ClientWindow(parent, self.engine, self.path, self.path, sandbox)
            wait(lambda: not panel.refreshing)
            panel.input.get_buffer().set_text("Review")
            self.assertFalse(panel.send.get_sensitive())
            self.assertFalse(panel.trust.get_active())
            if sandbox == "read-only":
                self.assertFalse(panel.send.get_sensitive())
            else:
                panel.trust.set_active(True)
                self.assertTrue(panel.send.get_sensitive())
                panel.send.clicked()
                wait(lambda: panel.pending)
                panel.decide("fixture-id", False)
                wait(lambda: not panel.turn)
                self.assertFalse(panel.pending)
                self.assertEqual(panel.session, "fixture-id")
                self.assertTrue(panel.resume_allowed)
                panel.input.get_buffer().set_text("Continue")
                panel.send.clicked()
                wait(lambda: not panel.turn)
                buf = panel.log.get_buffer()
                text = buf.get_text(*buf.get_bounds(), True)
                self.assertIn("Denied; no action taken.", text)
                self.assertIn("Follow-up", text)
                panel.fresh.clicked()
                self.assertIsNone(panel.session)
                panel.combo.set_active_id("opencode")
                panel.input.get_buffer().set_text("Test")
                self.assertFalse(panel.send.get_sensitive())
            panel.destroy()

class DesktopLifecycle(unittest.TestCase):
    @unittest.skipUnless(os.environ.get("ACCORDCODE_TEST_ENGINE"), "Set to the built accordcode binary")
    def test_existing_preferences_recover(self):
        subprocess.run(
            [sys.executable, str(Path(__file__).with_name("test_preferences_recovery.py"))],
            env={**os.environ, "ACCORDCODE_BIN": os.environ["ACCORDCODE_TEST_ENGINE"]},
            check=True, timeout=60,
        )

    @unittest.skipUnless(os.environ.get("ACCORDCODE_TEST_ENGINE") and os.environ.get("ACCORDCODE_TEST_GTK") == "1", "Run under GTK display with built engine")
    def test_single_window_workspace_navigation(self):
        env = {**os.environ, "ACCORDCODE_BIN": os.environ["ACCORDCODE_TEST_ENGINE"]}
        if os.environ.get("GITHUB_ACTIONS") == "true":
            # The hosted runner's AppArmor can prohibit WebKit's nested
            # sandbox. This subprocess only loads bundled local UI and inert
            # synthetic HTML, with dummy provider metadata, never real pages.
            # Do not export the override to the desktop launcher or other tests.
            env["WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS"] = "1"
        subprocess.run(
            [sys.executable, str(Path(__file__).with_name("test_single_window.py"))],
            env=env, check=True, timeout=120,
        )

    def test_android_release_remains_paused(self):
        subprocess.run(
            [sys.executable, str(Path(__file__).with_name("test_android_release_paused.py"))],
            check=True, timeout=30,
        )


if __name__ == "__main__":
    unittest.main()
