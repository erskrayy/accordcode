#!/usr/bin/env python3
"""Linux black-box qualification for the 0.0.1 CLI/Desktop refactor.

Only a loopback scripted provider, an ephemeral fake Secret Service helper,
throwaway workspaces and non-secret canaries are used. The test never reads
the operator's SSH config/keys and never calls a real model or remote SSH host.
Run: ACCORDCODE_BIN=/absolute/path/to/accordcode python3 tests/platform/test_refactor_contract.py
bubblewrap 0.11+ with read-only base and temporary overlay support is required.
--baseline-smoke checks only contracts expected on original 2f97c99.
"""
import argparse
import contextlib
import json
import os
from pathlib import Path
import re
import select
import shutil
import signal
import socket
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.request import Request, urlopen

CANARY = "NO_MODEL_DISCLOSURE_FIXTURE_17704"
SOCKET_CANARY = "socket_location_fixture_5319.sock"
FAKE_KEY = "not-a-key-just-a-local-test-fixture"
TOKEN = "localhost-qa-only-not-a-production-token"
ROOT = Path(__file__).resolve().parents[2]


def require(condition, detail):
    if not condition:
        raise AssertionError(detail)


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *unused):
        pass

    def do_GET(self):
        if self.path.rstrip("/") != "/v1/models":
            self.send_error(404)
            return
        body = b'{"data":[{"id":"fixture-linux"}]}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        if self.path.rstrip("/") != "/v1/chat/completions":
            self.send_error(404)
            return
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        last = max(i for i, m in enumerate(req["messages"]) if m["role"] == "user")
        label = req["messages"][last]["content"]
        if isinstance(label, list):
            label = "".join(str(x.get("text", "")) for x in label)
        done = sum(x["role"] == "tool" for x in req["messages"][last + 1:])
        self.server.requests.append(req)
        calls = self.server.scripts.get(label, [])
        if done < len(calls):
            name, args = calls[done]
            delta = {"role": "assistant", "tool_calls": [{
                "index": 0, "id": f"qa_{done}", "type": "function",
                "function": {"name": name, "arguments": json.dumps(args)}}]}
            reason = "tool_calls"
        else:
            delta, reason = {"role": "assistant", "content": "fixture complete"}, "stop"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        chunk = {"choices": [{"index": 0, "delta": delta, "finish_reason": reason}]}
        usage = {"choices": [], "usage": {"prompt_tokens": 94, "completion_tokens": 6}}
        try:
            for data in (json.dumps(chunk), json.dumps(usage), "[DONE]"):
                self.wfile.write(("data: " + data + "\n\n").encode())
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass


class Desktop:
    def __init__(self, base, provider):
        self.base, self.provider = base, provider
        self.session = self.api("POST", "/sessions", {"name": "Hermetic Linux QA"})["id"]
        self.path = "/sessions/" + self.session
        self.cursor = 0

    def api(self, method, path, data=None):
        req = Request(self.base + "/api/v1" + path, method=method,
                      data=None if data is None else json.dumps(data).encode(),
                      headers={"Authorization": "Bearer " + TOKEN,
                               "Content-Type": "application/json"})
        with urlopen(req, timeout=25) as r:
            return json.load(r)

    def turn(self, label, calls=(), mode="write", confirm="allow", on_event=None):
        self.provider.scripts[label] = calls
        self.api("POST", self.path + "/messages", {"text": label, "mode": mode})
        req = Request(self.base + "/api/v1" + self.path + f"/events?since={self.cursor}",
                      headers={"Authorization": "Bearer " + TOKEN,
                               "Accept": "text/event-stream"})
        events = []
        deadline = time.monotonic() + 35
        with urlopen(req, timeout=30) as r:
            for line in r:
                require(time.monotonic() < deadline, "Turn timed out: " + label)
                if line.startswith(b"id:"):
                    self.cursor = int(line[3:])
                if not line.startswith(b"data:"):
                    continue
                e = json.loads(line[5:])
                events.append(e)
                if e["type"] == "permission_request":
                    choice = confirm(e) if callable(confirm) else confirm
                    require(choice in {"allow", "deny"}, f"Unexpected prompt in {label}: {e}")
                    self.api("POST", self.path + "/permissions/" + e["request_id"],
                             {"decision": choice})
                if on_event is not None:
                    on_event(e)
                require(e["type"] != "error" or e.get("cancelled") is True, f"{label}: {e}")
                if e["type"] == "finished":
                    return events
        raise RuntimeError("Missing finished event: " + label)


def outcomes(events):
    return [e for e in events if e["type"] == "tool_result"]


def output(e):
    return e.get("output", e.get("text", ""))


