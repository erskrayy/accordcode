#!/usr/bin/env python3
"""Optional end-to-end test inside a disposable ARM64 Linux guest.

Run under an unlocked, isolated Secret Service. Requires a path to the
repository's tests/platform/mock_provider.py; never calls a real provider.
"""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import urllib.request
import uuid


def main():
    bin_path = Path.home() / ".local/bin/accordcode"
    mock = Path(sys.argv[1]).resolve()
    assert bin_path.is_file() and mock.is_file()
    ref = "vm-fixture-" + uuid.uuid4().hex
    provider = server = None
    workspace_parent = Path.home() / "Projects"
    workspace_parent.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="vm-test-", dir=workspace_parent) as temp:
        work = Path(temp)
        storage = work / "storage"
        project = work / "project"
        storage.mkdir(mode=0o700)
        project.mkdir(mode=0o700)
        try:
            provider = sp.Popen([sys.executable, str(mock)], stdout=sp.PIPE, text=True)
            port = int(provider.stdout.readline().strip().split("=")[1])
            sp.run(["secret-tool", "store", "--label=AccordCode VM test", "application", "accordcode",
                    "reference", ref], input="dummy-vm-key", text=True, check=True)
            path = storage / "connections.json"
            path.write_text(json.dumps({"version": 1, "connections": [{
                "id": "mock", "name": "Mock", "base_url": f"http://127.0.0.1:{port}/v1",
                "protocol": "open_ai_chat_completions", "auth": {"type": "api_key", "data": ref},
                "model_ids": ["mock-model"]}], "pending_cleanup": [], "selected_connection": "mock"}))
            os.chmod(path, 0o600)
            token = uuid.uuid4().hex + uuid.uuid4().hex
            server = sp.Popen([str(bin_path), "serve", "--storage", str(storage), "--cwd", str(project),
                               "--sandbox", "workspace-write", "--no-network", "--port", "0", "--token", token],
                              stdout=sp.PIPE, stderr=sp.PIPE, text=True)
            line = server.stdout.readline().strip()
            while not line.startswith("ACCORDCODE_SERVER_URL="):
                if server.poll() is not None:
                    raise RuntimeError("Guest engine failed to start")
                line = server.stdout.readline().strip()
            base = line.split("=", 1)[1] + "/api/v1"
            def request(method, path, data=None):
                req = urllib.request.Request(base + path, method=method,
                    headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
                    data=json.dumps(data).encode() if data is not None else None)
                return urllib.request.urlopen(req, timeout=60)
            with request("POST", "/sessions", {"name": "Guest fixture"}) as r:
                sid = json.load(r)["id"]
            session = f"/sessions/{sid}"
            with request("POST", session + "/messages", {"text": "USE_WRITE_TOOL", "mode": "write"}) as r:
                assert r.status == 202
            approved = False
            with request("GET", session + "/events?since=0") as stream:
                for raw in stream:
                    if not raw.startswith(b"data: "):
                        continue
                    event = json.loads(raw[6:])
                    if event["type"] == "permission_request":
                        assert not (project / "hello.txt").exists()
                        assert not approved
                        with request("POST", session + "/permissions/" + event["request_id"], {"decision": "allow"}):
                            approved = True
                    if event["type"] == "error":
                        raise RuntimeError("Guest engine signaled an error")
                    if event["type"] == "finished":
                        assert event["ok"]
                        break
            assert approved and (project / "hello.txt").read_text() == "hello from tool"
            assert not (storage / "hello.txt").exists()
            print("GUEST_REAL_AGENT_WRITE_OK: permission followed by file creation inside selected project")
        finally:
            for child in (server, provider):
                if child is not None:
                    child.terminate()
                    try:
                        child.wait(10)
                    except sp.TimeoutExpired:
                        child.kill()
                        child.wait()
            sp.run(["secret-tool", "clear", "application", "accordcode", "reference", ref], check=False)


if __name__ == "__main__":
    main()
