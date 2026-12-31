#!/usr/bin/python3 -I
"""GTK host for AccordCode's authenticated, embedded workspace UI."""
import argparse
from http.client import HTTPConnection, HTTPException
import re
import json
import os
from pathlib import Path
import signal
import sys
import subprocess
import threading
from urllib.parse import quote

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("GLibUnix", "2.0")
gi.require_version("WebKit2", "4.1")
gi.require_version("AyatanaAppIndicator3", "0.1")
from gi.repository import AyatanaAppIndicator3 as Indicator, Gdk, GLib, GLibUnix, Gtk, WebKit2

# In isolated mode, trust only modules shipped beside this host, never the
# selected project directory or PYTHONPATH.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_clients import ClientWindow
from native_rpc import read_bootstrap, stop_process
from update_check import check as check_source_update, update_instructions

HOST_DIR = Path(__file__).resolve().parent
PACKAGED_BIN = HOST_DIR.parent / "accordcode"
BIN = os.environ.get("ACCORDCODE_BIN", str(PACKAGED_BIN))
DATA = Path(os.getenv("XDG_DATA_HOME", Path.home() / ".local/share"))
ICON = Path(__file__).resolve().parent.parent / "assets/accordcode-logo.png"


def error(parent, message):
    dialog = Gtk.MessageDialog(transient_for=parent, modal=True, text=message,
                               message_type=Gtk.MessageType.ERROR, buttons=Gtk.ButtonsType.CLOSE)
    dialog.run()
    dialog.destroy()


def settings(parent, storage, open_clients=None, new=False):
    command = [BIN, "connections", storage]
    try:
        profiles = json.loads(subprocess.check_output(command + ["list-json"], timeout=10))
    except (OSError, ValueError, subprocess.SubprocessError):
        error(parent, "Could not read the connection store.")
        return
    dialog = Gtk.Dialog(title="Add API connection" if new else "Connections", transient_for=parent, modal=True)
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
        if new and widget is profile:
            continue
        grid.attach(Gtk.Label(label=label, xalign=0), 0, row, 1, 1)
        grid.attach(widget, 1, row, 1, 1)
    if open_clients:
        button = Gtk.Button(label="Installed clients…")
        button.set_tooltip_text("Use Codex CLI, Claude Code or OpenCode with its own account.")
        button.connect("clicked", lambda *_: dialog.response(Gtk.ResponseType.APPLY))
        grid.attach(button, 1, len(fields), 1, 1)

    def select(combo):
        ident = combo.get_active_id()
        selected = next((item for item in profiles["connections"] if item["id"] == ident), None)
        for _, field in fields[1:]:
            field.set_sensitive(selected is None)
        name.set_text(selected["name"] if selected else "")
        endpoint.set_text(selected["base_url"] if selected else "")
        models.set_text(", ".join(selected["model_ids"]) if selected else "")
        if selected:
            protocol.set_active_id(selected["protocol"])
        key.set_text("")

    profile.connect("changed", select)
    if not new:
        profile.set_active_id(profiles["active_id"] or "")
    dialog.show_all()
    while (response := dialog.run()) == Gtk.ResponseType.OK:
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
            parent.get_child().evaluate_javascript(
                'window.dispatchEvent(new Event("accordcode:connections-changed"))',
                -1, None, None, None, None, None)
            break
        except (OSError, subprocess.SubprocessError):
            error(dialog, "Could not activate the connection. Check the endpoint, models and unlocked keyring.")
        finally:
            key.set_text("")
    dialog.destroy()
    if open_clients and response == Gtk.ResponseType.APPLY:
        open_clients()


