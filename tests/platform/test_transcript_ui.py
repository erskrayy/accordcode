#!/usr/bin/env python3
"""Test the bundled transcript UI and auth/session API without provider credentials.

Browser intercepts only the run stream/message/permission/test transcript fixture.
Use test_web.py --desktop-api for an actual engine and SSE integration run.
"""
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
    with tempfile.TemporaryDirectory(prefix="accordcode-transcript-") as name:
        temp = Path(name)
        storage, work, home = (temp / directory for directory in ("storage", "work", "home"))
        for directory in (storage, work, home):
            directory.mkdir(mode=0o700)
        token = "transcript-fixture-test-token"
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
        path.chmod(0o600)
        server = subprocess.Popen(
            [BIN, "serve", "--storage", str(storage), "--cwd", str(work),
             "--port", "0", "--token", token],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            env=dict(os.environ, HOME=str(home)),
        )
        browser = None
        try:
            while True:
                line = server.stdout.readline()
                if not line:
                    raise RuntimeError(server.stderr.read())
                if line.startswith("ACCORDCODE_SERVER_URL="):
                    base = line.strip().split("=", 1)[1]
                    break
            api(base, token, "POST", "/sessions", {"name": "Transcript fixture"})
            with socket.socket() as sock:
                sock.bind(("127.0.0.1", 0))
                port = sock.getsockname()[1]
            browser = subprocess.Popen(
                [CHROME, "--headless", "--no-sandbox", "--disable-gpu", "--disable-dev-shm-usage",
                 "--window-size=1260,900", f"--user-data-dir={temp / 'chrome'}",
                 f"--remote-debugging-port={port}", "about:blank"],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            subprocess.run(["node", str(ROOT / "tests/platform/web_cdp.mjs"), base,
                            token, str(port), "--transcript-only"], check=True, timeout=60)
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
