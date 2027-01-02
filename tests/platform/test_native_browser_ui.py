"""Real GTK + WebKit fixture. No external website changes or login."""
import os
from pathlib import Path
import sys
import time
import unittest

sys.path.insert(0,str(Path(__file__).resolve().parents[2]/"desktop"))
try:
    import gi
    gi.require_version("Gtk","3.0")
    gi.require_version("WebKit2","4.1")
    from gi.repository import Gtk,GLib,WebKit2
    from browser_panel import BrowserPanel
    from browser_support import BrowserRequest
    DISPLAY=Gtk.init_check()[0]
except (ImportError,ValueError):
    DISPLAY=False

@unittest.skipUnless(DISPLAY,"Native GTK/WebKit display unavailable")
class BrowserUI(unittest.TestCase):
    def pump(self, predicate, wait=12):
        deadline=time.monotonic()+wait
        while time.monotonic()<deadline:
            while Gtk.events_pending():
                Gtk.main_iteration_do(False)
            if predicate(): return True
            time.sleep(.025)
        return bool(predicate())

    def test_isolated_view_share_and_click(self):
        parent=Gtk.Window(title="Workspace fixture")
        parent.set_default_size(1100, 700)
        dock=Gtk.Paned(orientation=Gtk.Orientation.HORIZONTAL)
        workspace=WebKit2.WebView.new_with_context(WebKit2.WebContext.new_ephemeral())
        dock.pack1(workspace,True,True)
        parent.add(dock)
        closed=[]
        panel=BrowserPanel(parent,lambda:closed.append(True))
        dock.pack2(panel.widget,False,True)
        dock.set_position(620)
        parent.show_all()
        self.addCleanup(parent.destroy)
        self.addCleanup(panel.close)
        self.assertTrue(self.pump(lambda:panel.visible()))
        self.assertIs(panel.widget.get_toplevel(), parent)
        self.assertIs(workspace.get_toplevel(), parent)
        self.assertIs(dock.get_child1(),workspace)
        self.assertTrue(self.pump(lambda:panel.view.get_allocated_width()>=300))
        self.assertFalse(any(w.get_title()=="AccordCode · Browser" for w in Gtk.Window.list_toplevels()))
        self.assertIsNot(panel.context,workspace.get_context())
        self.assertTrue(panel.context.is_ephemeral())
        fixture_context=WebKit2.WebContext.new_ephemeral()
        self.assertIsNot(panel.context,fixture_context)
        panel.view.load_html("""<!doctype html><meta charset=utf-8><title>Fixture browser</title>
          <h1>Public fixture</h1><p id="result">Not clicked</p>
          <button onclick="document.getElementById('result').innerText='Clicked'">Next step</button>
          <input value="private fixture secret">""","https://example.com/")
        self.assertTrue(self.pump(lambda:panel.view.get_title()=="Fixture browser" and not panel.view.is_loading()),"WebKit did not render fixture")
        hidden=BrowserRequest({"action":"read"}); panel.dispatch(hidden)
        self.assertTrue(hidden.done.is_set())
        self.assertFalse(hidden.result["ok"])
        panel.share.set_active(True)
        read=BrowserRequest({"action":"read"}); panel.dispatch(read)
        self.assertTrue(self.pump(read.done.is_set))
        self.assertTrue(read.result["ok"],read.result)
        self.assertIn("Public fixture",read.result["text"])
        self.assertNotIn("private fixture secret",str(read.result))
        button=next(e for e in read.result["elements"] if e["label"]=="Next step")
        click_args={"action":"click","snapshot":read.result["snapshot"],"id":button["id"]}
        deny=BrowserRequest(click_args); panel.dispatch(deny)
        self.assertIsNotNone(panel.dialog)
        panel.dialog.response(Gtk.ResponseType.CANCEL)
        self.assertFalse(deny.result["ok"])
        allowed=BrowserRequest(click_args); panel.dispatch(allowed)
        self.assertIsNotNone(panel.dialog)
        panel.dialog.response(Gtk.ResponseType.OK)
        self.assertTrue(self.pump(allowed.done.is_set))
        self.assertTrue(allowed.result["ok"],allowed.result)
        read2=BrowserRequest({"action":"read"}); panel.dispatch(read2)
        self.assertTrue(self.pump(read2.done.is_set))
        self.assertIn("Clicked",read2.result.get("text",""))
        stale=BrowserRequest(click_args); panel.dispatch(stale)
        self.assertFalse(stale.result["ok"])
        self.assertIsNone(panel.dialog)
        panel.close()
        self.assertTrue(panel.closed)
        self.assertEqual(closed,[True])
        self.assertIsNone(dock.get_child2())
        self.assertIs(dock.get_child1(), workspace)
        self.assertTrue(parent.get_visible())
        after=BrowserRequest({"action":"read"}); panel.dispatch(after)
        self.assertFalse(after.result["ok"])

if __name__=="__main__":
    unittest.main()
