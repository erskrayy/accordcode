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
import time
from urllib.parse import quote, urlsplit

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
gi.require_version("AyatanaAppIndicator3", "0.1")
from gi.repository import AyatanaAppIndicator3 as Indicator, Gdk, GLib, Gtk, WebKit2
try:
    gi.require_version("GLibUnix", "2.0")
    from gi.repository import GLibUnix
except (ImportError, ValueError):
    GLibUnix = None

# In isolated mode, trust only modules shipped beside this host, never the
# selected project directory or PYTHONPATH.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_clients import ClientWindow
from native_rpc import (read_bootstrap, stop_process, openrouter_request,
                        pending_oauth_id, parse_openrouter_begin, valid_oauth_code)
from update_check import check as check_release_update, update_instructions
from release_client import TrustNotProvisioned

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


def connection_request(origin, token, method="GET", ident=None, payload=None):
    """Authenticated native-only loopback request. Never return credentials."""
    match = re.fullmatch(r"http://127\.0\.0\.1:([0-9]{1,5})", origin)
    if (not match or not 1 <= int(match[1]) <= 65535
            or not re.fullmatch(r"[A-Fa-f0-9]{32,128}", token)):
        raise ValueError("Invalid local connection endpoint")
    path = "/api/v1/desktop/connections"
    expected = 200
    if ident is not None:
        if not re.fullmatch(r"[A-Za-z0-9_-]{1,128}", ident):
            raise ValueError("Invalid profile ID")
        path += "/" + ident
        if method == "POST":
            path += "/activate"
        elif method != "PUT":
            raise ValueError("Invalid profile action")
    elif method == "POST":
        expected = 201
    elif method != "GET":
        raise ValueError("Invalid profile action")
    body = json.dumps(payload).encode() if payload is not None else None
    if body is not None and len(body) > 20 * 1024:
        raise ValueError("Connection form is too large")
    client = HTTPConnection("127.0.0.1", int(match[1]), timeout=15)
    try:
        client.request(method, path, body=body, headers={
            "Authorization": "Bearer " + token, "Content-Type": "application/json"})
        response = client.getresponse()
        if response.status != expected:
            raise OSError("Connection request failed")
        raw = response.read(256 * 1024 + 1)
        if len(raw) > 256 * 1024:
            raise ValueError("Invalid connection response")
        data = json.loads(raw)
        if not isinstance(data, dict):
            raise ValueError("Invalid connection response")
        return data
    finally:
        client.close()


def endpoint_origin(value):
    url = urlsplit(value)
    if url.scheme not in ("https", "http") or not url.hostname or url.username is not None or url.password is not None:
        raise ValueError("Invalid endpoint")
    return url.scheme, url.hostname.lower(), url.port or (443 if url.scheme == "https" else 80)


