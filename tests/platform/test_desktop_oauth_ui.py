#!/usr/bin/env python3
"""Real GTK OAuth dialog smoke against a local, credential-free mocked API.

Requires a display and GTK/WebKit/Ayatana typelibs, e.g. xvfb-run.
The external browser launcher is replaced by a capture callback, so even
the real GUI widgets cannot contact a vendor or an account.
"""
import json
from pathlib import Path
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "desktop"))
from desktop import Desktop, GLib, Gtk  # noqa: E402

TOKEN = "a"*64
IDENT = "b"*64
URL = f"https://openrouter.ai/auth?code_challenge={'c'*43}&code_challenge_method=S256&key_label=AccordCode"


def descendants(widget):
    yield widget
    if isinstance(widget, Gtk.Container):
        for child in widget.get_children():
            yield from descendants(child)


def test_oauth(scenario):
    calls, launched = [], []
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass
        def do_POST(self):
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert self.headers["Authorization"] == "Bearer "+TOKEN
            action = self.path.rsplit("/", 1)[-1]
            assert self.path == "/api/v1/desktop/oauth/openrouter/"+action
            calls.append((action, data))
            if action == "begin":
                status, result = 200, {"id": IDENT, "expires_in": 600,
                    "url": URL + ("&code_challenge=extra" if scenario == "malformed" else "")}
            elif action == "finish":
                status, result = 201, {"id":"fixture","name":"Fixture","cleanup_pending":False}
            elif action == "cancel":
                status, result = 200, {"cancelled":True}
            else:
                raise AssertionError(action)
            self.send_response(status)
            self.end_headers()
            self.wfile.write(json.dumps(result).encode())

    server = ThreadingHTTPServer(("127.0.0.1",0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    window = Gtk.Window()
    window.show_all()
    app = Desktop.__new__(Desktop)
    proc = SimpleNamespace(poll=lambda: None)
    app.windows = {window: Path("/fixture")}
    app.servers = {Path("/fixture"): (proc, f"http://127.0.0.1:{server.server_port}", TOKEN, None)}
    app.oauth_busy = False
    refreshed = []
    app.connections_changed = lambda: refreshed.append(True)
    timeline = []
    loop = GLib.MainLoop()
    deadline = time.monotonic() + 10
    errors = []

    def drive():
        try:
            if time.monotonic() > deadline:
                raise AssertionError("GTK OAuth flow timed out")
            for dialog in Gtk.Window.list_toplevels():
                if not isinstance(dialog, Gtk.Dialog) or not dialog.is_visible():
                    continue
                title = dialog.get_title()
                if title == "Sign in with OpenRouter" and "form" not in timeline:
                    entries = [x for x in descendants(dialog) if isinstance(x,Gtk.Entry)]
                    assert len(entries) == 2
                    entries[0].set_text("Fixture")
                    entries[1].set_text("vendor/fixture")
                    timeline.append("form")
                    dialog.response(Gtk.ResponseType.OK)
                elif title == "OpenRouter authorization" and "code" not in timeline:
                    timeline.append("code")
                    assert scenario != "malformed"
                    entry, = [x for x in descendants(dialog) if isinstance(x,Gtk.Entry)]
                    assert not entry.get_visibility()
                    connect = dialog.get_widget_for_response(Gtk.ResponseType.OK)
                    assert not connect.get_sensitive()
                    entry.set_text("https://example.invalid/")
                    assert not connect.get_sensitive()
                    if scenario == "cancel":
                        dialog.response(Gtk.ResponseType.CANCEL)
                    else:
                        button, = [x for x in descendants(dialog) if isinstance(x,Gtk.Button)
                                   and x.get_label() == "Open OpenRouter"]
                        button.clicked()
                        entry.set_text("fixture-code")
                        assert connect.get_sensitive()
                        dialog.response(Gtk.ResponseType.OK)
                elif isinstance(dialog, Gtk.MessageDialog):
                    if dialog.get_property("text") == "OpenRouter connection saved.":
                        timeline.append("saved")
                    else:
                        timeline.append("error")
                        assert scenario == "malformed"
                    dialog.response(Gtk.ResponseType.OK)
            if timeline and not app.oauth_busy and not any(
                    isinstance(d,Gtk.Dialog) and d.is_visible() for d in Gtk.Window.list_toplevels()):
                loop.quit()
                return False
            return True
        except BaseException as ex:
            errors.append(ex)
            # Unwind any modal loop even in failure.
            for d in Gtk.Window.list_toplevels():
                if isinstance(d,Gtk.Dialog) and d.is_visible():
                    d.response(Gtk.ResponseType.CANCEL)
            loop.quit()
            return False

    def start():
        app.open_oauth(window)
        return False

    try:
        # Never launch a real browser or vendor UI.
        with patch.object(Gtk, "show_uri_on_window", side_effect=lambda *args: launched.append(args[1]) or True):
            GLib.timeout_add(20, drive)
            GLib.idle_add(start)
            loop.run()
        if errors: raise errors[0]
        if scenario == "success":
            assert timeline == ["form","code","saved"], timeline
            assert launched == [URL], launched
            assert refreshed == [True]
            assert calls == [("begin",{"name":"Fixture","model_ids":["vendor/fixture"]}),
                             ("finish",{"id":IDENT,"code":"fixture-code"})], calls
        else:
            assert timeline == (["form","code"] if scenario == "cancel" else ["form","error"]), timeline
            assert not launched and not refreshed
            assert calls[-1] == ("cancel",{"id":IDENT}) and len(calls) == 2, calls
        print("PASS real GTK OAuth",scenario,flush=True)
    finally:
        window.destroy()
        server.shutdown()
        server.server_close()


def test_connections(scenario):
    calls, messages, refreshed = [], [], []
    profiles = [
        {"id":"fixture", "name":"DeepSeek", "protocol":"open_ai_chat_completions",
         "base_url":"https://provider.invalid/v1", "model_ids":["fixture/model"], "editable":True},
        {"id":"native", "name":"Native", "protocol":"open_ai_responses",
         "base_url":"https://native.invalid/v1", "model_ids":["fixture/native"], "editable":False},
    ]

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_): pass

        def respond(self, status, data):
            assert self.headers["Authorization"] == "Bearer "+TOKEN
            self.send_response(status)
            self.end_headers()
            self.wfile.write(json.dumps(data).encode())

        def do_GET(self):
            assert self.path == "/api/v1/desktop/connections"
            calls.append(("GET", self.path, None))
            self.respond(200, {"connections":profiles,"active_connection":"fixture"})

        def save(self):
            payload = json.loads(self.rfile.read(int(self.headers["Content-Length"]))) if int(self.headers.get("Content-Length",0)) else None
            calls.append((self.command,self.path,payload))
            self.respond(201 if self.path == "/api/v1/desktop/connections" else 200,
                         {"id":"fixture","active":True,"cleanup_pending":False})
        do_POST = do_PUT = save

    server = ThreadingHTTPServer(("127.0.0.1",0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    window = Gtk.Window()
    window.show_all()
    app = Desktop.__new__(Desktop)
    app.windows = {window:Path("/fixture")}
    app.servers = {Path("/fixture"):(SimpleNamespace(poll=lambda:None), f"http://127.0.0.1:{server.server_port}", TOKEN, None)}
    app.connections_changed = lambda: refreshed.append(True)
    timeline, errors = [], []
    deadline = time.monotonic() + 8
    def drive():
        try:
            if time.monotonic() > deadline:
                raise AssertionError("GTK connection dialog timed out")
            for dialog in Gtk.Window.list_toplevels():
                if not isinstance(dialog,Gtk.Dialog) or not dialog.is_visible():
                    continue
                entries = [x for x in descendants(dialog) if isinstance(x,Gtk.Entry) and not isinstance(x,Gtk.SearchEntry)]
                assert len(entries) == 4
                entry_by_hint = {x.get_placeholder_text():x for x in entries}
                endpoint = entry_by_hint["https://…"]
                models = entry_by_hint["Comma-separated, default first"]
                key, = [x for x in entries if not x.get_visibility()]
                if not timeline:
                    timeline.append("opened")
                    assert not key.get_text() and key.get_sensitive()
                    if scenario == "cancel":
                        key.set_text("fixture-unsaved")
                        dialog.response(Gtk.ResponseType.CANCEL)
                    elif scenario == "native":
                        selector, = [x for x in descendants(dialog)
                                      if isinstance(x,Gtk.ComboBoxText) and x.get_active_id()=="fixture"]
                        selector.set_active_id("native")
                        assert all(not x.get_sensitive() for x in entries)
                        dialog.response(Gtk.ResponseType.OK)
                    else:
                        assert endpoint.get_sensitive()
                        if scenario == "add":
                            name, = [x for x in entries if x not in (endpoint,models,key)]
                            name.set_text("Fixture")
                            endpoint.set_text("https://new.invalid/v1")
                            key.set_text("fixture-new-key")
                        elif scenario in ("new-origin", "new-key"):
                            endpoint.set_text("https://new.invalid/v2")
                            if scenario == "new-key":
                                key.set_text("fixture-new-key")
                        else:
                            endpoint.set_text("https://provider.invalid/v1")
                        models.set_text("fixture/new")
                        dialog.response(Gtk.ResponseType.OK)
                elif scenario == "new-origin" and messages:
                    dialog.response(Gtk.ResponseType.CANCEL)
                    return False
            return True
        except BaseException as ex:
            errors.append(ex)
            for d in Gtk.Window.list_toplevels():
                if isinstance(d,Gtk.Dialog) and d.is_visible():
                    d.response(Gtk.ResponseType.CANCEL)
            return False

    source = GLib.timeout_add(20, drive)
    try:
        # Capture messages but use actual GTK modal form and local HTTP.
        with patch("desktop.error", side_effect=lambda _parent,message: messages.append(message)):
            app.connection_settings(window,new=scenario=="add")
        if errors: raise errors[0]
        assert timeline == ["opened"]
        assert calls[0] == ("GET","/api/v1/desktop/connections",None)
        if scenario in ("cancel","new-origin"):
            assert len(calls)==1 and not refreshed
            assert bool(messages)==(scenario=="new-origin")
            if messages: assert "new API key" in messages[0]
        elif scenario=="native":
            assert calls[1:]==[("POST","/api/v1/desktop/connections/native/activate",None)]
            assert refreshed==[True] and not messages
        else:
            assert len(calls)==2 and refreshed==[True] and not messages
            method,path,payload = calls[1]
            assert method==("POST" if scenario=="add" else "PUT")
            assert path=="/api/v1/desktop/connections"+("" if scenario=="add" else "/fixture")
            assert payload["model_ids"]==["fixture/new"]
            assert payload.get("api_key")==("fixture-new-key" if scenario in ("add","new-key") else None)
        print("PASS real GTK connections",scenario,flush=True)
    finally:
        if GLib.MainContext.default().find_source_by_id(source):
            GLib.source_remove(source)
        window.destroy()
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    if not Gtk.init_check()[0]:
        raise RuntimeError("Display required")
    for case in ("success","cancel","malformed"):
        test_oauth(case)

    for case in ("add","edit","new-origin","new-key","cancel","native"):
        test_connections(case)