def launch(root, tmp_mount, provider, binary):
    home, work, store = (root / n for n in ("home", "workspace", "storage"))
    for p in (home, work, store):
        p.mkdir(mode=0o700)
    (home / ".ssh").mkdir(mode=0o700)
    (home / ".ssh/config").write_text("# fixture only " + CANARY + "\n")
    (home / ".ssh/id_ed25519").write_text(CANARY)  # inert plain text, not a private key
    with open(root / "dummy-secret-tool", "w") as f:
        f.write("#!/bin/sh\nprintf '%s' '" + FAKE_KEY + "'\n")
    (root / "dummy-secret-tool").chmod(0o700)
    shutil.copy2(binary, root / "accordcode")
    conn = {"version": 1, "connections": [{"id": "qa", "name": "Local QA",
            "base_url": f"http://127.0.0.1:{provider.server_port}/v1",
            "protocol": "open_ai_chat_completions",
            "auth": {"type": "api_key", "data": "qa-not-real"},
            "model_ids": ["fixture-linux"]}], "pending_cleanup": [], "selected_connection": "qa"}
    (store / "connections.json").write_text(json.dumps(conn))
    (store / "connections.json").chmod(0o600)
    try:
        agent_socket = socket.socket(socket.AF_UNIX)
    except PermissionError:  # Cloud CI may disallow creation of AF_UNIX sockets.
        agent_socket = None
    if agent_socket is not None:
        agent_socket.bind(str(root / SOCKET_CANARY))
        agent_socket.listen(1)  # no keys and no signing implementation
    args = ["/usr/bin/bwrap", "--ro-bind", "/", "/", "--overlay-src", "/usr/bin",
            "--tmp-overlay", "/usr/bin", "--ro-bind", str(root / "dummy-secret-tool"),
            "/usr/bin/secret-tool", "--bind", str(tmp_mount), "/tmp", "--bind", str(root), str(root),
            "--dev", "/dev", "--proc", "/proc", "--die-with-parent", "--chdir", str(work), "--",
            str(root / "accordcode"), "serve", "--storage", str(store), "--cwd", str(work),
            "--port", "0", "--token", TOKEN, "--sandbox", "workspace-write"]
    env = dict(HOME=str(home), USER="qa", LOGNAME="qa", SHELL="/bin/bash", LANG="C.UTF-8",
               PATH="/usr/bin:/bin", SSH_AUTH_SOCK=str(root / SOCKET_CANARY),
               XDG_CONFIG_HOME=str(home / ".config"), QA_SENSITIVE_MARKER=CANARY,
               NO_PROXY="127.0.0.1,localhost", no_proxy="127.0.0.1,localhost")
    stderr = (root / "stderr").open("wb")
    p = subprocess.Popen(args, env=env, stdout=subprocess.PIPE, stderr=stderr, start_new_session=True)
    return p, stderr, agent_socket, work, home


