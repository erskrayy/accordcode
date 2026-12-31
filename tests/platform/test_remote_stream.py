#!/usr/bin/env python3
"""Exercise the actual remote CLI against isolated HTTP/SSE stubs, no keyring/API."""
import json
import os
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[2]
BIN = os.environ.get("ACCORDCODE_BIN", str(ROOT / "target/debug/accordcode"))


def sse(event_id, event_type, **fields):
    data = json.dumps({"type": event_type, "prompt_id": "p-test", **fields}, ensure_ascii=False)
    return f"id: {event_id}\r\nevent: {event_type}\r\ndata: {data}\r\n\r\n".encode()


def exercise(ok, interrupted):
    seen = []
    text = "Привет 🌍 中文"

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_):
            pass

        def do_POST(self):
            assert self.path == "/api/v1/sessions/test/messages"
            assert self.headers["Authorization"] == "Bearer fixture-token"
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert body["text"] == "fixture"
            payload = b'{"prompt_id":"p-test"}'
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def do_GET(self):
            parsed = urlsplit(self.path)
            assert parsed.path == "/api/v1/sessions/test/events"
            since = int(parse_qs(parsed.query)["since"][0])
            assert self.headers["Last-Event-ID"] == str(since)
            seen.append(since)
            if len(seen) == 1:
                # Drop the request before headers, which must be retried safely.
                self.close_connection = True
                return
            if len(seen) == 2:
                assert since == 0
                payload = sse(1, "text_delta", text=text) + sse(2, "text_delta", text="discard")[:-3]
            else:
                assert since == 1
                payload = (sse(1, "text_delta", text="DUPLICATE")
                           + sse(2, "text_delta", text="!\x1b")
                           + sse(4, "finished", ok=ok, interrupted=interrupted))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream; charset=utf-8")
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Connection", "close")
            self.end_headers()
            for b in payload:
                self.wfile.write(b"1\r\n" + bytes([b]) + b"\r\n")
            self.wfile.write(b"0\r\n\r\n")
            self.wfile.flush()
            self.close_connection = True

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        result = subprocess.run([BIN, "remote", f"http://127.0.0.1:{server.server_port}",
                                 "--token", "fixture-token", "prompt", "test", "fixture"],
                                capture_output=True, text=True, timeout=15)
        assert result.returncode == 0 if ok or interrupted else result.returncode != 0, result
        assert result.stdout == text + "!\n", result.stdout
        assert seen == [0, 0, 1], seen
        if not ok and not interrupted:
            assert "Remote prompt failed" in result.stderr, result.stderr
    finally:
        server.shutdown()
        worker.join(timeout=3)
        server.server_close()


def exercise_long_stream():
    seen = []

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_):
            pass

        def do_GET(self):
            seen.append(self.path)
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Connection", "close")
            self.end_headers()

            def send(payload):
                self.wfile.write(f"{len(payload):x}\r\n".encode() + payload + b"\r\n")
                self.wfile.flush()

            # The prior total request timeout forced a reconnect at 30 s,
            # despite regular server heartbeats. No artificial clock here.
            for i in range(32):
                send(b": heartbeat\n\n")
                time.sleep(1)
            send(sse(1, "finished", ok=True, interrupted=False))
            self.wfile.write(b"0\r\n\r\n")
            self.close_connection = True

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        result = subprocess.run([BIN, "remote", f"http://127.0.0.1:{server.server_port}",
                                 "--token", "fixture-token", "--no-reconnect", "watch", "test"],
                                capture_output=True, text=True, timeout=40)
        assert result.returncode == 0, result
        assert len(seen) == 1, seen
    finally:
        server.shutdown()
        worker.join(timeout=3)
        server.server_close()


if __name__ == "__main__":
    for result in [(True, False), (False, False), (False, True)]:
        exercise(*result)
    print("Remote CLI: Unicode, reconnect before headers, replay deduplication, partial frame recovery, terminal safety and exit status passed (3 scenarios).", flush=True)
    if os.environ.get("ACCORDCODE_LONG_STREAM_TEST") == "1":
        exercise_long_stream()
        print("32-second heartbeat stream completed on a single connection.")
