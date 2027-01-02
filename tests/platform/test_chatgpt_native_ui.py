#!/usr/bin/env python3
"""Real GTK owner dialog regression, mocked OAuth service and browser launch."""
import json
from pathlib import Path
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "desktop"))
from desktop import Desktop, GLib, Gtk
from test_chatgpt_native import TOKEN, FLOW, PROFILE, URL

def scenario(kind):
    calls, launched, refreshed, dialogs = [], [], [], []
    returned = threading.Event()
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass
        def respond(self, status, result):
            self.send_response(status)
            self.end_headers()
            self.wfile.write(json.dumps(result).encode())
        def do_GET(self):
            assert self.path == "/api/v1/desktop/connections"
            assert self.headers["Authorization"] == "Bearer " + TOKEN
            self.respond(200, {"connections":[]})
        def do_POST(self):
            assert self.headers["Authorization"] == "Bearer " + TOKEN
            assert self.headers["X-AccordCode-Native"] == "chatgpt-oauth"
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            action = self.path.rsplit("/", 1)[-1]
            calls.append((action,data))
            if action == "start":
                self.respond(200, {"flow_id":FLOW,"expires_in":180,"authorization_url":
                    URL + ("&code_verifier=secret" if kind=="malformed" else "")})
            elif action == "finish":
                if kind=="cancel":
                    assert returned.wait(5)
                    self.respond(400, {})
                else:
                    self.respond(200, {"ok":True,"profile_id":PROFILE,"catalog_ready":kind!="catalog"})
            elif action == "cancel":
                returned.set()
                self.respond(200, {"ok":True})
            else:
                raise AssertionError(action)

    server = ThreadingHTTPServer(("127.0.0.1",0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    window=Gtk.Window()
    window.show_all()
    app=Desktop.__new__(Desktop)
    proc=SimpleNamespace(poll=lambda:None)
    app.windows={window:Path("/fixture")}
    app.servers={Path("/fixture"):(proc,f"http://127.0.0.1:{server.server_port}",TOKEN,None)}
    app.oauth_busy=False
    app.connections_changed=lambda:refreshed.append(True)
    loop=GLib.MainLoop()
    deadline=time.monotonic()+12
    errors=[]
    def drive():
        try:
            if time.monotonic()>deadline:
                raise AssertionError(f"GTK timeout: {dialogs}")
            for dialog in Gtk.Window.list_toplevels():
                if not isinstance(dialog,Gtk.Dialog) or not dialog.is_visible():
                    continue
                text=dialog.get_property("text") if isinstance(dialog,Gtk.MessageDialog) else dialog.get_title()
                if text not in dialogs:
                    dialogs.append(text)
                    if text=="Continue with ChatGPT":
                        dialog.response(Gtk.ResponseType.OK)
                    elif text=="ChatGPT sign-in":
                        if kind=="cancel":
                            dialog.response(Gtk.ResponseType.CANCEL)
                    elif isinstance(dialog,Gtk.MessageDialog):
                        dialog.response(Gtk.ResponseType.OK)
            if dialogs and not app.oauth_busy and not any(isinstance(d,Gtk.Dialog) and d.is_visible() for d in Gtk.Window.list_toplevels()):
                loop.quit()
                return False
            return True
        except BaseException as ex:
            errors.append(ex)
            for d in Gtk.Window.list_toplevels():
                if isinstance(d,Gtk.Dialog) and d.is_visible():
                    d.response(Gtk.ResponseType.CANCEL)
            loop.quit()
            return False
    try:
        with patch.object(Gtk,"show_uri_on_window",side_effect=lambda *args:launched.append(args[1]) or True):
            GLib.timeout_add(25,drive)
            GLib.idle_add(app.open_chatgpt,window)
            loop.run()
        if errors: raise errors[0]
        if kind=="success":
            assert "You're using your ChatGPT plan" in dialogs, dialogs
        if kind=="catalog":
            assert any("account saved" in d for d in dialogs), dialogs
        if kind=="malformed":
            assert not launched and calls==[("start",{"profile_id":None}),("cancel",{"flow_id":FLOW})], calls
        else:
            assert launched==[URL], launched
            assert ("finish",{"flow_id":FLOW}) in calls
            if kind=="cancel": assert ("cancel",{"flow_id":FLOW}) in calls
        assert refreshed==[True], refreshed
        print("PASS GTK ChatGPT",kind,flush=True)
    finally:
        window.destroy()
        server.shutdown()
        server.server_close()

if __name__=="__main__":
    for kind in ("success","catalog","cancel","malformed"):
        scenario(kind)
