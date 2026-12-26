import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from accordcode import AccordCodeClient, AccordCodeError  # noqa: E402


class SdkTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.bin = os.environ.get("ACCORDCODE_BIN", str(ROOT / "target/debug/accordcode"))
        cls.temp = tempfile.mkdtemp(prefix="accordcode-py-sdk-")
        cls.storage = os.path.join(cls.temp, "storage")
        cls.work = os.path.join(cls.temp, "work")
        os.makedirs(cls.storage, mode=0o700)
        os.makedirs(cls.work, mode=0o700)
        os.chmod(cls.temp, 0o700)
        cls.provider = subprocess.Popen(
            [sys.executable, str(ROOT / "tests/platform/mock_provider.py")],
            stdout=subprocess.PIPE,
            text=True,
        )
        port_line = cls.provider.stdout.readline().strip()
        cls.mock_port = int(port_line.split("=")[1])
        cls.secret_ref = f"py-sdk-test-{os.getpid()}-{int(time.time())}"
        subprocess.run(
            [
                "secret-tool", "store", "--label=AccordCode Python SDK test",
                "application", "accordcode", "reference", cls.secret_ref,
            ],
            input="dummy-py-key", text=True, check=True,
        )
        connections = {
            "version": 1,
            "connections": [{
                "id": "mock",
                "name": "Mock",
                "base_url": f"http://127.0.0.1:{cls.mock_port}/v1",
                "protocol": "open_ai_chat_completions",
                "auth": {"type": "api_key", "data": cls.secret_ref},
                "model_ids": ["mock-model"],
            }],
            "pending_cleanup": [],
            "selected_connection": "mock",
        }
        path = os.path.join(cls.storage, "connections.json")
        with open(path, "w") as handle:
            json.dump(connections, handle)
        os.chmod(path, 0o600)
        cls.token = f"py-token-{os.getpid()}-{int(time.time())}"
        cls.server = subprocess.Popen(
            [
                cls.bin, "serve", "--storage", cls.storage, "--cwd", cls.work,
                "--port", "0", "--token", cls.token,
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        while True:
            line = cls.server.stdout.readline()
            if not line:
                raise RuntimeError("server failed to start: " + cls.server.stderr.read())
            if line.startswith("ACCORDCODE_SERVER_URL="):
                cls.base_url = line.strip().split("=", 1)[1]
                break
        cls.client = AccordCodeClient(cls.base_url, cls.token)

    @classmethod
    def tearDownClass(cls):
        for process in (cls.server, cls.provider):
            process.terminate()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()
        subprocess.run(
            ["secret-tool", "clear", "application", "accordcode", "reference", cls.secret_ref],
            check=False,
        )
        shutil.rmtree(cls.temp, ignore_errors=True)

    def test_health_models_and_auth(self):
        health = self.client.health()
        self.assertEqual(health["status"], "ok")
        models = self.client.models()
        self.assertEqual(models["active_connection"], "mock")
        serialized = json.dumps(models)
        self.assertNotIn("dummy-py-key", serialized)
        self.assertNotIn(self.secret_ref, serialized)
        bad = AccordCodeClient(self.base_url, "wrong-token-00000000")
        with self.assertRaises(AccordCodeError) as context:
            bad.models()
        self.assertEqual(context.exception.status, 401)

    def test_prompt_stream_and_history(self):
        session = self.client.create_session(name="Python chat")
        texts = []
        finished = False
        for event in self.client.prompt(session["id"], "Hello Python stream", mode="plan"):
            if event.data.get("type") == "text_delta":
                texts.append(event.data.get("text", ""))
            if event.data.get("type") == "finished":
                finished = event.data.get("ok") is True
        self.assertTrue(finished)
        self.assertIn("Mock reply: Hello Python stream", "".join(texts))
        detail = self.client.get_session(session["id"])
        self.assertTrue(any(m["role"] == "assistant" for m in detail["messages"]))
        self.assertGreaterEqual(detail["cost"]["input_tokens"], 10)

    def test_permission_and_cancel(self):
        session = self.client.create_session(name="Python permissions")
        saw_permission = False
        for event in self.client.prompt(session["id"], "USE_WRITE_TOOL now", mode="write"):
            if event.data.get("type") == "permission_request":
                saw_permission = True
                self.client.resolve_permission(session["id"], event.data["request_id"], "allow")
        self.assertTrue(saw_permission)
        with open(os.path.join(self.work, "hello.txt")) as handle:
            self.assertEqual(handle.read(), "hello from tool")

        started = self.client.send_prompt(session["id"], "SLOW generation", mode="plan")
        cancelled = False
        for event in self.client.stream_events(
            session["id"], since=0, filter_prompt_id=started["prompt_id"]
        ):
            if event.data.get("type") == "text_delta":
                response = self.client.cancel(session["id"])
                self.assertTrue(response["cancelled"])
            if event.data.get("type") == "finished" and event.data.get("prompt_id") == started["prompt_id"]:
                cancelled = event.data.get("interrupted") is True or event.data.get("ok") is False
        self.assertTrue(cancelled)

    def test_device_pairing_and_errors(self):
        pairing = self.client.create_pairing()
        paired = AccordCodeClient.pair_device(self.base_url, "py-device", pairing["code"])
        device = AccordCodeClient(self.base_url, paired["token"])
        with self.assertRaises(AccordCodeError) as context:
            device.list_sessions()
        self.assertEqual(context.exception.status, 403)
        self.assertEqual(device.device_status()["status"], "pending")
        self.client.approve_device(paired["device_id"], allow_files=False)
        self.assertEqual(device.device_status()["status"], "approved")
        session = device.create_session(name="device session")
        for event in device.prompt(session["id"], "Device plan", mode="plan"):
            self.assertGreater(event.id, 0)
        with self.assertRaises(AccordCodeError) as context:
            device.send_prompt(session["id"], "write", mode="write")
        self.assertEqual(context.exception.status, 415)
        self.client.revoke_device(paired["device_id"])
        with self.assertRaises(AccordCodeError) as context:
            device.get_session(session["id"])
        self.assertEqual(context.exception.status, 401)

    def test_provider_error_and_background_task(self):
        session = self.client.create_session(name="errors")
        saw_error = False
        for event in self.client.prompt(session["id"], "FAIL_500 please", mode="plan"):
            if event.data.get("type") == "error":
                saw_error = True
            if event.data.get("type") == "finished" and event.data.get("ok") is False:
                saw_error = True
        self.assertTrue(saw_error)
        task = self.client.start_task("Background python task", mode="plan")
        self.assertTrue(task["id"].startswith("task-"))
        logs = ""
        for _ in range(60):
            response = self.client.task_logs(task["id"])
            logs = response["log"]
            if "finished" in logs or str(response["status"]) == "done":
                break
            time.sleep(0.1)
        self.assertTrue(any(entry["id"] == task["id"] for entry in self.client.list_tasks()["tasks"]))


if __name__ == "__main__":
    unittest.main()
