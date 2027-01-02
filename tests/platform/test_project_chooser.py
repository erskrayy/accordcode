"""Actual GTK folder dialog smoke; requires an isolated display."""
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "desktop"))


@unittest.skipUnless(os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY"), "Needs graphical session")
class FolderChooser(unittest.TestCase):
    def test_modal_size_and_open_selected_workspace(self):
        from desktop import Desktop, Gtk, GLib
        with tempfile.TemporaryDirectory() as name:
            folder = Path(name)
            child = folder / "project"
            child.mkdir()
            win = Gtk.Window(title="AccordCode test")
            win.set_default_size(900, 600)
            win.show_all()
            host = Desktop.__new__(Desktop)
            host.windows = {win: folder}
            host.args = SimpleNamespace(host_environment=False, sandbox="workspace-write")
            host.new = Mock()

            def widgets(widget, cls):
                if isinstance(widget, cls):
                    yield widget
                if isinstance(widget, Gtk.Container):
                    for item in widget.get_children():
                        yield from widgets(item, cls)

            observed = []
            def inspect():
                dialog = next((w for w in Gtk.Window.list_toplevels() if isinstance(w, Gtk.Dialog)), None)
                if dialog is None:
                    return True
                observed.append((dialog.get_size(), dialog.get_modal(), dialog.get_transient_for()))
                listing = next(widgets(dialog, Gtk.TreeView))
                listing.get_selection().select_path(Gtk.TreePath.new_from_indices([0]))
                dialog.response(Gtk.ResponseType.OK)
                return False
            GLib.timeout_add(100, inspect)
            host.choose(win)
            self.assertTrue(observed)
            size, modal, parent = observed[0]
            self.assertLessEqual(size[0], 620)
            self.assertLessEqual(size[1], 490)
            self.assertTrue(modal)
            self.assertIs(parent, win)
            host.new.assert_called_once_with(child, host_environment=False, full_access=False, parent=win)
            win.destroy()


if __name__ == "__main__":
    unittest.main()
