#!/usr/bin/env python3
"""Real Chromium tests against local fake account/model catalog, never OAuth."""
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer

ROOT=Path(__file__).resolve().parents[2]
CHROME=os.getenv("CHROME_BIN")

def account(letter,label,connected=True):
    return {"id":letter*32,"name":"ChatGPT · same@example.invalid · "+letter*8,
            "auth_kind":"chatgpt_plan","signed_in":connected,"protocol":"open_ai_responses",
            "active":False,"model_ids":["shared-slug"] if connected else [],
            "models":[{"id":"shared-slug","display_name":label}] if connected else []}

class Handler(SimpleHTTPRequestHandler):
    def __init__(self,*args,**kwargs):
        super().__init__(*args,directory=str(ROOT/"web"),**kwargs)
    def log_message(self,*_): pass
    def reply(self,result):
        self.send_response(200)
        self.send_header("Content-Type","application/json")
        self.end_headers();self.wfile.write(json.dumps(result).encode())
    def do_GET(self):
        if self.path == "/app.js":
            self.send_response(200)
            self.send_header("Content-Type","text/javascript; charset=utf-8")
            self.end_headers()
            self.wfile.write(b"\n".join((ROOT/"web"/name).read_bytes() for name in
                ("language.js","settings.js","app.js")))
            return
        if self.path=="/api/v1/devices/me": return self.reply({"role":"admin","file_access":True})
        if self.path=="/api/v1/desktop/preferences":
            return self.reply({"username":"Fixture","workspace":"/fixture","preferences":
                {"theme":"dark","language":"en","font_size":14,"default_mode":"write","reduced_motion":True}})
        if self.path=="/api/v1/desktop/workspace":
            return self.reply({"workspace":"/fixture","sandbox":"workspace-write"})
        if self.path=="/api/v1/models":
            return self.reply({"connections":[
                {"id":"api","name":"API fixture","protocol":"open_ai_chat_completions","active":True,
                 "auth_kind":"api_key","model_ids":["api-model"],"models":[{"id":"api-model"}],"user_agent":"default"},
                account("a","Model Alpha"),account("b","Model Beta",not self.server.signed_out),
                account("c","Unavailable",False)]})
        if self.path.startswith("/api/v1/sessions"): return self.reply({"sessions":[]})
        return super().do_GET()
    def do_POST(self):
        assert self.path=="/fixture/signout-beta",self.path
        self.server.signed_out=True
        self.reply({"ok":True})

def main():
    if not CHROME:
        print("SKIP: CHROME_BIN not set")
        return
    server=ThreadingHTTPServer(("127.0.0.1",0),Handler)
    server.signed_out=False
    threading.Thread(target=server.serve_forever,daemon=True).start()
    try:
        with socket.socket() as sock:
            sock.bind(("127.0.0.1",0)); port=sock.getsockname()[1]
        with tempfile.TemporaryDirectory() as name:
            browser=subprocess.Popen([CHROME,"--headless","--no-sandbox","--disable-gpu",
                "--disable-dev-shm-usage","--remote-debugging-address=127.0.0.1",
                f"--remote-debugging-port={port}",f"--user-data-dir={name}","about:blank"],
                stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            try:
                subprocess.run(["node",str(ROOT/"tests/platform/chatgpt_cdp.mjs"),
                    f"http://127.0.0.1:{server.server_port}",str(port)],check=True,timeout=60)
            finally:
                browser.terminate(); browser.wait(timeout=10)
    finally:
        server.shutdown();server.server_close()
if __name__=="__main__":
    main()
