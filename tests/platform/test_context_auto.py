#!/usr/bin/env python3
"""Context/compaction + Desktop Auto selection smoke test without an OS keyring.

Use a loopback-unreachable fixture provider, forcing deterministic compaction.
Run with --browser and Python playwright + system Chromium for UI checks.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
BIN = os.environ.get("ACCORDCODE_BIN", str(ROOT / "target/debug/accordcode"))
TOKEN = "fixture-context-token-00000000000000"


def check(base, method, path, body=None, token=TOKEN):
    req = urllib.request.Request(
        base + "/api/v1" + path,
        data=None if body is None else json.dumps(body).encode(),
        method=method,
        headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=15) as res:
        return json.loads(res.read())


def browser_check(base, session_id):
    from playwright.sync_api import sync_playwright
    chromium = os.environ.get("CHROME_BIN") or shutil.which("chromium")
    assert chromium, "System Chromium required for --browser"
    with sync_playwright() as p:
        browser = p.chromium.launch(executable_path=chromium, headless=True,
                                    args=["--no-sandbox", "--disable-dev-shm-usage"])
        page = browser.new_page()
        def wait(expression, timeout=10):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                if page.evaluate(expression):
                    return
                time.sleep(0.1)
            raise AssertionError(f"Timed out: {expression}\n{page.locator('body').inner_text()[:2000]}")
        page.goto(base + "/#token=" + TOKEN)
        wait("!document.querySelector('#app-shell').hidden && !!document.querySelector('.session-item.active')")
        assert page.locator("#mode-select").input_value() == "write"
        # The provider did not report usage. Show local history bytes and the
        # configured budget separately; never fabricate a token percentage.
        wait("document.querySelector('#context-percent').innerText==='—'")
        page.locator("#context-open").click()
        wait("document.querySelector('#context-panel').innerText.includes('Local history bytes') && document.querySelector('#context-panel').innerText.includes('Configured context limit')")
        assert "%" not in page.locator("#context-percent").inner_text()
        assert page.locator("#context-panel .context-gauge").count()==0
        page.locator("#context-open").click()
        page.locator("#mode-select").select_option("auto")
        assert page.locator("#mode-select").input_value() == "auto"
        page.locator("#prompt-input").fill("/compact")
        page.locator("#composer").evaluate("(el) => el.requestSubmit()")
        wait("document.querySelector('#feedback').innerText.includes('Compacted messages')")
        assert page.locator("#mode-select").input_value() == "auto"
        assert "first decision" in page.locator("#messages").inner_text()
        # /new creates a separate session and does not carry Auto to it.
        page.locator("#prompt-input").fill("/new")
        page.locator("#composer").evaluate("(el) => el.requestSubmit()")
        wait(f"document.querySelector('.session-item.active')?.dataset.id !== {json.dumps(session_id)} && !!document.querySelector('.session-item.active')")
        assert page.locator("#mode-select").input_value() == "write"
        page.locator(f".session-item[data-id='{session_id}']").click()
        wait(f"document.querySelector('.session-item.active')?.dataset.id === {json.dumps(session_id)}")
        assert page.locator("#mode-select").input_value() == "auto"
        page.reload()
        wait("!document.querySelector('#app-shell').hidden && !!document.querySelector('.session-item.active')")
        assert page.locator("#mode-select").input_value() == "write"
        browser.close()
    print("Browser: measured local context, /compact, /new, Auto opt-in per session and reset on reload passed")


def main():
    with tempfile.TemporaryDirectory(prefix="accordcode-context-") as temp:
        root = Path(temp)
        storage = root / "storage"
        work = root / "work"
        storage.mkdir(mode=0o700)
        work.mkdir(mode=0o700)
        config = storage / "config.json"
        config.write_text(json.dumps({"context_window": 64000}))
        config.chmod(0o600)
        connections = {
            "version": 1,
            "connections": [{
                "id": "fixture",
                "name": "Mock context",
                "base_url": "http://127.0.0.1:1/v1",
                "protocol": "open_ai_chat_completions",
                "auth": {"type": "api_key", "data": "dummy-context"},
                "model_ids": ["fixture-model"],
            }],
            "selected_connection": "fixture",
            "pending_cleanup": [],
        }
        conn_file = storage / "connections.json"
        conn_file.write_text(json.dumps(connections))
        conn_file.chmod(0o600)
        proc = subprocess.Popen(
            [BIN, "serve", "--storage", str(storage), "--cwd", str(work),
             "--port", "0", "--token", TOKEN],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        try:
            for line in proc.stdout:
                if line.startswith("ACCORDCODE_SERVER_URL="):
                    base = line.strip().split("=", 1)[1]
                    break
            else:
                raise AssertionError(proc.stderr.read())
            created = check(base, "POST", "/sessions", {})
            sid = created["id"]
            path = f"/sessions/{sid}"
            detail = check(base, "GET", path)
            context = detail["context"]
            assert context["used_tokens"] is None and context["input_tokens"] is None and context["output_tokens"] is None, context
            assert context["local_history_bytes"] == len(b"[]"), context
            assert context["limit_tokens"] is None and context["configured_limit_tokens"] == 64_000, context
            # Append fixture-only messages in the actual persisted SessionEvent format.
            log = storage / "sessions" / f"{sid}.jsonl"
            with log.open("a") as out:
                for turn in range(1, 7):
                    prompt = ("first decision" if turn == 1 else f"turn {turn}") + " x" * 1800
                    out.write(json.dumps({"type": "user_message", "data": {
                        "turn": turn, "text": prompt, "timestamp": turn}}) + "\n")
                    out.write(json.dumps({"type": "assistant_message", "data": {
                        "turn": turn, "reasoning": None, "interrupted": False,
                        "message": {"role": "assistant", "content": [{
                            "type": "text", "data": {"text": f"reply {turn}"}}]}}}) + "\n")
            before = check(base, "GET", path)
            result = check(base, "POST", path + "/compact", {})
            after = check(base, "GET", path)
            assert result["compacted_messages"] > 0, result
            assert after["context"]["used_tokens"] is None and before["context"]["used_tokens"] is None
            assert after["context"]["local_history_bytes"] < before["context"]["local_history_bytes"], after["context"]
            assert sum(m["role"] == "user" for m in after["messages"]) == 6
            assert any("first decision" in m.get("content", "") for m in after["messages"])
            assert not after["compacting"]
            assert any(json.loads(line)["type"] == "compaction" for line in log.read_text().splitlines())
            try:
                check(base, "POST", path + "/compact", {}, token="bad")
                raise AssertionError("Unauthenticated compaction accepted")
            except urllib.error.HTTPError as exc:
                assert exc.code == 401, exc
            print("API: measured context bytes and configured limit, deterministic compaction, retained transcript, auth check passed")
            if "--browser" in sys.argv:
                browser_check(base, sid)
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


if __name__ == "__main__":
    main()
