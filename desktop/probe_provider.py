"""Loopback-only scripted provider for the Desktop and Android tool smoke test."""

import json
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tests/platform"))
from http.server import ThreadingHTTPServer

from mock_provider import Handler


class Scenario(Handler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        if getattr(self.server, "interrupt_first", False):
            self.server.interrupt_first = False
            self.send_sse(
                [
                    {
                        "choices": [
                            {
                                "index": 0,
                                "delta": {"role": "assistant", "content": "STOP_HERE"},
                                "finish_reason": None,
                            }
                        ]
                    },
                    "[DONE]",
                ],
                slow_after=1,
            )
            return
        results = [msg["content"] for msg in body["messages"] if msg["role"] == "tool"]
        print("results", results, flush=True)
        actions = [
            (
                "write_file",
                dict(
                    path="probe001.py",
                    content='import sys, secrets, time\nprint("OUT-"+secrets.token_hex(8),flush=True)\nprint("ERR-"+secrets.token_hex(8),file=sys.stderr,flush=True)\ntime.sleep(2)\n',
                ),
            ),
            ("bash", dict(command="python3 probe001.py")),
            ("delete_file", dict(path="probe001.py")),
            ("bash", dict(command="test ! -e probe001.py && echo absent")),
        ]
        n = len(results)
        if n < 4:
            calls = [
                dict(
                    index=i,
                    id="probe" + str(n + i),
                    type="function",
                    function=dict(name=name, arguments=json.dumps(args)),
                )
                for i, (name, args) in enumerate(actions[n : n + 2])
            ]
            delta = dict(tool_calls=calls)
            reason = "tool_calls"
        else:
            passed = (
                "OUT-" in results[1] and "ERR-" in results[1] and "absent" in results[3]
            )
            delta = dict(content="PROBE_PASS" if passed else "PROBE_FAIL")
            reason = "stop"
        self.send_sse(
            [
                dict(
                    choices=[
                        dict(
                            index=0,
                            delta=dict(role="assistant", **delta),
                            finish_reason=None,
                        )
                    ]
                ),
                dict(choices=[dict(index=0, delta={}, finish_reason=reason)]),
                "[DONE]",
            ]
        )


if __name__ == "__main__":
    server = ThreadingHTTPServer(("127.0.0.1", int(os.getenv("PORT", 0))), Scenario)
    print(server.server_port, flush=True)
    server.serve_forever()
