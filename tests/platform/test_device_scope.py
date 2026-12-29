#!/usr/bin/env python3
"""Real loopback API workspace isolation; no provider credentials or model calls."""
import hashlib
import fcntl
import json
import os
import subprocess
import tempfile
import urllib.error
import urllib.request
from pathlib import Path

from test_remote import start_server


def api(url, token, method, path, body=None, expected=200):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = "Bearer " + token
    req = urllib.request.Request(
        url + "/api/v1" + path, method=method, headers=headers,
        data=None if body is None else json.dumps(body).encode(),
    )
    try:
        with urllib.request.urlopen(req, timeout=10) as res:
            result = (res.status, json.loads(res.read()))
    except urllib.error.HTTPError as err:
        result = (err.code, json.loads(err.read()))
    assert result[0] == expected, (method, path, expected, result)
    return result[1]


def main():
    with tempfile.TemporaryDirectory(prefix="accordcode-device-scope-") as name:
        root = Path(name)
        storage, work_a, work_b = (root / child for child in ("storage", "a", "b"))
        for path in (storage, work_a, work_b):
            path.mkdir(mode=0o700)
        alias_a = root / "a-alias"
        alias_a.symlink_to(work_a, target_is_directory=True)
        connections = {
            "version": 1,
            "connections": [{
                "id": "mock", "name": "Mock", "base_url": "http://127.0.0.1:9/v1",
                "protocol": "open_ai_chat_completions",
                "auth": {"type": "api_key", "data": "unused-fixture"},
                "model_ids": ["mock-model"],
            }],
            "pending_cleanup": [], "selected_connection": "mock",
        }
        path = storage / "connections.json"
        path.write_text(json.dumps(connections))
        os.chmod(path, 0o600)
        # Legacy registry is deliberately not migrated, erased or accepted.
        legacy_token = "legacy-device-fixture-token"
        legacy_code = "old-code"
        digest = lambda value: hashlib.sha256(value.encode()).hexdigest()
        legacy = storage / "devices.json"
        legacy.write_text(json.dumps({"devices": [{
            "id": "dev-legacy", "name": "Legacy", "token_hash": digest(legacy_token),
            "status": "approved", "file_access": True, "created_at": 1,
        }], "pairings": [{
            "code_hash": digest(legacy_code), "expires_at": 9999999999, "used": False,
        }]}))
        os.chmod(legacy, 0o600)
        legacy_before = legacy.read_bytes()
        admin_a = "device-scope-admin-a-123456"
        admin_b = "device-scope-admin-b-123456"
        admin_a2 = "device-scope-admin-a2-123456"
        servers = []
        try:
            for work, token in ((work_a, admin_a), (work_b, admin_b), (alias_a, admin_a2)):
                proc, url = start_server(storage, work, token)
                servers.append((proc, url))
            (_, a), (_, b), (_, a2) = servers
            api(a, legacy_token, "GET", "/devices/me", expected=401)
            api(b, legacy_token, "GET", "/devices/me", expected=401)
            api(a, None, "POST", "/devices/pair", {"name": "old", "code": legacy_code}, 403)
            assert api(a, admin_a, "GET", "/devices")["devices"] == []
            assert api(b, admin_b, "GET", "/devices")["devices"] == []

            # Both servers see the same shared session storage as admins.
            own = api(a, admin_a, "POST", "/sessions", {"name": "Project A"}, 201)["id"]
            foreign = api(b, admin_b, "POST", "/sessions", {"name": "Project B"}, 201)["id"]
            assert {s["id"] for s in api(a, admin_a, "GET", "/sessions")["sessions"]} == {own, foreign}
            assert api(a, admin_a, "GET", f"/sessions/{foreign}")["id"] == foreign

            # Code created on A cannot pair on B or be replayed. A2 uses
            # the same canonical workspace and observes the latest registry.
            code = api(a, admin_a, "POST", "/devices/pairing", {}, 201)["code"]
            api(b, None, "POST", "/devices/pair", {"name": "Wrong", "code": code}, 403)
            phone = api(a2, None, "POST", "/devices/pair", {"name": "Phone A", "code": code}, 201)
            device, token = phone["device_id"], phone["token"]
            api(a, None, "POST", "/devices/pair", {"name": "Replay", "code": code}, 403)
            assert api(a, token, "GET", "/devices/me")["status"] == "pending"
            api(b, token, "GET", "/devices/me", expected=401)
            api(a, token, "GET", "/sessions", expected=403)
            api(b, admin_b, "POST", f"/devices/{device}/approve", {"allow_files": True}, 404)
            assert api(b, admin_b, "GET", "/devices")["devices"] == []
            api(a2, admin_a2, "POST", f"/devices/{device}/approve", {"allow_files": False})
            assert api(a, token, "GET", "/devices/me")["file_access"] is False
            assert api(a2, token, "GET", "/devices/me")["status"] == "approved"
            assert {s["id"] for s in api(a, token, "GET", "/sessions")["sessions"]} == {own}
            assert {s["id"] for s in api(a2, token, "GET", "/sessions?workspace=current")["sessions"]} == {own}
            api(b, token, "GET", "/sessions", expected=401)
            api(a, token, "GET", "/devices", expected=403)
            api(a, token, "GET", "/desktop/preferences", expected=403)

            # Every route that accepts a known session ID fails closed,
            # including events/cancel/tool/approval/model APIs.
            missing = api(a, token, "GET", "/sessions/ses-not-found", expected=404)
            foreign_routes = [
                ("GET", "", None),
                ("GET", "/messages", None),
                ("POST", "/messages", {"text": "No foreign edits", "mode": "plan"}),
                ("POST", "/cancel", {}),
                ("GET", "/events?since=0", None),
                ("GET", "/tools", None),
                ("POST", "/permissions/perm-fixture", {"decision": "allow"}),
                ("POST", "/model", {"model": "mock-model"}),
                ("POST", "/fork", {}),
                ("PATCH", "", {"archived": True}),
            ]
            for method, suffix, body in foreign_routes:
                denied = api(a, token, method, f"/sessions/{foreign}{suffix}", body, 404)
                assert denied == missing, (suffix, denied, missing)
            assert api(a, token, "GET", f"/sessions/{own}")["id"] == own
            api(a, token, "GET", f"/sessions/{own}/messages")
            api(a, token, "GET", f"/sessions/{own}/tools")
            api(a, token, "POST", f"/sessions/{own}/messages", {
                "text": "No writes before consent", "mode": "write", "model": "invalid-model",
            }, 415)
            api(b, admin_b, "PATCH", f"/sessions/{foreign}", {"archived": True})
            assert api(a, token, "GET", "/sessions?archived=true")["sessions"] == []
            api(a, admin_a, "PATCH", f"/sessions/{own}", {"archived": True})
            assert {s["id"] for s in api(a, token, "GET", "/sessions?archived=true")["sessions"]} == {own}
            api(a, admin_a, "PATCH", f"/sessions/{own}", {"archived": False})
            api(b, admin_b, "PATCH", f"/sessions/{foreign}", {"archived": False})

            # B can authorize another device independently.
            b_code = api(b, admin_b, "POST", "/devices/pairing", {}, 201)["code"]
            api(a, None, "POST", "/devices/pair", {"name": "Wrong B", "code": b_code}, 403)
            phone_b = api(b, None, "POST", "/devices/pair", {"name": "Phone B", "code": b_code}, 201)
            api(b, admin_b, "POST", f"/devices/{phone_b['device_id']}/approve", {"allow_files": True})
            assert api(b, phone_b["token"], "GET", "/devices/me")["file_access"] is True
            assert {s["id"] for s in api(b, phone_b["token"], "GET", "/sessions")["sessions"]} == {foreign}
            api(a, phone_b["token"], "GET", "/sessions", expected=401)

            # Explicit file-access consent survives across same-scope servers;
            # write request reaches normal model validation rather than a
            # no-file-access denial. No live model call is made.
            api(a2, admin_a2, "POST", f"/devices/{device}/approve", {"allow_files": True})
            assert api(a, token, "GET", "/devices/me")["file_access"] is True
            api(a, token, "POST", f"/sessions/{own}/messages", {
                "text": "Validate only", "mode": "write", "model": "invalid-model",
            }, 400)
            api(a, token, "POST", f"/sessions/{foreign}/messages", {"text": "No", "mode": "write"}, 404)
            api(a2, admin_a2, "POST", f"/devices/{device}/approve", {"allow_files": False})
            assert api(a, token, "GET", "/devices/me")["file_access"] is False

            # Revocation on A2 takes effect on A immediately, including an
            # already-open SSE stream (read may finish consuming queued frames).
            req = urllib.request.Request(
                a + f"/api/v1/sessions/{own}/events?since=0",
                headers={"Authorization": "Bearer " + token},
            )
            with urllib.request.urlopen(req, timeout=5) as stream:
                assert stream.status == 200
                assert stream.readline().startswith(b": keep-alive")
                api(a2, admin_a2, "DELETE", f"/devices/{device}")
                stream.read()
            api(a, token, "GET", "/devices/me", expected=401)
            assert api(a, admin_a, "GET", "/devices")["devices"] == []
            assert api(b, phone_b["token"], "GET", "/devices/me")["status"] == "approved"
            assert legacy.read_bytes() == legacy_before
            assert len(list(storage.glob("devices-workspace-*.json"))) == 2

            # Invalid registry content, a symlink and an in-progress
            # cross-process writer all fail closed instead of falling back
            # to a stale authorization snapshot or replacing another file.
            registry = storage / ("devices-workspace-" + hashlib.sha256(os.fsencode(work_b.resolve())).hexdigest() + ".json")
            valid = registry.read_bytes()
            registry.write_text("{broken")
            api(b, phone_b["token"], "GET", "/devices/me", expected=400)
            api(b, admin_b, "POST", "/devices/pairing", {}, 400)
            assert registry.read_text() == "{broken"
            registry.write_bytes(valid)
            other_file = root / "unrelated.json"
            other_file.write_bytes(valid)
            registry.unlink()
            registry.symlink_to(other_file)
            api(b, phone_b["token"], "GET", "/devices/me", expected=400)
            api(b, admin_b, "POST", "/devices/pairing", {}, 400)
            assert other_file.read_bytes() == valid
            registry.unlink()
            registry.write_bytes(valid)
            os.chmod(registry, 0o600)
            with registry.with_suffix(".lock").open("rb+") as locked:
                fcntl.flock(locked, fcntl.LOCK_EX)
                api(b, phone_b["token"], "GET", "/devices/me", expected=400)
                api(b, admin_b, "POST", "/devices/pairing", {}, 400)
                fcntl.flock(locked, fcntl.LOCK_UN)
            assert api(b, phone_b["token"], "GET", "/devices/me")["status"] == "approved"
            print("DEVICE_SCOPE_HTTP_OK: two workspaces, shared storage, canonical alias, revoke SSE, legacy fail closed")
        finally:
            for proc, _ in servers:
                if proc.poll() is None:
                    proc.terminate()
                    try:
                        proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait()


if __name__ == "__main__":
    main()
