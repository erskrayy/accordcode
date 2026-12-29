#!/usr/bin/env python3
"""Exercise the Web UI in Chromium or use --desktop-api for the native shell API smoke test."""
import json
import math
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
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


def desktop_api(base, token, session, work):
    path = f"/sessions/{session}"
    cursor = 0

    def stream():
        nonlocal cursor
        request = urllib.request.Request(
            f"{base}/api/v1{path}/events?since={cursor}",
            headers={"Authorization": f"Bearer {token}", "Accept": "text/event-stream"},
        )
        with urllib.request.urlopen(request, timeout=10) as response:
            for line in response:
                if line.startswith(b"id:"):
                    event_id = int(line[3:])
                    assert event_id > cursor
                    cursor = event_id
                elif line.startswith(b"data:"):
                    yield json.loads(line[5:])

    def prompt(text, mode, decision=None):
        started = api(base, token, "POST", path + "/messages", {"text": text, "mode": mode})
        # HTTP acceptance must include a durable user event, even before the
        # provider starts or an interrupted client reconnects.
        accepted = api(base, token, "GET", path)
        assert sum(m["role"] == "user" and m["content"] == text for m in accepted["messages"]) == 1, accepted
        assert accepted["turn"] == started["turn"]
        if accepted["running"] is not None:
            assert accepted["running"]["turn"] == started["turn"]
        events = []
        # Disconnect after one chunk and resume from the last processed SSE id.
        if text == "SLOW":
            for event in stream():
                events.append(event)
                assert event["type"] not in ("error", "finished"), event
                if event["type"] == "text_delta":
                    break
        for event in stream():
            events.append(event)
            if event["type"] == "permission_request":
                assert decision and not (work / "hello.txt").exists()
                tools = api(base, token, "GET", path + "/tools")["tools"]
                assert any(tool["id"] == event["call_id"] and tool["response_index"] == event["response_index"]
                           and tool["status"] == "pending" for tool in tools), tools
                api(base, token, "POST", path + "/permissions/" + event["request_id"],
                    {"decision": decision})
            assert event["type"] != "error", event
            if event["type"] == "finished":
                break
        assert events[-1]["type"] == "finished" and events[-1]["ok"], events[-1]
        assert api(base, token, "GET", path)["running"] is None, "Finished run still occupies the session"
        return events

    reply = prompt("SLOW", "plan")
    assert "".join(e["text"] for e in reply if e["type"] == "text_delta") == "partial finished"
    assert "partial finished" in json.dumps(api(base, token, "GET", path)["messages"])
    for suffix in ("first", "second"):
        once = prompt("VERIFY_PROMPT_ONCE " + suffix, "plan")
        assert "".join(e["text"] for e in once if e["type"] == "text_delta") == "Prompt copies: 1", once
    timed = prompt("METRICS_SAMPLE", "plan")
    reasoning = [event for event in timed if event["type"] == "reasoning_delta"]
    assert "".join(event["text"] for event in reasoning) == "first reasoning burstёж", reasoning
    assert reasoning[0]["reasoning_chars_per_second"] is None
    assert 0 < reasoning[-1]["reasoning_chars_per_second"] < 20, reasoning
    metric = [event["metrics"] for event in timed if event["type"] == "metrics"][-1]
    assert metric["estimated"] is False and metric["reasoning_tokens"] == 12
    assert metric["observed_ttft_ms"] >= 0
    assert 0 < metric["text_tokens_per_second"] < 80, metric
    assert 0 < metric["reasoning_chars_per_second"] < 20, metric
    assistant = [message for message in api(base,token,"GET",path)["messages"] if message["role"] == "assistant"][-1]
    # JSON persistence may differ by one floating-point ULP on reload.
    # Compare timing/rate numerics tightly, and all identity/count fields exactly.
    assert assistant["metrics"].keys() == metric.keys()
    for key, value in metric.items():
        restored = assistant["metrics"][key]
        assert math.isclose(restored, value, rel_tol=1e-12) if isinstance(value, float) else restored == value, (key, restored, value)
    # A read-only paired device cannot approve another session's write.
    code = api(base, token, "POST", "/devices/pairing", {})["code"]
    device = api(base, "", "POST", "/devices/pair", {"name": "read-only fixture", "code": code})
    api(base, token, "POST", f"/devices/{device['device_id']}/approve", {"allow_files": False})
    api(base, token, "POST", path + "/messages", {"text": "USE_WRITE_TOOL stop-before-approval", "mode": "write"})
    request_id = None
    for event in stream():
        if event["type"] == "permission_request":
            request_id = event["request_id"]
            permission_path = path + "/permissions/" + request_id
            pending = api(base, token, "GET", path)["running"]
            assert request_id in pending["pending_permissions"], pending
            try:
                api(base, device["token"], "POST", permission_path, {"decision": "allow"})
                raise AssertionError("Read-only device approved an administrator write")
            except urllib.error.HTTPError as exc:
                assert exc.code == 403, exc
            assert not (work / "hello.txt").exists()
            assert api(base, token, "POST", path + "/cancel", {})["cancelled"]
            try:
                api(base, token, "POST", permission_path, {"decision": "allow"})
                raise AssertionError("Cancelled permission accepted a late approval")
            except urllib.error.HTTPError as exc:
                assert exc.code == 404, exc
        if event["type"] == "finished":
            assert event["interrupted"] and not event["ok"], event
            break
    assert request_id and not (work / "hello.txt").exists()
    assert api(base, token, "GET", path)["running"] is None
    api(base, token, "DELETE", f"/devices/{device['device_id']}")
    print("Durable prompt acceptance, single-copy context, read-only approval denial and stop-before-approval passed")
    for decision in ("deny", "allow"):
        events = prompt("USE_WRITE_TOOL " + decision, "write", decision)
        requests = [e for e in events if e["type"] == "permission_request"]
        assert requests and all(e.get("call_id") for e in requests)
        starts = {e["id"]: e for e in events if e["type"] == "tool_start"}
        results = {e["id"]: e for e in events if e["type"] == "tool_result"}
        assert all(req["call_id"] in starts and req["call_id"] in results for req in requests)
        assert all(isinstance(e["response_index"], int) for e in starts.values())
        saved = api(base, token, "GET", path)["messages"]
        assert all(any(m.get("id") == req["call_id"] and m["role"] == "tool" for m in saved) for req in requests)
        assert (work / "hello.txt").exists() == (decision == "allow")
    assert (work / "hello.txt").read_text() == "hello from tool"
    (work / "hello.txt").unlink()
    repeated = prompt("USE_REPEAT_TOOL", "write", "allow")
    repeated_requests = [e for e in repeated if e["type"] == "permission_request"]
    repeated_results = [e for e in repeated if e["type"] == "tool_result"]
    assert len(repeated_requests) == len(repeated_results) == 2
    assert {e["call_id"] for e in repeated_requests} == {"same_raw_id"}
    assert [e["response_index"] for e in repeated_requests] == [0, 1]
    assert [e["response_index"] for e in repeated_results] == [0, 1]
    assert len({e["request_id"] for e in repeated_requests}) == 2
    assert [(work / f"repeat-{n}.txt").read_text() for n in (1,2)] == ["execution 1","execution 2"]
    print("Chat, SSE reconnect, persisted messages and permission deny/allow passed; repeated provider IDs are distinct")
    fork = api(base, token, "POST", path + "/fork", {})["id"]
    assert fork != session
    assert "partial finished" in json.dumps(api(base, token, "GET", "/sessions/" + fork)["messages"])
    for mode in ("council", "council-write"):
        try:
            api(base, token, "POST", path + "/messages", {"text": "Review", "mode": mode})
        except urllib.error.HTTPError as exc:
            assert exc.code == 400 and b"Start Council in a new session" in exc.read()
        else:
            raise AssertionError("Council started inside an ordinary session")
    council = api(base, token, "POST", "/sessions", {})["id"]
    path = f"/sessions/{council}"
    cursor = 0
    api(base, token, "POST", path + "/messages", {"text": "SLOW review", "mode": "council"})
    stopped = False
    for event in stream():
        if event["type"] == "council_start" and not stopped:
            stopped = api(base, token, "POST", path + "/cancel", {})["cancelled"]
        if event["type"] == "finished":
            assert stopped and event["interrupted"], event
            break
    events = prompt("Continue the design review", "council")
    roles = {e["role"] for e in events if e["type"] == "council_done" and e["text"]}
    assert len(roles) >= 2, roles
    assert "Council report" in events[-1].get("text", "")
    completed = [e for e in events if e["type"] == "council_done"]
    assert all(isinstance(e["elapsed_ms"], int) and e["elapsed_ms"] >= 0 for e in completed)
    transcript = api(base, token, "GET", path)["messages"]
    saved = [m for m in transcript if m["role"] == "council"]
    assert saved and all("metrics" in m and "reasoning" in m and "tools" in m for m in saved)
    print("Session fork, Council stop, multi-agent continuation, report and history passed")


def main():
    desktop = "--desktop-api" in sys.argv
    if not desktop and "--native" not in sys.argv and not CHROME:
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
        if "--native" in sys.argv:
            return subprocess.run([sys.executable, str(ROOT / "tests/platform/native.py"), str(storage), str(work)],
                                  env={**os.environ, "ACCORDCODE_BIN": BIN}, check=True, timeout=40)
        token = "web-test-token-123456789012"
        server = subprocess.Popen(
            [BIN, "serve", "--storage", str(storage), "--cwd", str(work), "--port", "0", "--token", token],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        while True:
            line = server.stdout.readline()
            if not line:
                raise RuntimeError(server.stderr.read())
            if line.startswith("ACCORDCODE_SERVER_URL="):
                base = line.strip().split("=", 1)[1]
                break
        created = api(base, token, "POST", "/sessions", {"name": "Browser session"})
        assert created["id"].startswith("ses-")
        if desktop:
            return desktop_api(base, token, created["id"], work)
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
