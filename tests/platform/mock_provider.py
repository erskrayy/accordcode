#!/usr/bin/env python3
"""Loopback-only OpenAI Chat Completions mock provider for platform tests.

No real network or credentials are used. Prints PORT=<port> on startup.
Prompt keywords:
  USE_WRITE_TOOL  -> emits a write_file tool call (requires permission in write mode)
  SLOW            -> streams a partial delta then waits before finishing
  FAIL_500        -> returns HTTP 500
"""
import json
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def flatten(content):
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return " ".join(str(part.get("text", "")) for part in content if isinstance(part, dict))
    return ""


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.0"

    def log_message(self, *args):
        pass

    def send_json(self, status, payload):
        data = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def send_sse(self, events, delay_before=0.0, slow_after=None):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        try:
            for index, event in enumerate(events):
                if slow_after is not None and index == slow_after:
                    time.sleep(8)
                if event == "[DONE]":
                    self.wfile.write(b"data: [DONE]\n\n")
                else:
                    self.wfile.write(b"data: " + json.dumps(event).encode("utf-8") + b"\n\n")
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass

    def do_GET(self):
        if self.path.rstrip("/").endswith("/models"):
            self.send_json(200, {"data": [{"id": "mock-model"}]})
        else:
            self.send_json(404, {"error": "not found"})

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0") or "0")
        raw = self.rfile.read(length) if length else b"{}"
        try:
            body = json.loads(raw or b"{}")
        except ValueError:
            body = {}
        if not self.path.split("?")[0].endswith("/chat/completions"):
            self.send_json(404, {"error": "not found"})
            return
        messages = body.get("messages", [])
        user_text = ""
        last_user_index = -1
        for index, message in enumerate(messages):
            if message.get("role") == "user":
                user_text = flatten(message.get("content"))
                last_user_index = index
        tool_results = [
            message
            for message in messages[last_user_index + 1 :]
            if message.get("role") == "tool"
        ]
        if "VERIFY_PROMPT_ONCE" in user_text and not tool_results:
            count = sum(
                message.get("role") == "user" and flatten(message.get("content")) == user_text
                for message in messages
            )
            self.send_sse([
                {"choices": [{"index": 0, "delta": {"content": f"Prompt copies: {count}"}, "finish_reason": None}]},
                {"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
                {"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 5}},
                "[DONE]",
            ])
            return
        if "METRICS_SAMPLE" in user_text and not tool_results:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            events = [
                {"choices":[{"index":0,"delta":{"reasoning_content":"first reasoning burst"},"finish_reason":None}]},
                {"choices":[{"index":0,"delta":{"reasoning_content":"ёж"},"finish_reason":None}]},
                {"choices":[{"index":0,"delta":{"content":"Final answer "},"finish_reason":None}]},
                {"choices":[{"index":0,"delta":{"content":"from metrics fixture"},"finish_reason":None}]},
                {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]},
                {"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":20,"completion_tokens_details":{"reasoning_tokens":12}}},
            ]
            try:
                for index, event in enumerate(events):
                    if index in (1, 3):
                        time.sleep(0.25)
                    self.wfile.write(b"data: " + json.dumps(event).encode() + b"\n\n")
                    self.wfile.flush()
                self.wfile.write(b"data: [DONE]\n\n")
                self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError):
                pass
            return
        if "FAIL_500" in user_text and not tool_results:
            self.send_json(500, {"error": {"message": "mock server error"}})
            return
        if "USE_REPEAT_TOOL" in user_text and len(tool_results) < 2:
            num = len(tool_results) + 1
            args = json.dumps({"path": f"repeat-{num}.txt", "content": f"execution {num}", "overwrite": True})
            self.send_sse([
                {"choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": [{"index": 0, "id": "same_raw_id", "type": "function", "function": {"name": "write_file", "arguments": args}}]}, "finish_reason": None}]},
                {"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]},
                {"choices": [], "usage": {"prompt_tokens": 20, "completion_tokens": 6}},
                "[DONE]",
            ])
            return
        if "USE_WRITE_TOOL" in user_text and not tool_results:
            args = json.dumps({"path": "hello.txt", "content": "hello from tool", "overwrite": True})
            events = [
                {"choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": [{"index": 0, "id": "call_mock_1", "type": "function", "function": {"name": "write_file", "arguments": args}}]}, "finish_reason": None}]},
                {"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]},
                {"choices": [], "usage": {"prompt_tokens": 12, "completion_tokens": 4}},
                "[DONE]",
            ]
            self.send_sse(events)
            return
        if tool_results:
            output = flatten(tool_results[-1].get("content"))
            text = "TOOL_DONE: " + output[:120].replace("\n", " ")
            events = [
                {"choices": [{"index": 0, "delta": {"role": "assistant", "content": text}, "finish_reason": None}]},
                {"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
                {"choices": [], "usage": {"prompt_tokens": 20, "completion_tokens": 6}},
                "[DONE]",
            ]
            self.send_sse(events)
            return
        if "SLOW" in user_text:
            events = [
                {"choices": [{"index": 0, "delta": {"role": "assistant", "content": "partial "}, "finish_reason": None}]},
                {"choices": [{"index": 0, "delta": {"content": "finished"}, "finish_reason": None}]},
                {"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
                {"choices": [], "usage": {"prompt_tokens": 8, "completion_tokens": 2}},
                "[DONE]",
            ]
            self.send_sse(events, slow_after=1)
            return
        reply = f"Mock reply: {user_text[:60]}"
        events = [
            {"choices": [{"index": 0, "delta": {"role": "assistant", "content": reply[:12]}, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {"content": reply[12:]}, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
            {"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 5}},
            "[DONE]",
        ]
        self.send_sse(events)


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 0
    server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    server.daemon_threads = True
    print(f"PORT={server.server_address[1]}", flush=True)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        while True:
            time.sleep(1)
    except KeyboardInterrupt:
        server.shutdown()


if __name__ == "__main__":
    main()
