"""Native shortcut dispatcher logic with real GDK key values.
No GTK/WebKit display required; WebView, window and host callbacks are doubles."""
import ast
from pathlib import Path
from types import SimpleNamespace
import unittest

try:
    import gi
    gi.require_version("Gdk", "3.0")
    from gi.repository import Gdk
except (ImportError, ValueError):
    Gdk = None

@unittest.skipUnless(Gdk is not None, "GDK unavailable")
class NativeShortcuts(unittest.TestCase):
    def setUp(self):
        tree = ast.parse((Path(__file__).resolve().parents[2]/"desktop/desktop.py").read_text())
        cls = next(node for node in tree.body if isinstance(node, ast.ClassDef) and node.name == 'Desktop')
        method = next(node for node in cls.body if isinstance(node, ast.FunctionDef) and node.name == "shortcut")
        calls = self.calls = []
        self.view = SimpleNamespace(zoom=1.0)
        self.view.get_zoom_level = lambda: self.view.zoom
        self.view.set_zoom_level = lambda n: setattr(self.view, 'zoom', n)
        ns = {"Gdk":Gdk, "Gtk": SimpleNamespace(main_quit=lambda:calls.append('quit')),
              "workspace_view":lambda _: self.view}
        exec(compile(ast.Module(body=[method], type_ignores=[]), "<native shortcut>", "exec"), ns)
        self.dispatch = ns["shortcut"]
        class Window:
            def close(self): calls.append("close")
            def get_focus(self): return None
        self.window=Window()
        self.host=SimpleNamespace(windows={self.window:"/fixture"}, browsers={},
            new_task=lambda window:calls.append(("new",self.host.windows[window])), choose=lambda _:calls.append("choose"),
            open_browser=lambda _:calls.append("browser"), open_settings=lambda _:calls.append("settings"))
        self.ctrl=Gdk.ModifierType.CONTROL_MASK
        self.shift=Gdk.ModifierType.SHIFT_MASK
        self.alt=Gdk.ModifierType.MOD1_MASK

    def press(self, key, mods):
        return self.dispatch(self.host, self.window, SimpleNamespace(state=mods,keyval=key))

    def test_exact_native_routes(self):
        for key, mods, action in [(Gdk.KEY_N,self.ctrl|self.shift,("new","/fixture")),
                                  (Gdk.KEY_o,self.ctrl,"choose"),(Gdk.KEY_b,self.ctrl,"browser"),
                                  (Gdk.KEY_comma,self.ctrl,"settings"),(Gdk.KEY_w,self.ctrl,"close"),
                                  (Gdk.KEY_q,self.ctrl,"quit")]:
            self.assertTrue(self.press(key,mods)); self.assertEqual(self.calls[-1], action)
        self.assertFalse(self.press(Gdk.KEY_n,self.ctrl))
        self.assertFalse(self.press(Gdk.KEY_B,self.ctrl|self.shift))
        self.assertFalse(self.press(Gdk.KEY_b,self.ctrl|self.alt))
        self.assertFalse(self.press(Gdk.KEY_comma,self.ctrl|self.shift))
        self.assertEqual(len(self.calls),6)

    def test_bounded_workspace_zoom(self):
        for _ in range(10): self.assertTrue(self.press(Gdk.KEY_plus,self.ctrl|self.shift))
        self.assertEqual(self.view.zoom,1.5)
        for _ in range(15): self.assertTrue(self.press(Gdk.KEY_minus,self.ctrl))
        self.assertEqual(self.view.zoom,.7)
        self.assertTrue(self.press(Gdk.KEY_0,self.ctrl)); self.assertEqual(self.view.zoom,1.0)
        self.assertTrue(self.press(Gdk.KEY_KP_Add,self.ctrl)); self.assertEqual(self.view.zoom,1.1)
        self.assertTrue(self.press(Gdk.KEY_KP_Subtract,self.ctrl)); self.assertEqual(self.view.zoom,1.0)
        self.assertFalse(self.press(Gdk.KEY_plus,self.ctrl|self.alt))

    def test_browser_address_and_close(self):
        self.host.browsers["/fixture"] = SimpleNamespace(closed=False,parent=self.window,widget=object(),
            address=SimpleNamespace(grab_focus=lambda:self.calls.append("focus"),
            select_region=lambda a,b:self.calls.append((a,b))),close=lambda:self.calls.append("panel close"))
        self.window.get_focus=lambda:SimpleNamespace(is_ancestor=lambda _:True)
        self.assertTrue(self.press(Gdk.KEY_l,self.ctrl)); self.assertEqual(self.calls,["focus",(0,-1)])
        self.assertTrue(self.press(Gdk.KEY_w,self.ctrl));self.assertEqual(self.calls[-1],"panel close")
        self.window.get_focus=lambda:None
        self.assertTrue(self.press(Gdk.KEY_w,self.ctrl));self.assertEqual(self.calls[-1],"close")

if __name__=="__main__": unittest.main()