def settings(parent, origin, token, open_clients=None, new=False, on_changed=None):
    try:
        profiles = connection_request(origin, token)
    except (OSError, ValueError, HTTPException):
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
    protocol = Gtk.ComboBoxText()
    for slug, title in (
            ("open_ai_chat_completions", "OpenAI Chat Completions"),
            ("open_ai_responses", "OpenAI Responses"),
            ("anthropic_messages", "Anthropic Messages")):
        protocol.append(slug, title)
    protocol.set_active(0)
    name, endpoint, models, key = [Gtk.Entry(width_chars=38) for _ in range(4)]
    name.set_max_length(120)
    endpoint.set_max_length(2048)
    key.set_max_length(4096)
    endpoint.set_placeholder_text("https://…")
    models.set_placeholder_text("Comma-separated, default first")
    key.set_visibility(False)
    key.set_input_purpose(Gtk.InputPurpose.PASSWORD)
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

    def selected_profile():
        return next((item for item in profiles["connections"] if item["id"] == profile.get_active_id()), None)

    def select(_combo):
        selected = selected_profile()
        editable = selected is None or selected.get("editable") is True
        for _, field in fields[1:]:
            field.set_sensitive(editable)
        name.set_text(selected["name"] if selected else "")
        endpoint.set_text(selected["base_url"] if selected else "")
        models.set_text(", ".join(selected["model_ids"]) if selected else "")
        protocol.set_active_id(selected["protocol"]) if selected else protocol.set_active(0)
        key.set_text("")
        key.set_placeholder_text("Leave blank to keep saved key" if selected and editable
                                 else "Not editable" if selected else "Stored in the OS keyring")
        key.set_tooltip_text("Changing the provider origin requires a new key." if selected and editable else None)
        dialog.get_widget_for_response(Gtk.ResponseType.OK).set_label(
            "Activate" if selected and not editable else "Save and activate")

    profile.connect("changed", select)
    if new or not profiles.get("active_connection") or not profile.set_active_id(profiles["active_connection"]):
        profile.set_active(0)
    select(profile)
    dialog.show_all()
    try:
        while (response := dialog.run()) == Gtk.ResponseType.OK:
            selected = selected_profile()
            ident = selected["id"] if selected else None
            try:
                if selected and selected.get("editable") is not True:
                    saved = connection_request(origin, token, "POST", ident)
                else:
                    payload = {"name": name.get_text().strip(),
                               "base_url": endpoint.get_text().strip(),
                               "protocol": protocol.get_active_id(),
                               "model_ids": [model.strip() for model in models.get_text().split(",")]}
                    if (not all(payload.values()) or not 1 <= len(payload["model_ids"]) <= 32
                            or not all(payload["model_ids"])):
                        error(dialog, "Enter a name, endpoint, protocol and 1–32 model IDs.")
                        continue
                    proposed = endpoint_origin(payload["base_url"])
                    if key.get_text():
                        payload["api_key"] = key.get_text()
                    elif not selected or endpoint_origin(selected["base_url"]) != proposed:
                        error(dialog, "Enter a new API key when changing the provider origin." if selected
                              else "Enter an API key to add this connection.")
                        continue
                    saved = connection_request(origin, token, "PUT" if ident else "POST", ident, payload)
                if saved.get("active") is not True or saved.get("cleanup_pending") is True:
                    error(dialog, "Connection saved, but activation or secure-store cleanup needs attention. Review your saved connections.")
                if on_changed is not None:
                    on_changed()
                else:
                    parent.get_child().evaluate_javascript(
                        'window.dispatchEvent(new Event("accordcode:connections-changed"))',
                        -1, None, None, None, None, None)
                break
            except (OSError, HTTPException, ValueError):
                error(dialog, "Could not save or activate the connection. Check the endpoint, models and unlocked keyring, then review saved connections before retrying.")
            finally:
                key.set_text("")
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
        self.full_grants = {}
        self.windows = {}
        self.client_windows = {}
        self.checking_update = False
        self.oauth_busy = False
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
        full_access = Gtk.CheckButton(label="Full access to my Linux files and network (local owner only)")
        full_access.set_sensitive(self.args.sandbox == "workspace-write")
        full_access.set_tooltip_text("Off by default. Safe local edits and limited inspection need no prompt; unknown, sensitive, destructive and outside-project actions require one-time approval. No sudo; paired devices disabled.")
        content.pack_start(full_access, False, False, 0)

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
        allow_full = full_access.get_active() and self.args.sandbox == "workspace-write"
        dialog.destroy()
        if chosen is not None:
            self.new(chosen, host_environment=allow_host, full_access=allow_full, parent=parent)

    def show(self):
        if not self.windows:
            self.choose()
        else:
            for window in list(self.windows):
                window.present()

    def confirm_full_access(self, parent):
        warning = Gtk.MessageDialog(transient_for=parent, modal=True,
            message_type=Gtk.MessageType.WARNING, buttons=Gtk.ButtonsType.NONE,
            text="Allow full Linux user access?")
        warning.format_secondary_text(
            "The agent can access or change all files readable/writable by your Linux account, "
            "and use the network, including SSH. Safe local edits and limited read-only inspection run directly. Unknown commands, destructive actions, sensitive paths, and access outside the project require one-time approval. "
            "No root escalation. Paired devices are disabled and full-access history is kept separately. "
            "Quit AccordCode from the tray and reopen without this option to revoke.")
        warning.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Enable full access", Gtk.ResponseType.OK)
        warning.set_default_response(Gtk.ResponseType.CANCEL)
        response = warning.run()
        warning.destroy()
        return response == Gtk.ResponseType.OK

    def start(self, folder, host_environment=False, full_access=False):
        argv = [BIN, "serve", "--cwd", folder, "--storage", self.args.storage,
                "--host", "127.0.0.1", "--port", "0", "--desktop-environment"]
        argv += ["--full-access"] if full_access else ["--sandbox", self.args.sandbox]
        if host_environment and self.args.sandbox == "workspace-write":
            argv.append("--host-environment")
        proc = subprocess.Popen(argv,
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True,
                                env={k: v for k, v in os.environ.items() if k != "ACCORDCODE_API_TOKEN"})
        try:
            url, token = read_bootstrap(proc.stdout)
            self.servers[folder] = proc, url, token, WebKit2.WebContext.new_ephemeral()
            self.host_grants[folder] = bool(host_environment and self.args.sandbox == "workspace-write")
            self.full_grants[folder] = bool(full_access)
        except BaseException:
            stop_process(proc)
            proc.stdout.close()
            raise

    def new(self, folder=None, resume="", host_environment=None, full_access=None, parent=None):
        if folder is None:
            if not self.windows:
                return self.choose()
            folder = list(self.windows.values())[-1]
        folder = folder.resolve()
        active = folder in self.servers and self.servers[folder][0].poll() is None
        if active and full_access is not None and bool(full_access) != self.full_grants.get(folder, False):
            error(parent, "Access is fixed for a running workspace. Quit AccordCode from the tray before reopening with a different access scope.")
            return
        if (host_environment is not None and folder in self.servers and self.servers[folder][0].poll() is None
                and bool(host_environment) != self.host_grants.get(folder, False)):
            error(None, "SSH access is fixed for the running workspace. Close its windows or quit AccordCode from the tray before reopening with a different grant.")
            return
        if folder not in self.servers or self.servers[folder][0].poll() is not None:
            try:
                allow_full = bool(getattr(self.args, "full_access", False) if full_access is None else full_access)
                if allow_full and (self.args.sandbox != "workspace-write" or not self.confirm_full_access(parent)):
                    return
                self.start(folder, getattr(self.args, "host_environment", False) if host_environment is None else host_environment, allow_full)
            except OSError:
                error(None, "Cannot start AccordCode. Check the workspace and connection storage.")
                return
        proc, origin, token, context = self.servers[folder]
        access_label = "  ·  Full access" if self.full_grants.get(folder, False) else ""
        window = Gtk.Window(title=f"AccordCode 0.0.1  ·  {folder.name}{access_label}")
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

    def connection_settings(self, window, new=False):
        if window not in self.windows:
            return
        proc, origin, token, _ = self.servers[self.windows[window]]
        if proc.poll() is not None:
            error(window, "The local workspace is not running.")
            return
        settings(window, origin, token, None if new else lambda: self.clients(window),
                 new=new, on_changed=self.connections_changed)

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

        def show_result(result, failure=None):
            self.checking_update = False
            if parent not in self.windows:
                window = next(iter(self.windows), None)
            else:
                window = parent
            if result is None:
                error(window, failure or "Update could not be verified. No changes were made.")
                return False
            titles = {
                "newer": "Update available", "current": "AccordCode is up to date",
                "different_build": "Official release differs from installed build",
                "ahead": "Installed version is newer than the official release",
                "unknown_revision": "Release version matches; installed revision unknown",
            }
            dialog = Gtk.MessageDialog(transient_for=window, modal=True,
                text=titles[result.status], message_type=Gtk.MessageType.INFO,
                buttons=Gtk.ButtonsType.CLOSE)
            instructions, command = update_instructions(HOST_DIR.parent)
            detail = (f"Installed: {result.current} ({(result.current_revision or 'unknown')[:12]})\n"
                      f"Official release: {result.latest} ({result.latest_revision[:12]})")
            if result.status == "different_build":
                detail += "\n\nThe revisions differ. The official build may be older than your local or QA build."
            if result.can_install:
                detail += f"\n\n{instructions}"
            dialog.format_secondary_text(detail)
            if result.can_install and command:
                dialog.add_button("Copy update command", Gtk.ResponseType.APPLY)
            if dialog.run() == Gtk.ResponseType.APPLY and result.can_install and command:
                Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_text(command, -1)
            dialog.destroy()
            return False

        def work():
            try:
                result = check_release_update(BIN, HOST_DIR.parent)
            except TrustNotProvisioned:
                GLib.idle_add(show_result, None, "Signed release updates are not configured yet.")
                return
            except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError):
                result = None
            GLib.idle_add(show_result, result)
        threading.Thread(target=work, daemon=True).start()

    def connections_changed(self):
        # All windows share the connection store. Keep each session's model;
        # the Web UI refreshes its catalog without selecting for the user.
        for window in list(self.windows):
            view = window.get_child()
            if view is not None:
                view.evaluate_javascript(
                    'window.dispatchEvent(new Event("accordcode:connections-changed"))',
                    -1, None, None, None, None, None)

    def open_oauth(self, window):
        # Native UI; the authorization code never enters the WebKit origin.
        if window not in self.windows:
            return False
        if self.oauth_busy:
            error(window, "An OpenRouter sign-in is already in progress.")
            return False
        folder = self.windows[window]
        proc, origin, token, _ = self.servers[folder]
        if proc.poll() is not None:
            error(window, "Local engine is not running.")
            return False
        self.oauth_busy = True

        def alive():
            return (window in self.windows and self.windows[window] == folder
                    and self.servers.get(folder, (None,))[0] is proc and proc.poll() is None)

        def call(action, payload):
            return openrouter_request(origin, token, action, payload)

        def fail(message, refresh=False):
            self.oauth_busy = False
            if refresh:
                self.connections_changed()
            if alive():
                error(window, message)
            return False

        def release():
            self.oauth_busy = False
            return False

        def cancel(ident):
            # Cancel only this particular pending attempt, not a later login.
            try:
                call("cancel", {"id": ident})
            except (OSError, ValueError, HTTPException, TypeError):
                pass
            GLib.idle_add(release)

        dialog = Gtk.Dialog(title="Sign in with OpenRouter", transient_for=window,
                            modal=True, destroy_with_parent=True)
        dialog.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Continue", Gtk.ResponseType.OK)
        dialog.set_default_response(Gtk.ResponseType.OK)
        box = dialog.get_content_area()
        box.set_spacing(12)
        box.set_border_width(18)
        name = Gtk.Entry(text="OpenRouter", placeholder_text="Connection name", max_length=120,
                         activates_default=True)
        models = Gtk.Entry(placeholder_text="Model IDs, comma-separated", max_length=8192,
                           activates_default=True)
        note = Gtk.Label(xalign=0, wrap=True)
        note.set_max_width_chars(55)
        box.add(Gtk.Label(label="OpenRouter account · your own credits", xalign=0))
        box.add(name)
        box.add(models)
        box.add(note)
        dialog.show_all()
        payload = None
        while dialog.run() == Gtk.ResponseType.OK:
            label = name.get_text().strip()
            ids = [v.strip() for v in models.get_text().split(",") if v.strip()]
            bounded = lambda v, n: bool(v) and len(v.encode("utf-8")) <= n and not any(
                ord(char) < 32 or 127 <= ord(char) <= 159 for char in v)
            if bounded(label, 120) and 1 <= len(ids) <= 32 and all(bounded(v, 256) for v in ids):
                payload = {"name": label, "model_ids": list(dict.fromkeys(ids))}
                break
            note.set_text("Enter a connection name and 1–32 valid model IDs.")
        dialog.destroy()
        if payload is None or not alive():
            return release()

        def begin():
            data = None
            try:
                data = call("begin", payload)
                ident, url, expires = parse_openrouter_begin(data)
                GLib.idle_add(show_code, ident, url, time.monotonic() + expires)
            except (OSError, ValueError, HTTPException, KeyError, TypeError):
                # If we have a valid ID but malformed browser parameters, close
                # that attempt without ever opening the malformed URL.
                if isinstance(data, dict) and pending_oauth_id(data.get("id")):
                    try:
                        call("cancel", {"id": data["id"]})
                    except (OSError, ValueError, HTTPException, TypeError):
                        pass
                GLib.idle_add(fail, "Could not start OpenRouter sign-in.")

        def show_code(ident, url, deadline):
            if not alive() or time.monotonic() >= deadline:
                threading.Thread(target=cancel, args=(ident,), daemon=True).start()
                return False
            prompt = Gtk.Dialog(title="OpenRouter authorization", transient_for=window,
                                modal=True, destroy_with_parent=True)
            prompt.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Connect", Gtk.ResponseType.OK)
            prompt.set_default_response(Gtk.ResponseType.OK)
            content = prompt.get_content_area()
            content.set_border_width(18)
            content.set_spacing(12)
            text = Gtk.Label(label="Authorize in your browser, then enter the one-time code.",
                             xalign=0, wrap=True)
            text.set_max_width_chars(55)
            content.add(text)
            launch = Gtk.Button(label="Open OpenRouter")
            def launch_browser(*_):
                if time.monotonic() >= deadline:
                    return
                try:
                    if not Gtk.show_uri_on_window(prompt, url, Gdk.CURRENT_TIME):
                        error(prompt, "Could not open your browser.")
                except GLib.Error:
                    error(prompt, "Could not open your browser.")
            launch.connect("clicked", launch_browser)
            content.add(launch)
            code = Gtk.Entry(visibility=False, placeholder_text="Authorization code",
                             max_length=4096, activates_default=True)
            code.set_input_purpose(Gtk.InputPurpose.PASSWORD)
            content.add(code)
            timer_text = Gtk.Label(xalign=0)
            content.add(timer_text)
            def update_prompt(*_):
                remaining = max(0, int(deadline - time.monotonic() + 0.999))
                prompt.set_response_sensitive(Gtk.ResponseType.OK,
                                              remaining > 0 and valid_oauth_code(code.get_text().strip()))
                launch.set_sensitive(remaining > 0)
                timer_text.set_text(f"Code expires in {remaining // 60}:{remaining % 60:02d}"
                                    if remaining else "Sign-in expired. Cancel and start again.")
                return True
            code.connect("changed", update_prompt)
            prompt.show_all()
            update_prompt()
            tick = GLib.timeout_add_seconds(1, update_prompt)
            response = prompt.run()
            value = code.get_text().strip()
            code.set_text("")
            GLib.source_remove(tick)
            prompt.destroy()
            if (response == Gtk.ResponseType.OK and alive() and time.monotonic() < deadline
                    and valid_oauth_code(value)):
                threading.Thread(target=finish, args=(ident, value), daemon=True).start()
            else:
                threading.Thread(target=cancel, args=(ident,), daemon=True).start()
            return False

        def finish(ident, value):
            try:
                result = call("finish", {"id": ident, "code": value})
                GLib.idle_add(completed, result["cleanup_pending"])
            except (OSError, ValueError, HTTPException, KeyError, TypeError):
                # Exchange may already have succeeded. Refresh local metadata;
                # no blind retry or API-key exchange for an uncertain outcome.
                GLib.idle_add(fail, "Sign-in failed or expired. Check your saved connections and OpenRouter keys before repeating.", True)

        def completed(cleanup_pending):
            self.oauth_busy = False
            self.connections_changed()
            if alive():
                dialog = Gtk.MessageDialog(transient_for=window, modal=True,
                    text="OpenRouter connection saved.", buttons=Gtk.ButtonsType.OK)
                detail = "Choose it in the model menu or Connections settings."
                if cleanup_pending:
                    detail += "\nSecure-store cleanup is pending. Review your saved connections."
                dialog.format_secondary_text(detail)
                dialog.run()
                dialog.destroy()
            return False

        threading.Thread(target=begin, daemon=True).start()
        return False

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
                       "accordcode://connections/new": lambda: self.connection_settings(window, new=True),
                       "accordcode://connections/oauth": lambda: self.open_oauth(window),
                       "accordcode://connections": lambda: self.connection_settings(window),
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
            self.full_grants.pop(folder, None)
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
        self.full_grants.clear()