class Desktop:
    def __init__(self, args):
        self.args = args
        self.servers = {}
        self.host_grants = {}
        self.windows = {}
        self.client_windows = {}
        self.checking_update = False
        self.tray = Indicator.Indicator.new("accordcode", str(ICON) if ICON.exists() else "accordcode",
                                           Indicator.IndicatorCategory.APPLICATION_STATUS)
        menu = Gtk.Menu()
        for label, action in [("Show AccordCode", self.show), ("New window", self.new),
                              ("Open project…", self.choose), ("Installed clients…", self.tray_clients),
                              ("Check for updates", self.check_updates),
                              ("Quit", Gtk.main_quit)]:
            item = Gtk.MenuItem(label=label)
            item.connect("activate", lambda _, callback=action: callback())
            menu.append(item)
        menu.show_all()
        self.tray.set_menu(menu)
        self.tray.set_status(Indicator.IndicatorStatus.ACTIVE)

    def choose(self, parent=None):
        if parent is None and self.windows:
            parent = next((w for w in self.windows if w.is_active()), next(reversed(self.windows)))
        current = self.windows.get(parent) or Path.home()
        dialog = Gtk.Dialog(title="Open project", transient_for=parent, modal=True,
                            destroy_with_parent=True, use_header_bar=True)
        dialog.set_resizable(True)
        dialog.set_default_size(520, 370)
        dialog.set_position(Gtk.WindowPosition.CENTER_ON_PARENT if parent else Gtk.WindowPosition.CENTER)
        dialog.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Open project", Gtk.ResponseType.OK)
        dialog.set_default_response(Gtk.ResponseType.OK)
        content = dialog.get_content_area()
        content.set_border_width(14)
        content.set_spacing(10)

        # A compact folder-only navigator. No system file chooser's remembered
        # geometry or large sidebar; typing a path or navigating both work.
        path_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
        up = Gtk.Button.new_from_icon_name("go-up-symbolic", Gtk.IconSize.BUTTON)
        up.set_tooltip_text("Parent folder")
        home = Gtk.Button.new_from_icon_name("go-home-symbolic", Gtk.IconSize.BUTTON)
        home.set_tooltip_text("Home")
        location = Gtk.Entry(placeholder_text="Workspace folder path")
        location.set_hexpand(True)
        go = Gtk.Button(label="Go")
        for widget in (up, home, location, go):
            path_row.pack_start(widget, widget is location, widget is location, 0)
        content.pack_start(path_row, False, False, 0)
        folders = Gtk.ListStore(str, str)
        listing = Gtk.TreeView(model=folders, headers_visible=False, enable_search=True)
        listing.append_column(Gtk.TreeViewColumn("Folders", Gtk.CellRendererPixbuf(), icon_name=0))
        listing.append_column(Gtk.TreeViewColumn("Name", Gtk.CellRendererText(), text=1))
        scroll = Gtk.ScrolledWindow()
        scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scroll.set_vexpand(True)
        scroll.add(listing)
        content.pack_start(scroll, True, True, 0)
        footer = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        note = Gtk.Label(xalign=0, wrap=True)
        hidden = Gtk.CheckButton(label="Hidden folders")
        footer.pack_start(note, True, True, 0)
        footer.pack_end(hidden, False, False, 0)
        content.pack_start(footer, False, False, 0)
        host_environment = Gtk.CheckButton(label="Allow this workspace to use my SSH agent and SSH configuration")
        host_environment.set_tooltip_text("Local owner only. Gives shell commands access to your SSH signing socket; leave off for untrusted projects.")
        host_environment.set_active(self.args.host_environment and self.args.sandbox == "workspace-write")
        host_environment.set_sensitive(self.args.sandbox == "workspace-write")
        content.pack_start(host_environment, False, False, 0)

        def navigate(raw):
            nonlocal current
            try:
                folder = Path(raw).expanduser()
                if not folder.is_absolute():
                    folder = current / folder
                folder = folder.resolve(strict=True)
                if not folder.is_dir():
                    raise OSError
                current = folder
            except (OSError, RuntimeError, ValueError):
                note.set_text("That folder is unavailable.")
                return
            location.set_text(str(current))
            folders.clear()
            names = []
            try:
                with os.scandir(current) as entries:
                    for entry in entries:
                        if (hidden.get_active() or not entry.name.startswith(".")) and entry.is_dir(follow_symlinks=True):
                            names.append(entry.name)
                            if len(names) > 2000:
                                break
                for name in sorted(names[:2000], key=str.casefold):
                    folders.append(["folder-symbolic", name])
                note.set_text("Enter a path or double-click a folder." if len(names) <= 2000
                              else "Showing first 2,000 folders. Enter a path.")
            except OSError:
                note.set_text("Cannot list folders here. Enter a different path.")
            up.set_sensitive(current.parent != current)

        def open_row(tree, tree_path, column):
            navigate(current / folders[tree_path][1])

        def select_row(selection):
            model, row = selection.get_selected()
            if row is not None:
                location.set_text(str(current / model[row][1]))

        listing.get_selection().connect("changed", select_row)
        listing.connect("row-activated", open_row)
        up.connect("clicked", lambda *_: navigate(current.parent))
        home.connect("clicked", lambda *_: navigate(Path.home()))
        go.connect("clicked", lambda *_: navigate(location.get_text()))
        location.connect("activate", lambda *_: navigate(location.get_text()))
        hidden.connect("toggled", lambda *_: navigate(current))
        navigate(current if current.is_dir() else Path.home())
        dialog.show_all()
        chosen = None
        while dialog.run() == Gtk.ResponseType.OK:
            try:
                candidate = Path(location.get_text()).expanduser()
                candidate = (current / candidate).resolve(strict=True)
                if not candidate.is_dir():
                    raise OSError
                chosen = candidate
                break
            except (OSError, RuntimeError, ValueError):
                note.set_text("Choose an existing directory before opening.")
        allow_host = host_environment.get_active() and self.args.sandbox == "workspace-write"
        dialog.destroy()
        if chosen is not None:
            self.new(chosen, host_environment=allow_host)

    def show(self):
        if not self.windows:
            self.choose()
        else:
            for window in list(self.windows):
                window.present()

    def start(self, folder, host_environment=False):
        argv = [BIN, "serve", "--cwd", folder, "--storage", self.args.storage,
                "--host", "127.0.0.1", "--port", "0", "--sandbox", self.args.sandbox, "--desktop-environment"]
        if host_environment and self.args.sandbox == "workspace-write":
            argv.append("--host-environment")
        proc = subprocess.Popen(argv,
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True,
                                env={k: v for k, v in os.environ.items() if k != "ACCORDCODE_API_TOKEN"})
        try:
            url, token = read_bootstrap(proc.stdout)
            self.servers[folder] = proc, url, token, WebKit2.WebContext.new_ephemeral()
            self.host_grants[folder] = bool(host_environment and self.args.sandbox == "workspace-write")
        except BaseException:
            stop_process(proc)
            proc.stdout.close()
            raise

    def new(self, folder=None, resume="", host_environment=None):
        if folder is None:
            if not self.windows:
                return self.choose()
            folder = list(self.windows.values())[-1]
        folder = folder.resolve()
        if (host_environment is not None and folder in self.servers and self.servers[folder][0].poll() is None
                and bool(host_environment) != self.host_grants.get(folder, False)):
            error(None, "SSH access is fixed for the running workspace. Close its windows or quit AccordCode from the tray before reopening with a different grant.")
            return
        if folder not in self.servers or self.servers[folder][0].poll() is not None:
            try:
                self.start(folder, self.args.host_environment if host_environment is None else host_environment)
            except OSError:
                error(None, "Cannot start AccordCode. Check the workspace and connection storage.")
                return
        proc, origin, token, context = self.servers[folder]
        window = Gtk.Window(title=f"AccordCode 0.0.1  ·  {folder.name}")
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

    def tray_clients(self):
        if self.windows:
            window = next((w for w in self.windows if w.is_active()), next(reversed(self.windows)))
            window.present()
            self.clients(window)

    def clients(self, window):
        if window not in self.windows:
            return
        if window in self.client_windows:
            self.client_windows[window].present()
            return
        panel = ClientWindow(window, BIN, self.args.storage, self.windows[window], self.args.sandbox)
        self.client_windows[window] = panel
        panel.connect("destroy", lambda *_: self.client_windows.pop(window, None))

    def open_recent(self, window, action, session_id):
        # Resolve only stored session IDs, never a path supplied by the WebView.
        if window not in self.windows:
            return
        proc, origin, token, _ = self.servers[self.windows[window]]
        client = HTTPConnection(origin.removeprefix("http://"), timeout=3)
        try:
            if proc.poll() is not None:
                raise OSError
            if not re.fullmatch(r"[a-zA-Z0-9_][a-zA-Z0-9_-]{0,127}", session_id):
                raise ValueError
            client.request("GET", "/api/v1/sessions/" + session_id,
                           headers={"Authorization": f"Bearer {token}"})
            response = client.getresponse()
            if response.status != 200:
                raise OSError
            detail = json.load(response)
            if detail["id"] != session_id:
                raise ValueError
            folder = Path(detail["cwd"])
            if not folder.is_absolute() or not folder.is_dir() or folder.resolve() != folder:
                raise OSError
        except (HTTPException, OSError, ValueError, KeyError, TypeError, StopIteration):
            error(window, "The saved workspace is unavailable. Open its folder manually.")
            return
        finally:
            client.close()
        self.new(folder, session_id if action == "resume" else "")

    def check_updates(self, parent=None):
        if self.checking_update:
            return
        if parent is None and self.windows:
            parent = next((w for w in self.windows if w.is_active()), next(reversed(self.windows)))
        self.checking_update = True

        def show_result(result):
            self.checking_update = False
            if parent not in self.windows:
                window = next(iter(self.windows), None)
            else:
                window = parent
            if result is None:
                error(window, "Could not check for updates. Verify your Internet connection and try again.")
                return False
            current, latest, available = result
            dialog = Gtk.MessageDialog(transient_for=window, modal=True,
                text="Update available" if available else "AccordCode is up to date",
                message_type=Gtk.MessageType.INFO, buttons=Gtk.ButtonsType.CLOSE)
            instructions, command = update_instructions(HOST_DIR.parent)
            dialog.format_secondary_text(f"Installed: {current}\nLatest source: {latest}" +
                (f"\n\n{instructions}" if available else ""))
            if available and command:
                dialog.add_button("Copy update command", Gtk.ResponseType.APPLY)
            if dialog.run() == Gtk.ResponseType.APPLY and command:
                Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_text(command, -1)
            dialog.destroy()
            return False

        def work():
            try:
                result = check_source_update(BIN)
            except (OSError, ValueError, subprocess.SubprocessError):
                result = None
            GLib.idle_add(show_result, result)
        threading.Thread(target=work, daemon=True).start()

    @staticmethod
    def open_settings(window):
        window.get_child().evaluate_javascript(
            'document.getElementById("settings-open")?.click()', -1, None, None,
            None, None, None)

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
                       "accordcode://settings": lambda: self.open_settings(window),
                       "accordcode://check-updates": lambda: self.check_updates(window),
                       "accordcode://connections/new": lambda: settings(window, self.args.storage, new=True),
                       "accordcode://connections": lambda: settings(window, self.args.storage,
                                                                     lambda: self.clients(window)),
                       "accordcode://clients": lambda: self.clients(window),
                       "accordcode://project": lambda: self.choose(window)}
            callback = actions.get(uri.rstrip("/"))
            if callback:
                GLib.idle_add(callback)
        return True

    def shortcut(self, window, event):
        if event.state & Gdk.ModifierType.CONTROL_MASK:
            action = {Gdk.KEY_N: lambda: self.new(self.windows[window]), Gdk.KEY_o: lambda: self.choose(window),
                      Gdk.KEY_w: window.close, Gdk.KEY_q: Gtk.main_quit,
                      Gdk.KEY_comma: lambda: self.open_settings(window)}.get(event.keyval)
            if action:
                action()
                return True
        return False

    def close(self, window, event):
        if len(self.windows) == 1:
            window.hide()
            return True
        folder = self.windows.pop(window)
        if folder not in self.windows.values():
            self.host_grants.pop(folder, None)
            proc, *_ = self.servers.pop(folder)
            stop_process(proc)
            proc.stdout.close()
        return False

    def stop(self):
        for panel in list(self.client_windows.values()):
            panel.destroy()
        for proc, *_ in self.servers.values():
            stop_process(proc)
            proc.stdout.close()
        self.servers.clear()
        self.host_grants.clear()


