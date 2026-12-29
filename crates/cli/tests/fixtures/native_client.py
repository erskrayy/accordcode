#!/usr/bin/env python3
"""Standalone mock client. No client installations, account files or sockets."""
import json
import os
from pathlib import Path
import sys
import time

client = Path(sys.argv[0]).name
case = Path("case").read_text()
secret = "sk-fixture-must-stay-private"
uuid = "dc064f5e-55aa-4070-be6e-3dda2daa9015"
prompt = "fixture private prompt\nsecond line"
assert "fixture" not in " ".join(sys.argv[1:])
assert not any(secret in value for value in os.environ.values())
assert os.getenv("HOME") == str(Path.cwd().parent / "home")
assert Path.cwd().name == "project"
print(secret, file=sys.stderr, flush=True)
with open("starts", "a") as launches:
    launches.write(client + "\n")


def read():
    return json.loads(input())


def send(**event):
    print(json.dumps(event), flush=True)


def rpc(**event):
    send(jsonrpc="2.0", **event)


def wait_for_control():
    if case in ("cancel", "eof", "timeout", "stale"):
        frame = read()
        expected = {"codex": "turn/interrupt", "opencode": "session/cancel"}
        if client == "claude":
            assert frame["request"]["subtype"] == "interrupt"
        else:
            assert frame["method"] == expected[client]
        Path("interrupted").touch()
        sys.exit(0)
    return read()


if case == "oversized":
    print("a" * (4 * 1024 * 1024 + 2), flush=True)
    sys.exit(1)
if case == "invalid":
    print("malformed " + secret, flush=True)
    sys.exit(1)
if case == "hang":
    Path("pid").write_text(str(os.getpid()))
    time.sleep(60)
    sys.exit(1)

allow = case == "allow"
if client == "codex":
    assert sys.argv[1:] == ["app-server", "--listen", "stdio://"]
    init = read()
    assert init["method"] == "initialize" and init["params"]["clientInfo"]["name"] == "accordcode"
    send(id=1, result={"userAgent": secret})
    assert read()["method"] == "initialized"
    opening = read()
    if case == "resume":
        assert opening["method"] == "thread/resume"
        assert opening["params"]["threadId"] == "thr_1"
    else:
        assert opening["method"] == "thread/start"
    assert opening["params"]["cwd"] == os.getcwd()
    send(id=2, result={"thread": {"id": "thr_1"}, "model": "mock-codex"})
    assert read()["params"]["input"][0]["text"] == prompt
    send(id=3, result={"turn": {"id": "turn_1"}})
    base = {"threadId": "thr_1", "turnId": "turn_1", "itemId": "item_1"}
    send(method="error", params=dict(base, willRetry=True, error={"message": secret}))
    for text in ["hello ", "sk-fixt", "ure-must-stay-private\n", "world"]:
        send(method="item/agentMessage/delta", params=dict(base, delta=text))
    if case == "disconnect":
        sys.exit(0)
    send(method="item/started", params=dict(base, item={"id": "item_1", "type": "commandExecution"}))
    send(id=40, method="item/commandExecution/requestApproval", params=dict(base, command="git status", reason=secret))
    response = wait_for_control()
    assert response == {"id": 40, "result": {"decision": "accept" if allow else "decline"}}
    send(method="thread/tokenUsage/updated", params=dict(base, tokenUsage={"total": {"totalTokens": 19, "inputTokens": 12}}))
    send(method="turn/completed", params=dict(base, turn={"id": "turn_1", "status": "completed"}))
elif client == "claude":
    flags = sys.argv[1:]
    assert flags[:5] == ["-p", "--input-format", "stream-json", "--output-format", "stream-json"]
    assert flags[5:9] == ["--verbose", "--include-partial-messages", "--permission-prompt-tool", "stdio"]
    assert flags[9:] == (["--resume=" + uuid] if case == "resume" else [])
    assert read()["request"]["subtype"] == "initialize"
    send(type="control_response", response={"subtype": "success", "request_id": "init", "response": {"account": secret}})
    assert read()["message"]["content"] == prompt
    send(type="system", subtype="init", session_id=uuid, model="mock-claude", apiKeySource=secret)
    send(type="stream_event", event={"type": "content_block_delta", "delta": {"type": "text_delta", "text": "hello world"}})
    send(type="assistant", message={"content": [{"type": "text", "text": "hello world"},
        {"type": "tool_use", "id": "t", "name": "Bash", "input": {"private": secret}}]})
    send(type="control_request", request_id="approve1", request={"subtype": "can_use_tool",
         "tool_name": "Bash", "input": {"command": "git status"}, "tool_use_id": "t"})
    response = wait_for_control()["response"]
    assert response["request_id"] == "approve1"
    assert response["response"]["behavior"] == ("allow" if allow else "deny")
    if allow:
        assert response["response"]["updatedInput"] == {"command": "git status"}
    send(type="result", subtype="success", is_error=False, usage={"input_tokens": 12}, total_cost_usd=0.5)
elif client == "opencode":
    assert sys.argv[1:] == ["acp"]
    assert read()["method"] == "initialize"
    rpc(id=1, result={"protocolVersion": 1, "agentCapabilities": {"loadSession": True}})
    opening = read()
    if case == "resume":
        assert opening["method"] == "session/load" and opening["params"]["sessionId"] == "ses_test"
        rpc(method="session/update", params={"sessionId": "ses_test", "update": {
            "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "history"}}})
    else:
        assert opening["method"] == "session/new"
    rpc(id=2, result={"sessionId": "ses_test"})
    assert read()["params"]["prompt"][0]["text"] == prompt
    rpc(method="session/update", params={"sessionId": "ses_test", "update": {
        "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hello world"}}})
    tool = {"kind": "execute", "toolCallId": "call_1", "title": secret, "rawInput": {"command": "git status"}}
    rpc(method="session/update", params={"sessionId": "ses_test", "update": dict(tool, sessionUpdate="tool_call")})
    rpc(method="session/request_permission", id=7, params={"sessionId": "ses_test", "toolCall": tool,
        "options": [{"kind": "allow_once", "optionId": "once"}, {"kind": "reject_once", "optionId": "reject"}]})
    assert wait_for_control()["result"]["outcome"] == {"outcome": "selected", "optionId": "once" if allow else "reject"}
    rpc(id=4, result={"stopReason": "end_turn", "usage": {"inputTokens": 12, "outputTokens": 7}})
else:
    raise AssertionError("unexpected executable")
