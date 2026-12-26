#!/usr/bin/env python3
"""Remote CLI end-to-end test: local server + local `accordcode remote` client processes only."""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = os.environ.get("ACCORDCODE_BIN", str(ROOT / "target/debug/accordcode"))


def start_server(storage, work, token):
    process = subprocess.Popen(
        [BIN, "serve", "--storage", str(storage), "--cwd", str(work), "--port", "0", "--token", token],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    while True:
        line = process.stdout.readline()
        if not line:
            raise RuntimeError("server failed: " + process.stderr.read())
        if line.startswith("ACCORDCODE_SERVER_URL="):
            return process, line.strip().split("=", 1)[1]


def run(url, *args, token=None, token_file=None, check=True, background=False):
    command = [BIN, "remote", url]
    if token:
        command += ["--token", token]
    if token_file:
        command += ["--token-file", str(token_file)]
    command += list(args)
    if background:
        return subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    result = subprocess.run(command, capture_output=True, text=True, timeout=20)
    if check and result.returncode != 0:
        raise AssertionError(f"command failed: {command}\nstdout={result.stdout}\nstderr={result.stderr}")
    return result


def main():
    temp = Path(tempfile.mkdtemp(prefix="accordcode-remote-"))
    provider = None
    servers = []
    try:
        work1 = temp / "work1"
        work2 = temp / "work2"
        storage1 = temp / "storage1"
        storage2 = temp / "storage2"
        for path in (work1, work2, storage1, storage2):
            path.mkdir(mode=0o700)
        os.chmod(temp, 0o700)
        provider = subprocess.Popen(
            [sys.executable, str(ROOT / "tests/platform/mock_provider.py")],
            stdout=subprocess.PIPE, text=True,
        )
        mock_port = int(provider.stdout.readline().strip().split("=")[1])
        secret_ref = f"remote-test-{os.getpid()}-{int(time.time())}"
        subprocess.run(
            ["secret-tool", "store", "--label=AccordCode remote test", "application", "accordcode", "reference", secret_ref],
            input="dummy-remote-key", text=True, check=True,
        )
        connections = {
            "version": 1,
            "connections": [{
                "id": "mock",
                "name": "Mock",
                "base_url": f"http://127.0.0.1:{mock_port}/v1",
                "protocol": "open_ai_chat_completions",
                "auth": {"type": "api_key", "data": secret_ref},
                "model_ids": ["mock-model"],
            }],
            "pending_cleanup": [],
            "selected_connection": "mock",
        }
        path = storage1 / "connections.json"
        path.write_text(json.dumps(connections))
        os.chmod(path, 0o600)
        admin1 = "remote-admin-token-111111111111"
        admin2 = "remote-admin-token-222222222222"
        process1, url1 = start_server(storage1, work1, admin1)
        servers.append(process1)
        # Second isolated server has a different storage and workspace.
        process2, url2 = start_server(storage2, work2, admin2)
        servers.append(process2)

        token_file = temp / "device-token.json"
        pairing = json.loads(run(url1, "pair-code", "--json", token=admin1).stdout)
        code = pairing["code"]
        paired = run(
            url1, "pair", "remote-device", code, token_file=token_file,
        )
        assert "pending" in paired.stdout, paired.stdout
        assert (os.stat(token_file).st_mode & 0o777) == 0o600
        # Find device id via admin devices listing.
        devices = run(url1, "devices", token=admin1).stdout
        device_id = devices.split("\t")[0]
        status = run(url1, "status", token_file=token_file).stdout
        assert "pending" in status, status
        run(url1, "approve", device_id, token=admin1)
        status = run(url1, "status", token_file=token_file).stdout
        assert "approved" in status, status

        created = run(url1, "new", "--name", "remote-chat", token_file=token_file).stdout.strip()
        assert created.startswith("ses-"), created
        sessions = run(url1, "sessions", token_file=token_file).stdout
        assert created in sessions, sessions

        # Device without file-access consent can use plan mode but not write mode.
        plan = run(url1, "prompt", created, "Hello remote plan", "--mode", "plan", token_file=token_file)
        assert "Mock reply: Hello remote plan" in plan.stdout, plan.stdout
        denied = run(url1, "prompt", created, "write attempt", "--mode", "write", token_file=token_file, check=False)
        assert denied.returncode != 0 and "415" in denied.stderr, denied.stderr

        # Explicit administrator file-access consent enables write mode and permissions.
        run(url1, "approve", device_id, "--allow-files", token=admin1)
        allowed = run(
            url1, "prompt", created, "USE_WRITE_TOOL remote", "--mode", "write", "--approve-tools",
            token_file=token_file,
        )
        if not (work1 / "hello.txt").exists():
            raise AssertionError(f"stdout={allowed.stdout!r} stderr={allowed.stderr!r}")
        assert (work1 / "hello.txt").read_text() == "hello from tool", allowed.stderr
        assert not (work2 / "hello.txt").exists()

        # Cancellation from a second local client process.
        slow = run(url1, "prompt", created, "SLOW remote", "--mode", "plan", token_file=token_file, background=True)
        time.sleep(0.6)
        cancelled = run(url1, "cancel", created, token_file=token_file)
        assert '"cancelled":true' in cancelled.stdout, cancelled.stdout
        out, err = slow.communicate(timeout=6)
        assert slow.returncode == 0, err
        assert "partial" in out or "Response stopped" in err, (out, err)

        history = run(url1, "history", created, token_file=token_file).stdout
        assert "Hello remote plan" in history, history

        # Isolation: second server storage has no sessions and rejects the first device token.
        empty = json.loads(run(url2, "sessions", "--json", token=admin2).stdout)
        assert empty["sessions"] == [], empty
        foreign = run(url2, "sessions", token_file=token_file, check=False)
        assert foreign.returncode != 0 and "different server URL" in foreign.stderr, foreign.stderr
        raw_token = json.loads(token_file.read_text())["token"]
        direct = run(url2, "sessions", token=raw_token, check=False)
        assert direct.returncode != 0 and "401" in direct.stderr, direct.stderr

        # Revocation takes effect immediately.
        run(url1, "revoke", device_id, token=admin1)
        revoked = run(url1, "sessions", token_file=token_file, check=False)
        assert revoked.returncode != 0 and "401" in revoked.stderr, revoked.stderr

        # Graceful shutdown with an active generation cancels and drains it.
        active = run(url1, "prompt", created, "SLOW shutdown", "--mode", "plan", token=admin1, background=True)
        time.sleep(0.5)
        started_shutdown = time.time()
        process1.terminate()
        assert process1.wait(timeout=5) == 0
        assert time.time() - started_shutdown < 4.5
        active_out, active_err = active.communicate(timeout=5)
        assert active.returncode == 0, (active_out, active_err)
        subprocess.run(
            ["secret-tool", "clear", "application", "accordcode", "reference", secret_ref],
            check=False,
        )
        print("Remote control two-process test passed")
    finally:
        for process in servers:
            process.terminate()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()
        if provider:
            provider.terminate()
            try:
                provider.wait(timeout=2)
            except subprocess.TimeoutExpired:
                provider.kill()
        shutil.rmtree(temp, ignore_errors=True)


if __name__ == "__main__":
    main()