def main():
    parser = argparse.ArgumentParser()
    desktop = Path.home() / "Desktop"
    parser.add_argument("--cwd", type=Path, default=desktop if desktop.is_dir() else None)
    parser.add_argument("--storage", type=Path, default=os.getenv("ACCORDCODE_STORAGE", DATA / "accordcode/connections"))
    parser.add_argument("--sandbox", choices=["workspace-write", "read-only"], default="workspace-write")
    parser.add_argument("--host-environment", action="store_true", help="Opt in to the local SSH agent and user SSH configuration for opened workspaces")
    parser.add_argument("--version", action="store_true", help="Show the matched engine version and source revision")
    args = parser.parse_args()
    if args.version:
        try:
            version = subprocess.check_output([BIN, "--version"], text=True, timeout=10).strip()
        except (OSError, subprocess.SubprocessError):
            parser.exit(1, "Cannot find the matching AccordCode engine. Run the installer again.\n")
        revision = HOST_DIR.parent / "revision"
        if revision.is_file():
            version += " (" + revision.read_text().strip()[:40] + ")"
        print(f"AccordCode Desktop · {version}")
        return
    args.storage = args.storage.resolve()
    args.storage.mkdir(mode=0o700, parents=True, exist_ok=True)
    GLib.set_prgname("accordcode")
    gtk_settings = Gtk.Settings.get_default()
    if gtk_settings is None:
        parser.exit(1, "AccordCode Desktop needs a running X11 or Wayland session.\n")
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