def main():
    parser = argparse.ArgumentParser()
    desktop = Path.home() / "Desktop"
    parser.add_argument("--cwd", type=Path, default=desktop if desktop.is_dir() else None)
    parser.add_argument("--storage", type=Path, default=os.getenv("ACCORDCODE_STORAGE", DATA / "accordcode/connections"))
    parser.add_argument("--sandbox", choices=["workspace-write", "read-only"], default="workspace-write")
    parser.add_argument("--full-access", action="store_true", help="Show owner confirmation for full user file/network access (paired devices disabled, no sudo)")
    parser.add_argument("--host-environment", action="store_true", help="Opt in to the local SSH agent and user SSH configuration for opened workspaces")
    parser.add_argument("--version", action="store_true", help="Show the matched engine version and source revision")
    args = parser.parse_args()
    if args.full_access and args.sandbox != "workspace-write":
        parser.error("--full-access conflicts with read-only sandbox")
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
    add_unix_signal = getattr(GLibUnix, "signal_add", None) or GLib.unix_signal_add
    for sig in (signal.SIGTERM, signal.SIGINT):
        add_unix_signal(GLib.PRIORITY_DEFAULT, sig, Gtk.main_quit)
    try:
        app.new(args.cwd)
        if app.windows:
            Gtk.main()
    finally:
        app.stop()


if __name__ == "__main__":
    main()