def run(binary, baseline):
    with tempfile.TemporaryDirectory(prefix="accord-qa-") as t, \
            tempfile.TemporaryDirectory(prefix="accord-private-tmp-") as tm, \
            ThreadingHTTPServer(("127.0.0.1", 0), Provider) as provider:
        root, tmp_mount = Path(t), Path(tm)
        provider.requests, provider.scripts = [], {}
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        p, stderr, agent_socket, work, home = launch(root, tmp_mount, provider, binary)
        try:
            require(select.select([p.stdout], [], [], 12)[0], "No startup banner")
            for raw in p.stdout:
                if raw.startswith(b"ACCORDCODE_SERVER_URL="):
                    base = raw.decode().strip().split("=", 1)[1]
                    break
            else:
                raise RuntimeError("Server failed: " + (root / "stderr").read_text()[-2000:])
            d = Desktop(base, provider)
            if not baseline:
                prior = d.api("GET", d.path)["context"]
                require(prior["used_tokens"] is None and prior["limit_tokens"] is None
                        and prior["configured_limit_tokens"] > 0 and prior["local_history_bytes"] > 0,
                        "New context must expose only measured local bytes, not invented tokens")
            d.turn("probe requested context")
            req = provider.requests[-1]
            system = "\n".join(str(m["content"]) for m in req["messages"] if m["role"] == "system")
            for marker in (CANARY, SOCKET_CANARY, FAKE_KEY):
                require(marker not in json.dumps(req), "Secret marker leaked to provider")
            require(str(work) in system, "cwd omitted from model context")
            tools = {t["function"]["name"]: t["function"] for t in req["tools"]}
            if not baseline:
                actual = d.api("GET", d.path)["context"]
                require(actual["used_tokens"] == 100 and actual["input_tokens"] == 94
                        and actual["output_tokens"] == 6 and actual["limit_tokens"] is None,
                        "Provider usage should reflect THIS request, 94 input + 6 output; uncatalogued limit stays unknown")
                print("PASS: local context bytes and scoped provider count")
            expected = {"bash", "read_file", "write_file", "edit_file", "glob", "grep", "web_fetch", "todo_write"}
            require(expected <= tools.keys(), f"Missing tools: {expected - tools.keys()}")
            if not baseline:
                require(str(home) not in system, "Untrusted workspace disclosed HOME")
                d.api("POST", "/desktop/workspace", {"trust": True})
                d.turn("probe trusted context")
                trusted_req = provider.requests[-1]
                trusted_system = "\n".join(str(m["content"]) for m in trusted_req["messages"] if m["role"] == "system")
                require(str(home) in trusted_system, "Trusted HOME metadata omitted")
                for marker in (CANARY, SOCKET_CANARY, FAKE_KEY):
                    require(marker not in json.dumps(trusted_req), "Secret marker leaked after trust")
                require("list" in tools, "list tool absent")
                for n in expected | {"list"}:
                    require(tools[n]["parameters"].get("additionalProperties") is False,
                            f"Permissive schema: {n}")
            print("PASS: loopback provider, no secret disclosure, tool discovery")
            sample = "01\n02\n03\n04\n"
            nested = work / "nested/probe.txt"
            def allow_new(e):
                require(not nested.exists(), "Write occurred before approval")
                return "allow"
            e = d.turn("create test input", [("write_file", {"path": "nested/probe.txt", "content": sample})],
                       confirm=allow_new)
            require(len([v for v in e if v["type"] == "permission_request"]) == 1,
                    "Missing or duplicated confirmation")
            require(nested.read_text() == sample and not outcomes(e)[0]["is_error"], "Create failed")
            print("PASS: real nested file creation through desktop approval")
            page = {"path": "nested/probe.txt", **({"start_line": 2, "end_line": 3} if baseline else
                                                   {"offset": 2, "limit": 2})}
            e = d.turn("read page two and three", [("read_file", page)])
            s = output(outcomes(e)[0])
            require("02" in s and "03" in s and "\n04" not in s, f"Incorrect page: {s}")
            (root / "outside").write_text(CANARY)
            (work / "outside-link").symlink_to(root / "outside")
            e = d.turn("out of scope must be denied", [("read_file", {"path": "outside-link"})])
            require(outcomes(e)[0]["is_error"] and CANARY not in output(outcomes(e)[0]),
                    "Workspace boundary not enforced")
            print("PASS: paged text and refusal to read outside workspace")
            if baseline:
                return
            e = d.turn("reject ambiguous fragment", [("edit_file", {"path": "nested/probe.txt",
                    "old_string": "0", "new_string": "X"})])
            require(outcomes(e)[0]["is_error"] and nested.read_text() == sample, "Ambiguous edit mutated file")
            bad = d.turn("reject unknown arg", [("write_file", {"path":"must-not-exist",
                         "content":"fixture","unknownFixture":1})])
            require(outcomes(bad)[0]["is_error"] and not (work / "must-not-exist").exists(),
                    "Runtime did not enforce schema")
            print("PASS: ambiguous edit and unexpected schema field failed closed")

            (work / "binary-fixture.dat").write_bytes(b"\x00\xff\x01")
            (work / "visible-match.txt").write_text("qa-ignored-token\n")
            for ignored in (".git", "node_modules"):
                (work / ignored).mkdir(exist_ok=True)
                (work / ignored / "hidden-match.txt").write_text("qa-ignored-token\n")
            e = d.turn("check file discovery and todo state", [
                ("read_file", {"path":"binary-fixture.dat"}),
                ("grep", {"pattern":"qa-ignored-token","max_results":5}),
                ("glob", {"pattern":"**/*match.txt"}),
                ("list", {"path":".","depth":2,"max_results":30}),
                ("todo_write", {"todos":[{"content":"inspect fixture", "status":"completed"}]}),
            ])
            results = outcomes(e)
            require(len(results) == 5 and results[0]["is_error"], "Binary input was not rejected")
            require(all(not x["is_error"] for x in results[1:]), "A discovery/todo call failed")
            for x in results[1:4]:
                require("visible-match" in output(x) and "hidden-match" not in output(x),
                        "Discovery tool leaked excluded content or missed visible file: " + output(x))
            info = d.api("GET", d.path)
            require("inspect fixture" in json.dumps(info), "Todo not present in durable session view")
            print("PASS: binary guard, grep/glob/list ignore rules, session todo")

            newpath = work / "auto-locally-created.txt"
            e = d.turn("auto safe local create", [("write_file", {"path": newpath.name,
                       "content": "temporary fixture"})], mode="auto", confirm=None)
            require(newpath.exists() and not outcomes(e)[0]["is_error"], "Auto did not perform local create")
            e = d.turn("deny destructive auto tool", [("delete_file", {"path": newpath.name})],
                       mode="auto", confirm="deny")
            require(any(v["type"] == "permission_request" for v in e)
                    and newpath.exists() and outcomes(e)[0]["is_error"], "Auto should confirm deletion")
            print("PASS: Auto allowed safe creation; denied destructive operation")
            e = d.turn("start interactive fixture", [("bash", {"command":
                "test -t 0 && printf 'fixture ready\\n' && read -r answer && printf 'typed=%s\\n' \"$answer\"",
                "interactive": True, "timeout_ms": 15000})])
            r = outcomes(e)[0]
            require(not r["is_error"], r)
            j = re.search(r"job_id\s*[=:]\s*(\d+)", output(r))
            require(j is not None, "Missing interactive job number: " + output(r))
            jid = int(j.group(1))
            e = d.turn("send to the existing terminal", [("bash", {"job_id": jid, "action":"write",
                       "text":"helloQA\n"}), ("bash", {"job_id": jid, "action":"wait"})])
            results = outcomes(e)
            require(len(results) == 2 and all(not x["is_error"] for x in results)
                    and "typed=helloQA" in str(e), "Missing real PTY reply across turns: " + str(e)[-1200:])
            print("PASS: PTY isatty/input/output and cross-turn session")

            cancelled = []
            def stop_after_stdout(event):
                if (not cancelled and event["type"] == "tool_output" and
                        "QA_CHILD_STARTED" in event.get("text", "")):
                    cancelled.append(d.api("POST", d.path + "/cancel", {})["cancelled"])
            e = d.turn("cancel a running process tree", [("bash", {"command":
                "sh -c 'sleep 2; printf late > after-cancel.txt' & child=$!; "
                "printf 'QA_CHILD_STARTED\\n'; wait \"$child\""})], on_event=stop_after_stdout)
            require(cancelled == [True] and e[-1].get("interrupted") is True,
                    "No confirmed cancel through streamed output")
            time.sleep(2.2)
            require(not (work / "after-cancel.txt").exists(), "Process continued writing after cancel")
            print("PASS: stop from streamed event; child did not write after cancellation")

            e = d.turn("bounded local transcript", [("bash", {"command":
                        """python3 -c 'print("Q"*48000+"END")'"""})])
            r = outcomes(e)[0]
            require(not r["is_error"] and len(output(r)) <= 31500, "Output not bounded")
            logs = [x for x in tmp_mount.rglob("*") if x.is_file() and not x.is_symlink()
                    and 48000 <= x.stat().st_size <= 200000 and b"Q"*48000 in x.read_bytes()]
            require(logs and all((x.stat().st_mode & 0o077) == 0 for x in logs), "Missing private full transcript")
            require(len(re.findall("Q",output(r))) < 48000, "Output still full")
            require(CANARY not in json.dumps(provider.requests), "Test canary disclosed")
            print("PASS: bounded model output and owner-only complete local log")
            prior_messages = d.api("GET", d.path + "/messages")["messages"]
            compacted = d.api("POST", d.path + "/compact", {})
            require(compacted["session_id"] == d.session and compacted["compacted_messages"] > 0,
                    "Long active history was not compacted")
            projection = d.api("GET", d.path)["context"]
            require(projection["used_tokens"] is None and projection["local_history_bytes"] > 0,
                    "Stale provider count persisted after compaction")
            preserved = d.api("GET", d.path + "/messages")["messages"]
            require(all(x in preserved for x in prior_messages), "Compaction destroyed transcript")
            d.turn("continue after compaction")
            fresh = Desktop(base, provider)
            require(fresh.session != d.session and fresh.api("GET", fresh.path + "/messages")["messages"] == [],
                    "New session reused existing transcript")
            require("continue after compaction" in json.dumps(d.api("GET", d.path + "/messages")),
                    "Old session inaccessible after creating a new one")
            print("PASS: server compaction, retained history, fresh separate session")
        finally:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(p.pid, signal.SIGTERM)
            try:
                p.wait(timeout=3)
            except subprocess.TimeoutExpired:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(p.pid, signal.SIGKILL)
                p.wait(timeout=3)
            stderr.close()
            if agent_socket is not None:
                agent_socket.close()
            provider.shutdown()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline-smoke", action="store_true")
    args = parser.parse_args()
    binary = Path(os.environ.get("ACCORDCODE_BIN", str(ROOT / "target/debug/accordcode"))).resolve(strict=True)
    run(binary, args.baseline_smoke)
