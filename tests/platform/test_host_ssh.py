#!/usr/bin/env python3
"""Owner approved SSH heredoc and permission tests using only ephemeral loopback SSH.

Uses the rootless OpenSSH and mount namespace fixtures from test_linux_real_ssh;
never reads the user's SSH config, uses no real provider or remote host.
"""
import os
import tempfile
import threading
from pathlib import Path
from http.server import ThreadingHTTPServer

from test_refactor_contract import Provider, outcomes, output, require
from test_linux_real_ssh import fixture_ssh, desktop_server, check_result, ROOT


def main():
    binary = Path(os.environ.get("ACCORDCODE_BIN", ROOT / "target/debug/accordcode")).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="accord-host-ssh-") as temp, tempfile.TemporaryDirectory(prefix="accord-host-ssh-tmp-") as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Provider) as provider:
        root = Path(temp)
        work, home = root / "workspace", root / "home"
        work.mkdir(mode=0o700)
        home.mkdir(mode=0o700)
        provider.requests, provider.scripts = [], {}
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        try:
            with fixture_ssh(root, work, False) as (alias, socket_path, log, agent_ok):
                with desktop_server(root, Path(tmp), work, provider, binary, Path("/bin/bash"), socket_path, False, fixture_system_config=True) as desktop:
                    e = desktop.turn("list literal aliases", [("ssh_remote", {"action": "list_aliases"})])
                    check_result(e, alias)
                    request = {"action":"run", "host": alias, "command": "set -eu\nf=$(mktemp)\ntrap 'rm -f \"$f\"' EXIT\ncat > \"$f\" <<'ACCORD_EOF'\nfirst line\nsecond line\nACCORD_EOF\ncat \"$f\""}
                    def approve(event):
                        require(event.get("one_time") is True, "Host approval must be one-time")
                        require(request["command"] in event["description"], "Approval did not include exact multiline command")
                        return "allow"
                    e = desktop.turn("approved multiline command", [("ssh_remote", request)], confirm=approve)
                    check_result(e, "first line\nsecond line")
                    e = desktop.turn("deny repeat", [("ssh_remote", request)], confirm="deny")
                    require(len([v for v in e if v["type"] == "permission_request"]) == 1, "Repeat command reused approval")
                    require(outcomes(e)[0]["is_error"], "Denied command ran")
                    known = home / ".ssh/known_hosts"
                    pinned = known.read_bytes()
                    wrong = (root / "client-key.pub").read_text().split()
                    known.write_text(f"{alias} {wrong[0]} {wrong[1]}\n")
                    try:
                        e = desktop.turn("strict host key", [("ssh_remote", request)], confirm=approve)
                        require(outcomes(e)[0]["is_error"], "Wrong host key accepted")
                        require("first line\nsecond line" not in output(outcomes(e)[0]), "Command ran with wrong host key")
                    finally:
                        known.write_bytes(pinned)
                log.seek(0)
                require("Accepted publickey" in log.read(), "Fixture key authentication not confirmed")
            print("PASS: real loopback SSH multiline, exact per-command review, denial, strict host key")
        finally:
            provider.shutdown()


if __name__ == "__main__":
    main()
