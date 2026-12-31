#!/usr/bin/env python3
"""End-to-end ACP mock client test against the real binary and loopback mock provider."""
import json
import os
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = os.environ.get("ACCORDCODE_BIN", str(ROOT / "target/debug/accordcode"))


class AcpClient:
    def __init__(self, storage, work):
        self.process = subprocess.Popen(
            [BIN, "acp", "--storage", str(storage), "--cwd", str(work)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        self.lines = queue.Queue()
        self.stderr = []
        threading.Thread(target=self._read_stdout, daemon=True).start()
        threading.Thread(
            target=lambda: self.stderr.extend(self.process.stderr.readlines()), daemon=True
        ).start()

    def _read_stdout(self):
        for line in self.process.stdout:
            line = line.strip()
            if line:
                self.lines.put(json.loads(line))

    def send(self, value):
        self.process.stdin.write(json.dumps(value) + "\n")
        self.process.stdin.flush()

    def request(self, id_value, method, params):
        self.send({"jsonrpc": "2.0", "id": id_value, "method": method, "params": params})

    def notify(self, method, params):
        self.send({"jsonrpc": "2.0", "method": method, "params": params})

    def receive(self, timeout=10.0):
        return self.lines.get(timeout=timeout)

    def wait_response(self, id_value, timeout=10.0, on_notification=None):
        deadline = time.time() + timeout
        while time.time() < deadline:
            message = self.lines.get(timeout=max(0.1, deadline - time.time()))
            if "method" in message and "id" in message and on_notification:
                on_notification(message)
                continue
            if message.get("id") == id_value and "method" not in message:
                return message
        raise TimeoutError(f"no response for {id_value}; stderr={''.join(self.stderr)}")


def main():
    root = Path(tempfile.mkdtemp(prefix="accordcode-acp-"))
    storage = root / "storage"
    work = root / "work"
    storage.mkdir(mode=0o700)
    work.mkdir(mode=0o700)
    os.chmod(root, 0o700)
    provider = subprocess.Popen(
        [sys.executable, str(ROOT / "tests/platform/mock_provider.py")],
        stdout=subprocess.PIPE, text=True,
    )
    secret_ref = f"acp-test-{os.getpid()}-{int(time.time())}"
    client = None
    try:
        port = int(provider.stdout.readline().strip().split("=")[1])
        subprocess.run(
            ["secret-tool", "store", "--label=AccordCode ACP test", "application", "accordcode", "reference", secret_ref],
            input="dummy-acp-key", text=True, check=True,
        )
        connections = {
            "version": 1,
            "connections": [{
                "id": "mock",
                "name": "Mock",
                "base_url": f"http://127.0.0.1:{port}/v1",
                "protocol": "open_ai_chat_completions",
                "auth": {"type": "api_key", "data": secret_ref},
                "model_ids": ["mock-model"],
            }],
            "pending_cleanup": [],
            "selected_connection": "mock",
        }
        path = storage / "connections.json"
        path.write_text(json.dumps(connections))
        os.chmod(path, 0o600)

        client = AcpClient(storage, work)
        client.request(1, "initialize", {
            "protocolVersion": 1,
            "clientCapabilities": {"fs": {"readTextFile": True, "writeTextFile": True}, "terminal": True},
            "clientInfo": {"name": "mock-client", "version": "0.1"},
        })
        init = client.wait_response(1)["result"]
        assert init["protocolVersion"] == 1, init
        assert init["agentCapabilities"]["loadSession"] is True
        assert init["agentInfo"]["name"] == "accordcode"

        client.request(2, "session/new", {"cwd": str(work), "mcpServers": []})
        session_id = client.wait_response(2)["result"]["sessionId"]
        assert session_id.startswith("ses-")

        # Basic prompt streaming -> agent_message_chunk + end_turn.
        client.request(3, "session/prompt", {
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "Hello ACP mock"}],
        })
        chunks = []
        deadline = time.time() + 10
        response = None
        while time.time() < deadline:
            message = client.receive(timeout=max(0.1, deadline - time.time()))
            if message.get("id") == 3 and "method" not in message:
                response = message
                break
            if message.get("method") == "session/update":
                update = message["params"]["update"]
                if update["sessionUpdate"] == "agent_message_chunk":
                    chunks.append(update["content"]["text"])
        assert response and response["result"]["stopReason"] == "end_turn", response
        assert "Mock reply: Hello ACP mock" in "".join(chunks), chunks

        # Permission flow: server initiates session/request_permission.
        client.request(4, "session/prompt", {
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "USE_WRITE_TOOL via acp"}],
        })
        saw_permission = False
        updates = []
        deadline = time.time() + 10
        response = None
        while time.time() < deadline:
            message = client.receive(timeout=max(0.1, deadline - time.time()))
            if message.get("method") == "session/request_permission":
                saw_permission = True
                params = message["params"]
                assert params["sessionId"] == session_id
                option_ids = [option["optionId"] for option in params["options"]]
                assert "allow" in option_ids and "deny" in option_ids
                client.send({
                    "jsonrpc": "2.0",
                    "id": message["id"],
                    "result": {"outcome": {"outcome": "selected", "optionId": "allow"}},
                })
                continue
            if message.get("method") == "session/update":
                updates.append(message["params"]["update"])
                continue
            if message.get("id") == 4 and "method" not in message:
                response = message
                break
        assert saw_permission, "expected session/request_permission"
        assert response and response["result"]["stopReason"] == "end_turn", response
        calls = [update for update in updates if update["sessionUpdate"] == "tool_call"]
        assert len(calls) == 1, calls  # permission references this call, not a duplicate
        assert all(update["toolCallId"] == calls[0]["toolCallId"] for update in updates
                   if update["sessionUpdate"] == "tool_call_update"), updates
        assert any(
            update["sessionUpdate"] == "tool_call_update" and update["status"] == "completed"
            for update in updates
        ), updates
        assert (work / "hello.txt").read_text() == "hello from tool"

        # Cancellation.
        client.request(5, "session/prompt", {
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "SLOW acp"}],
        })
        sent_cancel = False
        response = None
        deadline = time.time() + 8
        while time.time() < deadline:
            message = client.receive(timeout=max(0.1, deadline - time.time()))
            if message.get("method") == "session/update":
                update = message["params"]["update"]
                if update["sessionUpdate"] == "agent_message_chunk" and not sent_cancel:
                    client.notify("session/cancel", {"sessionId": session_id})
                    sent_cancel = True
                continue
            if message.get("id") == 5 and "method" not in message:
                response = message
                break
        assert sent_cancel
        assert response and response["result"]["stopReason"] == "cancelled", response

        # A provider may reuse a raw call ID in a later model response.
        client.request(54, "session/prompt", {
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "USE_REPEAT_TOOL"}],
        })
        calls = []
        approvals = []
        response = None
        deadline = time.time() + 10
        while time.time() < deadline:
            message = client.receive(timeout=max(0.1, deadline - time.time()))
            if message.get("method") == "session/request_permission":
                approvals.append(message["params"]["toolCall"]["toolCallId"])
                client.send({"jsonrpc":"2.0","id":message["id"],"result":{"outcome":{"outcome":"selected","optionId":"allow"}}})
            elif message.get("method") == "session/update":
                update = message["params"]["update"]
                if update["sessionUpdate"] == "tool_call":
                    calls.append(update["toolCallId"])
            elif message.get("id") == 54 and "method" not in message:
                response = message
                break
        assert response and response["result"]["stopReason"] == "end_turn", response
        assert len(calls) == 2 and len(set(calls)) == 2 and calls == approvals, (calls, approvals)
        assert all((work / f"repeat-{n}.txt").read_text() == f"execution {n}" for n in (1,2))

        # Cancellation while an ACP permission request is unanswered must
        # not wait for the 300-second response timeout.
        (work / "hello.txt").unlink()
        client.request(55, "session/prompt", {
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": "USE_WRITE_TOOL cancel pending acp"}],
        })
        late_id = None
        response = None
        deadline = time.time() + 6
        while time.time() < deadline:
            message = client.receive(timeout=max(0.1, deadline - time.time()))
            if message.get("method") == "session/request_permission":
                late_id = message["id"]
                client.notify("session/cancel", {"sessionId": session_id})
                continue
            if message.get("id") == 55 and "method" not in message:
                response = message
                break
        assert late_id and response and response["result"]["stopReason"] == "cancelled", response
        client.send({"jsonrpc":"2.0","id":late_id,"result":{"outcome":{"outcome":"selected","optionId":"allow"}}})
        assert not (work / "hello.txt").exists(), "Late ACP approval created a file"

        # Session load replays history and returns success.
        client.request(6, "session/load", {"sessionId": session_id, "cwd": str(work), "mcpServers": []})
        replayed = []
        response = None
        deadline = time.time() + 8
        while time.time() < deadline:
            message = client.receive(timeout=max(0.1, deadline - time.time()))
            if message.get("method") == "session/update":
                replayed.append(message["params"]["update"])
                continue
            if message.get("id") == 6 and "method" not in message:
                response = message
                break
        assert response and response["result"] == {}, response
        assert any(update["sessionUpdate"] == "user_message_chunk" for update in replayed)

        # Unknown method error.
        client.request(7, "session/does_not_exist", {})
        error = client.wait_response(7)
        assert error["error"]["code"] == -32601, error

        # Clean EOF shutdown.
        client.process.stdin.close()
        code = client.process.wait(timeout=5)
        assert code == 0, code
        print("ACP mock client test passed")
    finally:
        if client and client.process.poll() is None:
            client.process.kill()
        provider.terminate()
        try:
            provider.wait(timeout=2)
        except subprocess.TimeoutExpired:
            provider.kill()
        subprocess.run(
            ["secret-tool", "clear", "application", "accordcode", "reference", secret_ref],
            check=False,
        )
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    main()
