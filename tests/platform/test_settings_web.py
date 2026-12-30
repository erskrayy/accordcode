#!/usr/bin/env python3
"""Credential-free browser acceptance for desktop settings, via an isolated Rust server."""
import json
import os
import socket
import subprocess
import tempfile
from pathlib import Path

from test_web import ROOT, BIN, CHROME, api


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
        # These profiles are inert. No chat or provider request is issued.
        connections = {
            "version": 1,
            "connections": [{
                "id": "mock", "name": "Mock",
                "base_url": "http://127.0.0.1:9/v1",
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
        plugin = work / "fixture-plugin"
        (plugin / "commands").mkdir(parents=True)
        (plugin / "commands/check.md").write_text("Review the synthetic fixture.\n")
        environment = dict(os.environ, HOME=str(home))
        browser = None
        server = subprocess.Popen(
            [BIN, "serve", "--storage", str(storage), "--cwd", str(work),
             "--port", "0", "--token", token],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=environment,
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
            assert api(base, token, "GET", "/desktop/workspace")["trusted"] is True
            assert api(base, token, "GET", "/devices")["devices"] == []
            servers = api(base, token, "GET", "/desktop/mcp")["servers"]
            assert servers == [{"id": "desktop-fixture", "command": "/bin/true",
                                "args": [], "enabled": False}], servers
            extensions = api(base, token, "GET", "/desktop/extensions")
            assert extensions["agent"]["global_context_window"] == 32768
            assert any(p["name"] == "desktop-fixture" and not p["enabled"] for p in extensions["plugins"])
            print("Settings persistence verified through Rust HTTP API")
        finally:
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
