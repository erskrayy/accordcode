#!/usr/bin/env python3
"""Regression: real engine, existing preference files and actual desktop web UI."""
import json
import os
from pathlib import Path
import queue
import socket
import subprocess
import tempfile
import threading
import urllib.error
import urllib.request
from test_web import ROOT, BIN, CHROME, api

TOKEN = "preferences-recovery-fixture-token"
LEGACY = b'{"theme":"oled","font_size":17,"notification_volume":42,"future_setting":"preserve in backup","code_font_size":99,"send_enter":false}'

def check(base, prefs, raw, expected, recovered):
    prefs.write_bytes(raw)
    result = api(base, TOKEN, "GET", "/desktop/preferences")
    assert result["preferences_recovered"] is recovered, result
    assert all(result["preferences"][key] == value for key, value in expected.items()), result
    assert prefs.read_bytes() == raw, "GET changed the original file"
    return result["preferences"]

def main():
    with tempfile.TemporaryDirectory(prefix="accord-prefs-") as directory:
        root = Path(directory)
        storage, work = root / "storage", root / "work"
        storage.mkdir(mode=0o700)
        work.mkdir(mode=0o700)
        prefs = storage / "desktop-preferences.json"
        original = storage / "connections.json"
        original.write_text('{"version":1,"connections":[],"pending_cleanup":[]}')
        original.chmod(0o600)
        connections = original.read_bytes()
        proc = subprocess.Popen([BIN,"serve","--storage",str(storage),"--cwd",str(work),"--port","0","--token",TOKEN],
                                env={**os.environ,"HOME":str(root)},stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        browser = None
        try:
            lines = queue.Queue()
            def read_lines():
                for line in proc.stdout:
                    if line.startswith("ACCORDCODE_SERVER_URL="):
                        lines.put(line.strip().split("=",1)[1])
            threading.Thread(target=read_lines,daemon=True).start()
            base = lines.get(timeout=20)
            initial = api(base,TOKEN,"GET","/desktop/preferences")
            assert initial["preferences"]["theme"] == "dark"
            assert not prefs.exists()
            check(base,prefs,b'{"theme":"oled","notification_volume":45}',{"theme":"oled","notification_volume":45},False)
            recovered = check(base,prefs,LEGACY,{"theme":"oled","font_size":17,"notification_volume":42,"code_font_size":13,"send_enter":False},True)
            for invalid in ({"theme":"bad"}, {"font_size":2}, {"unknown":True}, {"notification_volume":999}, []):
                try:
                    api(base,TOKEN,"PUT","/desktop/preferences",invalid)
                    raise AssertionError("Invalid PUT accepted")
                except urllib.error.HTTPError as error:
                    assert error.code == 400
                assert prefs.read_bytes() == LEGACY
            assert not list(storage.glob("desktop-preferences-recovery-*.json"))
            check(base,prefs,b'{"theme":',{"theme":"dark","font_size":14},True)
            check(base,prefs,b'[]',{"theme":"dark"},True)
            check(base,prefs,LEGACY,{"theme":"oled","font_size":17},True)
            if CHROME and os.getenv("ACCORDCODE_PREFERENCES_BROWSER") == "1":
                with socket.socket() as sock:
                    sock.bind(("127.0.0.1",0)); port=sock.getsockname()[1]
                browser=subprocess.Popen([CHROME,"--headless","--no-sandbox","--disable-gpu","--disable-dev-shm-usage",f"--user-data-dir={root/'chrome'}",f"--remote-debugging-port={port}","about:blank"],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
                subprocess.run(["node",str(ROOT/"tests/platform/preferences_recovery_cdp.mjs"),base,TOKEN,str(port),str(work)],check=True,timeout=60)
                assert api(base,TOKEN,"GET","/desktop/preferences")["preferences"]["theme"]=="glass"
            else:
                recovered["theme"]="glass"
                saved=api(base,TOKEN,"PUT","/desktop/preferences",recovered)
                assert saved["preferences"]["theme"]=="glass"
            backups=list(storage.glob("desktop-preferences-recovery-*.json"))
            assert len(backups)==1 and backups[0].read_bytes()==LEGACY
            assert backups[0].stat().st_mode & 0o077 == 0
            assert api(base,TOKEN,"GET","/desktop/preferences")["preferences_recovered"] is False
            assert original.read_bytes()==connections
            print("PASS: missing, valid, legacy, invalid fields, malformed JSON, strict PUT, exact private backup, connections intact")
        finally:
            for process in (browser,proc):
                if process:
                    process.terminate()
                    try: process.wait(timeout=5)
                    except subprocess.TimeoutExpired: process.kill(); process.wait()
if __name__=="__main__":
    main()
