#!/usr/bin/env python3
"""Credential-free browser acceptance for desktop settings, via an isolated Rust server."""
import json
import os
import socket
import subprocess
import tempfile
import threading
import signal
from http.server import ThreadingHTTPServer
from mock_provider import Handler
from pathlib import Path

from test_web import ROOT, BIN, CHROME, api


class DraftProvider(Handler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert self.path == "/v1/chat/completions"
        assert self.headers["Authorization"] == "Bearer dummy-web-key"
        assert body["model"] == "mock-model" and not body.get("tools")
        self.server.requests.append(body)
        self.send_sse([
            {"choices": [{"index": 0, "delta": {"content": "# Updated command\n"}, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
            "[DONE]",
        ])


def main():
    if not CHROME:
        print("SKIP: no Chromium browser")
        return
    with tempfile.TemporaryDirectory(prefix="accordcode-settings-") as name:
        temp = Path(name)
        storage, work, home = (temp / dirname for dirname in ("storage", "work", "home"))
        for directory in (storage, work, home):
            directory.mkdir(mode=0o700)
        token = "settings-browser-fixture-token"
        provider = None
        if os.getenv("ACCORDCODE_TEST_SUGGEST") == "1":
            provider = ThreadingHTTPServer(("127.0.0.1", 0), DraftProvider)
            provider.requests = []
        connections = {
            "version": 1,
            "connections": [{
                "id": "mock", "name": "Mock",
                "base_url": f"http://127.0.0.1:{provider.server_port if provider else 9}/v1",
                "protocol": "open_ai_chat_completions",
                "auth": {"type": "api_key", "data": "unused-fixture"},
                "model_ids": ["mock-model"],
            }],
            "pending_cleanup": [], "selected_connection": "mock",
        }
        path = storage / "connections.json"
        path.write_text(json.dumps(connections))
        os.chmod(path, 0o600)
        subprocess.run(["git", "init", "-b", "desktop-fixture", str(work)], check=True, stdout=subprocess.DEVNULL)
        for source, skill, description in [
            (".codex", "review-patch", "Review a patch and flag changes that need tests."),
            (".claude", "release-notes", "Turn recent commits into concise release notes."),
        ]:
            folder = home / source / "skills" / skill
            folder.mkdir(parents=True)
            (folder / "SKILL.md").write_text(f"---\nname: {skill}\ndescription: {description}\n---\n{description}\n")
        standalone = home / ".accordcode/skills/standalone-fixture"
        standalone.mkdir(parents=True, mode=0o700)
        (standalone / "SKILL.md").write_text("---\nname: standalone-fixture\ndescription: Local removable skill\n---\nFixture\n")
        (standalone / "resource.txt").write_text("preserve me")
        plugin = work / "fixture-plugin"
        (plugin / "commands").mkdir(parents=True)
        (plugin / "commands/check.md").write_text("Review the synthetic fixture.\n")
        environment = dict(os.environ, HOME=str(home))
        prefix = []
        if provider:
            # A private bus keeps the fixture out of the user's real keyring.
            environment.update(XDG_RUNTIME_DIR=str(home), XDG_DATA_HOME=str(home / "data"))
            threading.Thread(target=provider.serve_forever, daemon=True).start()
            prefix = ["dbus-run-session", "--", "bash", "-ec", """
                printf test | gnome-keyring-daemon --unlock --components=secrets >/dev/null
                printf dummy-web-key | secret-tool store --label=test application accordcode reference unused-fixture
                exec "$@"
            """, "fixture"]
        browser = None
        server = subprocess.Popen(
            [*prefix, BIN, "serve", "--storage", str(storage), "--cwd", str(work),
             "--port", "0", "--token", token],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=environment, start_new_session=True,
        )
        try:
            while True:
                line = server.stdout.readline()
                if not line:
                    raise RuntimeError(server.stderr.read())
                if line.startswith("ACCORDCODE_SERVER_URL="):
                    base = line.strip().split("=", 1)[1]
                    break
            api(base, token, "POST", "/sessions", {"name": "Settings fixture"})
            other = temp / "other-workspace"
            other.mkdir(mode=0o700)
            record = {"type": "session_start", "data": {"cwd": str(other), "connection_id": "mock", "model": "mock-model", "timestamp": 1}}
            session_file = storage / "sessions" / "other-fixture.jsonl"
            session_file.write_text(json.dumps(record) + "\n")
            os.chmod(session_file, 0o600)
            with socket.socket() as sock:
                sock.bind(("127.0.0.1", 0))
                port = sock.getsockname()[1]
            browser = subprocess.Popen(
                [CHROME, "--headless", "--no-sandbox", "--disable-gpu", "--disable-dev-shm-usage",
                 f"--user-data-dir={temp / 'chrome'}", f"--remote-debugging-port={port}", "about:blank"],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            subprocess.run(["node", str(ROOT / "tests/platform/web_cdp.mjs"), base,
                            token, str(port), "--settings-only", str(plugin), str(work)], check=True, timeout=60)
            if provider:
                assert len(provider.requests) == 1
            assert api(base, token, "GET", "/desktop/workspace")["trusted"] is True
            assert api(base, token, "GET", "/devices")["devices"] == []
            servers = api(base, token, "GET", "/desktop/mcp")["servers"]
            assert servers == [{"id": "desktop-fixture", "command": "/bin/true",
                                "args": [], "enabled": False}], servers
            extensions = api(base, token, "GET", "/desktop/extensions")
            assert extensions["agent"]["global_context_window"] == 32768
            assert any(p["name"] == "desktop-fixture" and not p["enabled"] for p in extensions["plugins"])
            assert not (standalone / "SKILL.md").exists()
            assert (standalone / "resource.txt").read_text() == "preserve me"
            assert not any(p["name"] == "review-patch" for p in extensions["plugins"])
            assert (home / ".codex/skills/review-patch/SKILL.md").is_file()
            health = api(base, token, "GET", "/desktop/mcp/health")
            snapshot = api(base, token, "GET", "/desktop/mcp")
            assert health["executed"] is False and health["revision"] == snapshot["revision"]
            assert health["servers"][0]["status"] == "disabled"
            print("Settings persistence verified through Rust HTTP API")
        finally:
            if provider:
                provider.shutdown()
                provider.server_close()
                if server.poll() is None:
                    os.killpg(server.pid, signal.SIGTERM)
            for process in (browser, server):
                if process:
                    process.terminate()
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()


if __name__ == "__main__":
    main()
