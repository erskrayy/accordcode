#!/usr/bin/python -I
"""GTK host for AccordCode's authenticated, embedded workspace UI."""
import argparse
from http.client import HTTPConnection, HTTPException
import re
import json
import os
from pathlib import Path
import signal
import subprocess
from urllib.parse import quote

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
gi.require_version("AyatanaAppIndicator3", "0.1")
from gi.repository import AyatanaAppIndicator3 as Indicator, Gdk, GLib, GLibUnix, Gtk, WebKit2

BIN = os.environ.get("ACCORDCODE_BIN", "/usr/lib/accordcode/accordcode")
DATA = Path(os.getenv("XDG_DATA_HOME", Path.home() / ".local/share"))
ICON = Path(__file__).resolve().parent.parent / "assets/accordcode-logo.png"


def error(parent, message):
    dialog = Gtk.MessageDialog(transient_for=parent, modal=True, text=message,
                               message_type=Gtk.MessageType.ERROR, buttons=Gtk.ButtonsType.CLOSE)
    dialog.run()
    dialog.destroy()


def settings(parent, storage):
    command = [BIN, "connections", storage]
    try:
        profiles = json.loads(subprocess.check_output(command + ["list-json"], timeout=10))
    except (OSError, ValueError, subprocess.SubprocessError):
        error(parent, "Could not read the connection store.")
        return
    dialog = Gtk.Dialog(title="Connections", transient_for=parent, modal=True)
    dialog.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Save and activate", Gtk.ResponseType.OK)
    grid = Gtk.Grid(column_spacing=16, row_spacing=12, margin=22)
    dialog.get_content_area().add(grid)
    profile = Gtk.ComboBoxText()
    profile.append("", "New API connection")
    for item in profiles["connections"]:
        profile.append(item["id"], item["name"] + "  ·  " + item["base_url"])
    profile.set_active(0)
    protocol = Gtk.ComboBoxText()
    capabilities = profiles["capabilities"]
    for slug, title in capabilities["api_protocols"]:
        protocol.append(slug, title)
    protocol.set_active(0)
    name, endpoint, models, key = [Gtk.Entry(width_chars=38) for _ in range(4)]
    endpoint.set_placeholder_text("https://…")
    models.set_placeholder_text("Comma-separated, default first")
    key.set_visibility(False)
    key.set_input_purpose(Gtk.InputPurpose.PASSWORD)
    key.set_placeholder_text("Stored in the OS keyring")
    fields = [("Connection", profile), ("Name", name), ("Protocol", protocol),
              ("Endpoint", endpoint), ("Models", models), ("API key", key)]
    for row, (label, widget) in enumerate(fields):
        grid.attach(Gtk.Label(label=label, xalign=0), 0, row, 1, 1)
        grid.attach(widget, 1, row, 1, 1)
    clients = ", ".join(capabilities["native_clients"]) or "No adapter available"
    grid.attach(Gtk.Label(label="Native client sign-in  ·  " + clients, xalign=0,
                          sensitive=False), 0, len(fields), 2, 1)

    def select(combo):
        for _, field in fields[1:]:
            field.set_sensitive(not combo.get_active_id())
        key.set_text("")

    profile.connect("changed", select)
    profile.set_active_id(profiles["active_id"] or "")
    dialog.show_all()
    while dialog.run() == Gtk.ResponseType.OK:
        ident = profile.get_active_id()
        args = ["activate", ident] if ident else [
            "add-stdin", name.get_text().strip(), endpoint.get_text().strip(),
            protocol.get_active_id(), models.get_text().strip()]
        try:
            if not ident and (not all(args) or not key.get_text()):
                error(dialog, "Fill in all fields to add an API connection.")
                continue
            subprocess.run(command + args, input=key.get_text().encode(), timeout=60,
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
            break
        except (OSError, subprocess.SubprocessError):
            error(dialog, "Could not activate the connection. Check the endpoint, models and unlocked keyring.")
        finally:
            key.set_text("")
    dialog.destroy()


class Desktop:
    def __init__(self, args):
        self.args = args
        self.servers = {}
        self.windows = {}
        self.tray = Indicator.Indicator.new("accordcode", str(ICON) if ICON.exists() else "accordcode",
                                           Indicator.IndicatorCategory.APPLICATION_STATUS)
        menu = Gtk.Menu()
        for label, action in [("Show AccordCode", self.show), ("New window", self.new),
                              ("Open project…", self.choose), ("Quit", Gtk.main_quit)]:
            item = Gtk.MenuItem(label=label)
            item.connect("activate", lambda _, callback=action: callback())
            menu.append(item)
        menu.show_all()
        self.tray.set_menu(menu)
        self.tray.set_status(Indicator.IndicatorStatus.ACTIVE)

    def choose(self):
        dialog = Gtk.FileChooserDialog(title="Open workspace in AccordCode",
                                       action=Gtk.FileChooserAction.SELECT_FOLDER)
        desktop = Path.home() / "Desktop"
        if desktop.is_dir():
            dialog.set_current_folder(str(desktop))
        dialog.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Open", Gtk.ResponseType.OK)
        path = dialog.get_filename() if dialog.run() == Gtk.ResponseType.OK else None
        dialog.destroy()
        if path:
            self.new(Path(path))

    def show(self):
        if not self.windows:
            self.choose()
        else:
            for window in list(self.windows):
                window.present()

    def start(self, folder):
        proc = subprocess.Popen([BIN, "serve", "--cwd", folder, "--storage", self.args.storage,
                                 "--host", "127.0.0.1", "--port", "0", "--sandbox", self.args.sandbox],
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True,
                                env={k: v for k, v in os.environ.items() if k != "ACCORDCODE_API_TOKEN"})
        try:
            url = proc.stdout.readline().strip().removeprefix("ACCORDCODE_SERVER_URL=")
            token = proc.stdout.readline().strip().removeprefix("ACCORDCODE_SERVER_TOKEN=")
            if not url.startswith("http://127.0.0.1:") or not token:
                raise OSError("Server startup failed")
            self.servers[folder] = proc, url, token, WebKit2.WebContext.new_ephemeral()
        except BaseException:
            if proc.poll() is None:
                proc.terminate()
            proc.wait()
            raise

    def new(self, folder=None, resume=""):
        if folder is None:
            if not self.windows:
                return self.choose()
            folder = list(self.windows.values())[-1]
        folder = folder.resolve()
        if folder not in self.servers or self.servers[folder][0].poll() is not None:
            try:
                self.start(folder)
            except OSError:
                error(None, "Cannot start AccordCode. Check the workspace and connection storage.")
                return
        proc, origin, token, context = self.servers[folder]
        window = Gtk.Window(title=f"AccordCode  ·  {folder.name}")
        self.windows[window] = folder
        window.set_default_size(1260, 760)
        view = WebKit2.WebView.new_with_context(context)
        view.connect("context-menu", lambda *_: True)
        view.connect("permission-request", self.deny)
        view.connect("decide-policy", self.policy, window, origin)
        window.connect("key-press-event", self.shortcut)
        window.connect("delete-event", self.close)
        window.add(view)
        window.show_all()
        fragment = f"token={token}&desktop=1&workspace={quote(str(folder))}"
        if resume:
            fragment += "&resume=" + quote(resume)
        view.load_uri(f"{origin}/#{fragment}")

    def open_recent(self, window, action, session_id):
        # Resolve only stored session IDs, never a path supplied by the WebView.
        if window not in self.windows:
            return
        proc, origin, token, _ = self.servers[self.windows[window]]
        client = HTTPConnection(origin.removeprefix("http://"), timeout=3)
        try:
            if proc.poll() is not None:
                raise OSError
            client.request("GET", "/api/v1/sessions", headers={"Authorization": f"Bearer {token}"})
            response = client.getresponse()
            if response.status != 200:
                raise OSError
            sessions = json.load(response)["sessions"]
            folder = Path(next(s["cwd"] for s in sessions if s["id"] == session_id))
            if not folder.is_absolute() or not folder.is_dir() or folder.resolve() != folder:
                raise OSError
        except (HTTPException, OSError, ValueError, KeyError, TypeError, StopIteration):
            error(window, "The saved workspace is unavailable. Open its folder manually.")
            return
        finally:
            client.close()
        self.new(folder, session_id if action == "resume" else "")

    @staticmethod
    def deny(view, request):
        request.deny()
        return True

    def policy(self, view, decision, kind, window, origin):
        if kind == WebKit2.PolicyDecisionType.RESPONSE:
            return False
        action = decision.get_navigation_action()
        uri = action.get_request().get_uri()
        if kind == WebKit2.PolicyDecisionType.NAVIGATION_ACTION and uri.startswith(origin + "/"):
            return False
        decision.ignore()
        if action.is_user_gesture():
            recent = re.fullmatch(r"accordcode://(resume|folder)/([a-zA-Z0-9_][a-zA-Z0-9_-]{0,127})", uri)
            if recent:
                GLib.idle_add(self.open_recent, window, *recent.groups())
                return True
            actions = {"accordcode://quit": Gtk.main_quit,
                       "accordcode://minimize": window.iconify,
                       "accordcode://maximize": window.unmaximize if window.is_maximized() else window.maximize,
                       "accordcode://close": window.close,
                       "accordcode://new": lambda: self.new(self.windows[window]),
                       "accordcode://settings": lambda: settings(window, self.args.storage),
                       "accordcode://project": self.choose}
            callback = actions.get(uri.rstrip("/"))
            if callback:
                GLib.idle_add(callback)
        return True

    def shortcut(self, window, event):
        if event.state & Gdk.ModifierType.CONTROL_MASK:
            action = {Gdk.KEY_N: lambda: self.new(self.windows[window]), Gdk.KEY_o: self.choose,
                      Gdk.KEY_w: window.close, Gdk.KEY_q: Gtk.main_quit,
                      Gdk.KEY_comma: lambda: window.get_child().evaluate_javascript(
                          'document.getElementById("settings-open").click()', -1, None, None,
                          None, None, None)}.get(event.keyval)
            if action:
                action()
                return True
        return False

    def close(self, window, event):
        if len(self.windows) == 1:
            window.hide()
            return True
        del self.windows[window]
        return False

    def stop(self):
        for proc, *_ in self.servers.values():
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


def main():
    parser = argparse.ArgumentParser()
    desktop = Path.home() / "Desktop"
    parser.add_argument("--cwd", type=Path, default=desktop if desktop.is_dir() else None)
    parser.add_argument("--storage", type=Path, default=os.getenv("ACCORDCODE_STORAGE", DATA / "accordcode/connections"))
    parser.add_argument("--sandbox", choices=["workspace-write", "read-only"], default="workspace-write")
    args = parser.parse_args()
    args.storage = args.storage.resolve()
    args.storage.mkdir(mode=0o700, parents=True, exist_ok=True)
    GLib.set_prgname("accordcode")
    Gtk.Settings.get_default().set_property("gtk-application-prefer-dark-theme", True)
    if ICON.exists():
        Gtk.Window.set_default_icon_from_file(str(ICON))
    else:
        Gtk.Window.set_default_icon_name("accordcode")
    app = Desktop(args)
    for sig in (signal.SIGTERM, signal.SIGINT):
        GLibUnix.signal_add(GLib.PRIORITY_DEFAULT, sig, Gtk.main_quit)
    try:
        app.new(args.cwd)
        if app.windows:
            Gtk.main()
    finally:
        app.stop()


if __name__ == "__main__":
    main()
