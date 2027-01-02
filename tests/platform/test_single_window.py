#!/usr/bin/env python3
"""Real GTK + WebKit + local AccordCode servers: one window, distinct workspaces."""
import json
import os
from pathlib import Path
import tempfile
import time
import sys
import unittest
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "desktop"))
from desktop import Desktop, Gtk, workspace_view, acquire_instance_lock, GLib


class SingleWindow(unittest.TestCase):
    def pump(self, predicate, timeout=15):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            while Gtk.events_pending():
                Gtk.main_iteration_do(False)
            if predicate():
                return
            time.sleep(.025)
        self.fail("Timed out waiting for desktop state")

    def evaluate(self, view, script):
        result = []
        def done(widget, response, *_):
            try:
                result.append(widget.evaluate_javascript_finish(response).to_string())
            except GLib.Error as exc:
                result.append(exc)
        view.evaluate_javascript(script, -1, None, None, None, done, None)
        self.pump(lambda: bool(result))
        if isinstance(result[0], Exception):
            raise result[0]
        return result[0]

    def expect(self, view, script):
        def ready():
            try:
                return self.evaluate(view, script) == "true"
            except GLib.Error:
                return False
        self.pump(ready)

    def test_instance_lock_is_released_and_rejects_duplicate(self):
        with tempfile.TemporaryDirectory() as name:
            folder = Path(name)
            fd = acquire_instance_lock(folder)
            try:
                with self.assertRaises(BlockingIOError):
                    acquire_instance_lock(folder)
            finally:
                os.close(fd)
            fd = acquire_instance_lock(folder)
            os.close(fd)
            self.assertEqual((folder / ".desktop-instance.lock").stat().st_mode & 0o777, 0o600)

    def test_select_and_resume_in_one_window(self):
        with tempfile.TemporaryDirectory(prefix="accord-single-window-") as name:
            root = Path(name)
            storage, alpha, beta = (root / part for part in ("storage", "alpha", "beta"))
            for folder in (storage, alpha, beta):
                folder.mkdir(mode=0o700)
            profile = storage / "connections.json"
            profile.write_text(json.dumps({"version":1,"connections":[
                {"id":"fixture","name":"Fixture","base_url":"http://127.0.0.1:9/v1",
                 "protocol":"open_ai_chat_completions","auth":{"type":"api_key","data":"unused-fixture"},
                 "model_ids":["fixture-model"]}],"pending_cleanup":[],"selected_connection":"fixture"}))
            profile.chmod(0o600)
            with patch.dict(os.environ, {"HOME": str(root)}):
                app = Desktop(SimpleNamespace(storage=storage, sandbox="workspace-write"))
                try:
                    win = app.new(alpha)
                    av = workspace_view(win)
                    ready = "!document.querySelector('#app-shell').hidden && !!document.querySelector('#model-select option')"
                    self.expect(av, ready)
                    self.expect(av, "document.querySelector('#mode-select').value==='auto'")
                    self.evaluate(av, "document.querySelector('#mode-open').click();true")
                    self.expect(av, "document.querySelectorAll('#mode-menu [data-mode-value=auto]').length===1 && !document.querySelector('#mode-menu [data-mode-value=native-full-auto]')")
                    self.evaluate(av, "document.querySelector('#mode-open').click();true")
                    app.new_task(win)
                    self.expect(av, "!!document.querySelector('.session-item.active')")
                    aid = self.evaluate(av, "document.querySelector('.session-item.active').dataset.id")
                    self.evaluate(av, "document.querySelector('#prompt-input').value='alpha draft';document.querySelector('#prompt-input').dispatchEvent(new Event('input'));true")
                    self.assertIs(app.new(alpha),win)
                    self.assertIs(workspace_view(win),av)
                    app.show_browser(win)
                    panel=app.browsers[alpha]
                    self.pump(panel.visible)
                    # No network: load an inert public-origin fixture only.
                    panel.view.load_html("<title>Fixture</title><p>test</p>", "https://example.com/")
                    self.pump(lambda: panel.view.get_title()=="Fixture" and not panel.view.is_loading())
                    panel.share.set_active(True)
                    self.assertTrue(panel.share.get_active())
                    self.assertIs(app.new(beta),win)
                    bv = workspace_view(win)
                    self.assertIsNot(av,bv)
                    self.assertIsNot(av.get_context(),bv.get_context())
                    self.assertFalse(panel.visible())
                    self.assertFalse(panel.share.get_active())
                    self.assertEqual(len(app.windows),1)
                    self.assertEqual(len(app.servers),2)
                    self.assertEqual(sum(w.get_visible() and (w.get_title() or "").startswith("AccordCode 0.0.1") for w in Gtk.Window.list_toplevels()),1)
                    self.expect(bv,ready)
                    app.new_task(win)
                    self.expect(bv,"!!document.querySelector('.session-item.active')")
                    bid=self.evaluate(bv,"document.querySelector('.session-item.active').dataset.id")
                    self.assertNotEqual(aid,bid)
                    self.evaluate(bv,"document.querySelector('#prompt-input').value='beta draft';document.querySelector('#prompt-input').dispatchEvent(new Event('input'));true")
                    self.expect(bv,"window.__accordcodeOpenProjects?.length===2")
                    self.evaluate(bv,"document.querySelector('#project-open').click();true")
                    self.expect(bv,"!!document.querySelector('#project-opened a[href^=\"accordcode://workspace/\"]')")
                    app.open_recent(win,"resume",aid)
                    self.assertIs(workspace_view(win),av)
                    self.pump(panel.visible)
                    self.assertEqual(self.evaluate(av,"document.querySelector('#prompt-input').value"),"alpha draft")
                    app.switch_open_project(win,app.project_key(beta))
                    self.assertIs(workspace_view(win),bv)
                    self.assertEqual(self.evaluate(bv,"document.querySelector('#prompt-input').value"),"beta draft")
                    # Repeat route from tray/launcher retains the same GTK window.
                    win.close()
                    self.pump(lambda:not win.get_visible())
                    app.show()
                    self.pump(win.get_visible)
                    self.assertIs(workspace_view(win),bv)
                    self.assertEqual(len(app.windows),1)
                    # Verify deployed workspace grants never silently merge.
                    with patch("desktop.error") as err:
                        app.new(alpha,full_access=True,parent=win)
                        err.assert_called_once()
                    self.assertIs(workspace_view(win),bv)
                    self.assertFalse(app.full_grants[alpha])
                    self.assertFalse(app.full_grants[beta])
                finally:
                    app.stop()
                    for window in list(app.windows):
                        window.destroy()


if __name__ == "__main__":
    unittest.main()
