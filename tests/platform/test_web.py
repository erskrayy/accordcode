#!/usr/bin/env python3
"""Headless Chromium check of the local Web UI against a real local server and mock provider."""
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = os.environ.get("ACCORDCODE_BIN", str(ROOT / "target/debug/accordcode"))
CHROME = os.environ.get("CHROME_BIN") or next(
    (path for path in ("/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser")
     if os.path.exists(path)),
    None,
)


def api(base, token, method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(
        f"{base}/api/v1{path}", data=data, method=method,
        headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        return json.loads(response.read())


def main():
    if not CHROME:
        print("SKIP: no Chromium/Chrome binary available")
        return
    temp = Path(tempfile.mkdtemp(prefix="accordcode-web-"))
    storage = temp / "storage"
    work = temp / "work"
    storage.mkdir(mode=0o700)
    work.mkdir(mode=0o700)
    os.chmod(temp, 0o700)
    provider = None
    server = None
    secret_ref = f"web-test-{os.getpid()}-{int(time.time())}"
    try:
        provider = subprocess.Popen(
            [sys.executable, str(ROOT / "tests/platform/mock_provider.py")],
            stdout=subprocess.PIPE, text=True,
        )
        port = int(provider.stdout.readline().strip().split("=")[1])
        subprocess.run(
            ["secret-tool", "store", "--label=AccordCode Web test", "application", "accordcode", "reference", secret_ref],
            input="dummy-web-key", text=True, check=True,
        )
        connections = {
            "version": 1,
            "connections": [{
                "id": "mock", "name": "Mock",
                "base_url": f"http://127.0.0.1:{port}/v1",
                "protocol": "open_ai_chat_completions",
                "auth": {"type": "api_key", "data": secret_ref},
                "model_ids": ["mock-model"],
            }],
            "pending_cleanup": [], "selected_connection": "mock",
        }
        path = storage / "connections.json"
        path.write_text(json.dumps(connections))
        os.chmod(path, 0o600)
        token = "web-test-token-123456789012"
        server = subprocess.Popen(
            [BIN, "serve", "--storage", str(storage), "--cwd", str(work), "--port", "0", "--token", token],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        while True:
            line = server.stdout.readline()
            if line.startswith("ACCORDCODE_SERVER_URL="):
                base = line.strip().split("=", 1)[1]
                break
        created = api(base, token, "POST", "/sessions", {"name": "Browser session"})
        assert created["id"].startswith("ses-")
        profile = temp / "chrome-profile"
        result = subprocess.run(
            [
                CHROME, "--headless=new", "--no-sandbox", "--disable-gpu", "--disable-dev-shm-usage",
                f"--user-data-dir={profile}", "--virtual-time-budget=5000", "--dump-dom",
                f"{base}/#token={token}",
            ],
            capture_output=True, text=True, timeout=30,
        )
        dom = result.stdout
        assert 'id="app-shell" class="app-shell"' in dom, result.stderr[-500:]
        assert 'id="auth-screen" class="auth-screen" hidden=""' in dom
        assert "Browser session" in dom, "session list was not rendered"
        assert "mock-model" in dom, "model select was not populated"
        assert token not in dom, "token must not remain in DOM after boot"
        assert "dummy-web-key" not in dom and secret_ref not in dom

        # Interactive browser flow through Chrome DevTools Protocol (Node >= 22).
        node = shutil.which("node")
        if node:
            with socket.socket() as probe:
                probe.bind(("127.0.0.1", 0))
                debug_port = probe.getsockname()[1]
            chrome = subprocess.Popen(
                [
                    CHROME, "--headless=new", "--no-sandbox", "--disable-gpu", "--disable-dev-shm-usage",
                    f"--remote-debugging-port={debug_port}", f"--user-data-dir={profile}-cdp",
                    "about:blank",
                ],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            try:
                result = subprocess.run(
                    [node, str(ROOT / "tests/platform/web_cdp.mjs"), base, token, str(debug_port)],
                    capture_output=True, text=True, timeout=45,
                )
                assert result.returncode == 0, f"CDP failure:\nstdout={result.stdout}\nstderr={result.stderr}"
                assert "WEB_CDP_OK" in result.stdout, result.stdout
            finally:
                chrome.terminate()
                try:
                    chrome.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    chrome.kill()
            assert (work / "hello.txt").read_text() == "hello from tool"
        else:
            print("SKIP CDP interaction: node not available")
        print("Web UI headless browser test passed")
    finally:
        for process in (server, provider):
            if process:
                process.terminate()
                try:
                    process.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    process.kill()
        subprocess.run(["secret-tool", "clear", "application", "accordcode", "reference", secret_ref], check=False)
        shutil.rmtree(temp, ignore_errors=True)


if __name__ == "__main__":
    main()
