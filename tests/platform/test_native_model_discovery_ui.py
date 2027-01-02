#!/usr/bin/env python3
"""Real GTK model search, selection, stale request rejection and manual fallback."""
import json
import os
from pathlib import Path
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[2]/"desktop"))
from desktop import Gdk, GLib, Gtk, settings
from test_desktop_oauth_ui import descendants, TOKEN

CATALOG=[{"id":"provider/alpha","display_name":"Alpha"},
         {"id":"provider/beta","display_name":"Beta"},
         {"id":"provider/gamma","display_name":"Gamma"}]

def scenario(case):
    calls, messages, refreshed = [], [], []
    waiting=threading.Event()
    release=threading.Event()
    profiles={"active_connection":"fixture","connections":[
        {"id":"fixture","name":"Fixture","base_url":"https://provider.invalid/v1",
         "protocol":"open_ai_chat_completions","editable":True,"model_ids":["provider/beta","provider/alpha"]}]}
    class Handler(BaseHTTPRequestHandler):
        def log_message(self,*_): pass
        def respond(self,status,result):
            self.send_response(status);self.end_headers();self.wfile.write(json.dumps(result).encode())
        def do_GET(self):
            assert self.path=="/api/v1/desktop/connections"
            self.respond(200,profiles)
        def do_POST(self):
            assert self.headers["Authorization"]=="Bearer "+TOKEN
            payload=json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            calls.append((self.path,payload))
            if self.path.endswith("/discover"):
                assert self.headers["X-AccordCode-Native"]=="model-discovery"
                if case in ("stale","cancel"):
                    waiting.set();release.wait(5)
                if case=="fallback":
                    self.respond(200,{"ok":False,"code":"models_unsupported"})
                else:
                    self.respond(200,{"ok":True,"models":CATALOG})
            else:
                self.respond(201 if self.command=="POST" else 200,{"id":"fixture","active":True,"cleanup_pending":False})
        def do_PUT(self): self.do_POST()
    server=ThreadingHTTPServer(("127.0.0.1",0),Handler)
    threading.Thread(target=server.serve_forever,daemon=True).start()
    window=Gtk.Window()
    window.show_all()
    stage=0
    errors=[]
    deadline=time.monotonic()+12
    start=time.monotonic()
    def drive():
        nonlocal stage
        try:
            if time.monotonic()>deadline: raise AssertionError(f"GTK timeout {stage}")
            dialog=next((d for d in Gtk.Window.list_toplevels() if isinstance(d,Gtk.Dialog) and d.is_visible()),None)
            if dialog is None: return True
            widgets=list(descendants(dialog))
            entries=[w for w in widgets if isinstance(w,Gtk.Entry) and not isinstance(w,Gtk.SearchEntry)]
            endpoint=next(w for w in entries if w.get_placeholder_text()=="https://…")
            manual=next(w for w in entries if w.get_placeholder_text()=="Comma-separated, default first")
            key=next(w for w in entries if not w.get_visibility())
            name=next(w for w in entries if w not in (endpoint,manual,key))
            search=next(w for w in widgets if isinstance(w,Gtk.SearchEntry))
            load=next(w for w in widgets if isinstance(w,Gtk.Button) and w.get_label()=="Load models")
            tree=next(w for w in widgets if isinstance(w,Gtk.TreeView))
            toggle=tree.get_column(0).get_cells()[0]
            default=next(w for w in widgets if isinstance(w,Gtk.ComboBoxText) and w not in (
                next((c for c in widgets if isinstance(c,Gtk.ComboBoxText) and c.get_active_id()=="fixture"),None),
                next((c for c in widgets if isinstance(c,Gtk.ComboBoxText) and c.get_active_id()=="open_ai_chat_completions"),None))
                and (w.get_active_id() is None or w.get_active_id().startswith("provider/")))
            save=dialog.get_widget_for_response(Gtk.ResponseType.OK)
            if stage==0:
                assert not calls
                if os.getenv("ACCORDCODE_MODEL_SMALL"):
                    dialog.resize(400,480)
                if case=="edit":
                    assert load.get_sensitive() and manual.get_text()=="provider/beta, provider/alpha"
                    assert default.get_active_id()=="provider/beta"
                    assert key.get_text()==""
                else:
                    assert not load.get_sensitive() and not save.get_sensitive()
                    name.set_text("Fixture")
                    endpoint.set_text("https://provider.invalid/v1")
                    key.set_text("fixture-key")
                    assert load.get_sensitive() and not save.get_sensitive()
                    # A programmatic accept on incomplete form still validates
                    # locally and does not clear a just-entered API key.
                    if case=="select":
                        dialog.response(Gtk.ResponseType.OK)
                        assert key.get_text()=="fixture-key"
                stage=1
                return True
            if stage==1:
                if time.monotonic()-start<1.1: return True
                assert not calls,"No provider calls on typing"
                load.clicked();stage=2
                return True
            if case in ("stale","cancel"):
                if not waiting.is_set(): return True
                if stage==2:
                    if case=="cancel":
                        dialog.response(Gtk.ResponseType.CANCEL)
                    else:
                        endpoint.set_text("https://other.invalid/v1")
                        release.set();stage=3
                    return True
                if stage==3:
                    if time.monotonic()-start<1.8: return True
                    assert len(tree.get_model())==0,"Stale catalog accepted"
                    dialog.response(Gtk.ResponseType.CANCEL)
                    return False
            if stage==2:
                if case=="fallback":
                    expander=next(w for w in widgets if isinstance(w,Gtk.Expander))
                    if not expander.get_expanded(): return True
                    manual.set_text("provider/manual")
                    dialog.response(Gtk.ResponseType.OK)
                    return False
                if len(tree.get_model())!=3: return True
                assert len(calls)==1,"Catalog load never saves a profile"
                if case=="edit":
                    assert default.get_active_id()=="provider/beta"
                    dialog.response(Gtk.ResponseType.OK)
                    return False
                search.set_text("gamma");stage=3;return True
            if stage==3:
                if len(tree.get_model())!=1:return True
                assert tree.get_model()[0][1]=="provider/gamma"
                toggle.emit("toggled","0")
                assert manual.get_text()=="provider/gamma"
                search.set_text("alpha");stage=4;return True
            if stage==4:
                if len(tree.get_model())!=1:return True
                if tree.get_model()[0][1]!="provider/alpha":return True
                toggle.emit("toggled","0")
                default.set_active_id("provider/alpha")
                assert manual.get_text()=="provider/alpha, provider/gamma"
                search.set_text("");stage=5
                return True
            if stage==5:
                if len(tree.get_model())!=3:return True
                assert save.get_sensitive()
                if os.getenv("ACCORDCODE_MODEL_SMALL"):
                    assert dialog.get_size()[0] <= 420 and dialog.get_size()[1] <= 500, dialog.get_size()
                    assert save.get_mapped()
                folder=os.getenv("ACCORDCODE_MODEL_SCREENSHOTS")
                if folder:
                    surface=dialog.get_window()
                    image=Gdk.pixbuf_get_from_window(surface,0,0,surface.get_width(),surface.get_height())
                    image.savev(str(Path(folder)/"model-discovery.png"),"png",[],[])
                dialog.response(Gtk.ResponseType.OK)
                return False
            return True
        except BaseException as ex:
            errors.append(ex)
            for d in Gtk.Window.list_toplevels():
                if isinstance(d,Gtk.Dialog) and d.is_visible(): d.response(Gtk.ResponseType.CANCEL)
            return False
    source=GLib.timeout_add(25,drive)
    try:
        with patch("desktop.error",side_effect=lambda _parent,message:messages.append(message)):
            settings(window,f"http://127.0.0.1:{server.server_port}",TOKEN,
                     new=case!="edit",on_changed=lambda:refreshed.append(True))
        if errors: raise errors[0]
        if case == "select":
            assert messages == ["Select 1–32 unique models or enter their IDs in Advanced."], messages
            messages.clear()
        if case in ("cancel","stale"):
            assert len(calls)==1 and not refreshed,calls
        else:
            assert len(calls)==2 and refreshed==[True] and not messages,(calls,messages)
            expected={"edit":["provider/beta","provider/alpha"],"fallback":["provider/manual"],
                      "select":["provider/alpha","provider/gamma"]}[case]
            assert calls[1][1]["model_ids"]==expected
            assert calls[0][1].get("api_key")==("fixture-key" if case!="edit" else None)
        print("PASS GTK model discovery",case,flush=True)
    finally:
        release.set()
        if GLib.MainContext.default().find_source_by_id(source): GLib.source_remove(source)
        window.destroy();server.shutdown();server.server_close()
        while GLib.MainContext.default().pending(): GLib.MainContext.default().iteration(False)

if __name__=="__main__":
    for case in ("select","edit","fallback","stale","cancel"):
        scenario(case)
