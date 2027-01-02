"""Native desktop host QA with a public-URL synthetic page; no real website requests."""
import json
import os
from pathlib import Path
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest

sys.path.insert(0,str(Path(__file__).resolve().parents[2]/"desktop"))
try:
    from desktop import Desktop, workspace_view, workspace_dock, Gtk, GLib, Gdk, WebKit2
    from browser_support import BrowserRequest
    DISPLAY=Gtk.init_check()[0]
except (ImportError,ValueError):
    DISPLAY=False

@unittest.skipUnless(DISPLAY, "Native GTK/WebKit display unavailable")
class DockHost(unittest.TestCase):
    def pump(self, pred, timeout=12):
        deadline=time.monotonic()+timeout
        while time.monotonic()<deadline:
            while Gtk.events_pending():
                Gtk.main_iteration_do(False)
            if pred(): return True
            time.sleep(.025)
        return bool(pred())

    def evaluate(self, view, script):
        result=[]
        def done(widget, response, *_):
            try: result.append(widget.evaluate_javascript_finish(response).to_string())
            except Exception as error: result.append(error)
        view.evaluate_javascript(script,-1,None,None,None,done,None)
        self.assertTrue(self.pump(lambda:bool(result)))
        if isinstance(result[0],Exception): raise result[0]
        return result[0]

    def expect(self, view, script):
        def ready():
            try: return self.evaluate(view,script)=="true"
            except GLib.Error: return False
        self.assertTrue(self.pump(ready),script)

    def test_native_dock_replaces_inspector_and_preserves_chat(self):
        with tempfile.TemporaryDirectory(prefix="accord-browser-dock-") as tmp:
            root=Path(tmp); storage=root/"storage"; work=root/"project"
            storage.mkdir(mode=0o700);work.mkdir(mode=0o700)
            (storage/"connections.json").write_text(json.dumps({"version":1,"connections":[
                {"id":"fixture","name":"Fixture","base_url":"http://127.0.0.1:9/v1","protocol":"open_ai_chat_completions",
                 "auth":{"type":"api_key","data":"unused-fixture"},"model_ids":["fixture-model"]}],
                "pending_cleanup":[],"selected_connection":"fixture"}))
            os.chmod(storage/"connections.json",0o600)
            old_home=os.environ.get("HOME");os.environ["HOME"]=str(root)
            app=Desktop(SimpleNamespace(storage=storage,sandbox="workspace-write"))
            try:
                app.new(work)
                window=next(iter(app.windows));view=workspace_view(window)
                self.expect(view,"!document.querySelector('#app-shell').hidden && !!document.querySelector('#model-select option')")
                window.resize(1440,840)
                self.evaluate(view,"document.querySelector('#app-shell').classList.add('inspecting');document.querySelector('#prompt-input').value='keep my draft';true")
                self.expect(view,"getComputedStyle(document.querySelector('#environment')).display!=='none'")
                app.open_browser(window)
                panel=app.browsers[work.resolve()]
                self.assertIs(panel.parent,window)
                self.assertIs(panel.widget.get_toplevel(),window)
                self.assertIs(workspace_view(window),view)
                self.assertIsNot(panel.context,view.get_context())
                self.expect(view,"document.body.classList.contains('native-browser-docked') && getComputedStyle(document.querySelector('#environment')).display==='none'")
                self.assertTrue(self.pump(lambda:panel.visible() and panel.widget.get_allocated_width()>=300))
                panel.view.load_html("<title>Fixture browser</title><h2>Browser fixture</h2><p>Safe local content</p>", "https://example.com/")
                self.assertTrue(self.pump(lambda:panel.view.get_title()=="Fixture browser" and not panel.view.is_loading()))
                self.assertEqual(self.evaluate(view,"document.querySelector('#prompt-input').value"),"keep my draft")
                self.assertFalse(any(w.get_title()=="AccordCode · Browser" for w in Gtk.Window.list_toplevels()))
                if os.environ.get("ACCORDCODE_SCREENSHOT"):
                    surface=window.get_window()
                    snapshot=Gdk.pixbuf_get_from_window(surface,0,0,window.get_allocated_width(),window.get_allocated_height())
                    self.assertIsNotNone(snapshot)
                    snapshot.savev(os.environ["ACCORDCODE_SCREENSHOT"],"png",[],[])
                app.close_browser(window)
                self.expect(view,"!document.body.classList.contains('native-browser-docked') && getComputedStyle(document.querySelector('#environment')).display!=='none'")
                self.assertTrue(panel.closed)
                self.assertNotIn(work.resolve(),app.browsers)
                self.assertIsNone(workspace_dock(window).get_child2())
                self.assertEqual(self.evaluate(view,"document.querySelector('#prompt-input').value"),"keep my draft")
                app.open_browser(window);other=app.browsers[work.resolve()]
                self.assertIsNot(panel,other)
                self.assertFalse(other.share.get_active())
                app.open_browser(window) # globe toggles current dock
                self.assertTrue(other.closed)
                self.assertTrue(window.get_visible())
                # The Google icon routes to a credential-free, official API form,
                # not an OAuth login or an immediate provider request.
                from desktop import API_PRESETS
                for preset in ("gemini","anthropic","openai","deepseek"):
                    seen=[]
                    def inspect_form():
                        d=next((d for d in Gtk.Window.list_toplevels() if isinstance(d,Gtk.Dialog) and d.get_visible() and d.get_widget_for_response(Gtk.ResponseType.OK) is not None),None)
                        if d is None: return True
                        def descendants(w):
                            yield w
                            if isinstance(w,Gtk.Container):
                                for c in w.get_children(): yield from descendants(c)
                        widgets=list(descendants(d))
                        texts=[w.get_text() for w in widgets if isinstance(w,Gtk.Entry)]
                        name,url,protocol,key_url=API_PRESETS[preset]
                        seen.append((name in texts,url in texts,
                                     any(isinstance(w,Gtk.ComboBoxText) and w.get_active_id()==protocol for w in widgets),
                                     any(isinstance(w,Gtk.LinkButton) and w.get_uri()==key_url for w in widgets),
                                     not d.get_widget_for_response(Gtk.ResponseType.OK).get_sensitive()))
                        d.response(Gtk.ResponseType.CANCEL)
                        return False
                    def abort_modal():
                        for d in Gtk.Window.list_toplevels():
                            if isinstance(d,Gtk.Dialog) and d.get_visible():
                                d.response(Gtk.ResponseType.CANCEL)
                        return False
                    GLib.timeout_add(50,inspect_form)
                    timeout=GLib.timeout_add(3000,abort_modal)
                    app.connection_settings(window,new=True,preset=preset)
                    GLib.source_remove(timeout)
                    self.assertEqual(seen,[(True,True,True,True,True)])
                app.clients(window,selected="claude")
                client=app.client_windows[window]
                self.assertEqual(client.combo.get_active_id(),"claude")
                self.assertIsNone(client.login_process)
                client.destroy()
            finally:
                app.stop()
                for w in list(app.windows): w.destroy()
                if old_home is not None: os.environ["HOME"]=old_home
                else: os.environ.pop("HOME",None)
if __name__=="__main__":
    unittest.main()
