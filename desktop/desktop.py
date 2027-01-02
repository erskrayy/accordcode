#!/usr/bin/python3 -I
"""GTK host for AccordCode's authenticated, embedded workspace UI."""
import argparse
import hashlib
import fcntl
import stat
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
from gi.repository import AyatanaAppIndicator3 as Indicator, Gdk, Gio, GLib, Gtk, Pango, WebKit2
try:
    gi.require_version("GLibUnix", "2.0")
    from gi.repository import GLibUnix
except (ImportError, ValueError):
    GLibUnix = None

# In isolated mode, trust only modules shipped beside this host, never the
# selected project directory or PYTHONPATH.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_clients import ClientWindow, native_class, native_primary, native_section, style_native
from native_rpc import (read_bootstrap, stop_process, openrouter_request,
                        pending_oauth_id, parse_openrouter_begin, valid_oauth_code,
                        plan_profile_id, parse_chatgpt_begin, chatgpt_request, discover_connection_models,
                        VoiceSession, voice_event_script, VOICE_SETUP, install_voice_model,
                        NotificationTracker, notification_snapshot, notification_capabilities,
                        play_notification_sound, open_notification_settings,
                        mcp_native_command, discover_mcp_oauth, discover_mcp_issuer,
                        McpOAuthAttempt, McpAuthError)
from update_check import check as check_release_update, update_instructions
from release_client import TrustNotProvisioned
from browser_support import (BrowserEndpoint, browser_link_target, save_browser_link_target, public_url,
                             browser_link_script, clicked_link_url)
from browser_panel import BrowserPanel

HOST_DIR = Path(__file__).resolve().parent
PACKAGED_BIN = HOST_DIR.parent / "accordcode"
BIN = os.environ.get("ACCORDCODE_BIN", str(PACKAGED_BIN))
DATA = Path(os.getenv("XDG_DATA_HOME", Path.home() / ".local/share"))
ICON = Path(__file__).resolve().parent.parent / "assets/accordcode-logo.png"


def workspace_dock(window):
    """The visible workspace; hidden projects keep their own isolated docks."""
    child = window.get_child()
    return child.get_visible_child() if isinstance(child, Gtk.Stack) else child


def workspace_view(window):
    """Return only the privileged workspace view, never the isolated browser."""
    child = workspace_dock(window)
    return child.get_child1() if isinstance(child, Gtk.Paned) else child


def error(parent, message):
    dialog = Gtk.MessageDialog(transient_for=parent, modal=True, text=message,
                               message_type=Gtk.MessageType.ERROR, buttons=Gtk.ButtonsType.CLOSE)
    style_native(dialog)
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
    if (url.scheme not in ("https", "http") or not url.hostname or url.username is not None
            or url.password is not None or "?" in value or "#" in value or "\\" in value
            or any(c.isspace() or ord(c) < 32 or 127 <= ord(c) <= 159 for c in value)):
        raise ValueError("Use an HTTPS provider endpoint without credentials or query parameters.")
    if url.scheme == "http":
        import ipaddress
        try:
            loopback = ipaddress.ip_address(url.hostname).is_loopback
        except ValueError:
            loopback = url.hostname.lower() == "localhost"
        if not loopback:
            raise ValueError("Use HTTPS for non-local providers.")
    return url.scheme, url.hostname.lower(), url.port or (443 if url.scheme == "https" else 80)


# Fixed official endpoints only; a preset is a form convenience, not OAuth.
# User enters their own key in the native password field and explicitly saves.
API_PRESETS = {
    "gemini": ("Google Gemini", "https://generativelanguage.googleapis.com/v1beta/openai/", "open_ai_chat_completions", "https://aistudio.google.com/apikey"),
    "anthropic": ("Claude API", "https://api.anthropic.com/v1", "anthropic_messages", "https://platform.claude.com/settings/keys"),
    "openai": ("OpenAI API", "https://api.openai.com/v1", "open_ai_responses", "https://platform.openai.com/api-keys"),
    "deepseek": ("DeepSeek", "https://api.deepseek.com/chat/completions", "open_ai_chat_completions", "https://platform.deepseek.com/api_keys"),
}

def settings(parent, origin, token, open_clients=None, new=False, on_changed=None, preset=None):
    try:
        profiles = connection_request(origin, token)
    except (OSError, ValueError, HTTPException):
        error(parent, "Could not read the connection store.")
        return
    dialog = Gtk.Dialog(title="Add API connection" if new else "Connections", transient_for=parent,
                        modal=True, destroy_with_parent=True, use_header_bar=False)
    style_native(dialog)
    bar = Gtk.HeaderBar(title="New connection" if new else "Connections", show_close_button=True)
    dialog.set_titlebar(bar)
    dialog.set_default_size(420, 480)
    dialog.set_resizable(True)
    dialog.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Save and activate", Gtk.ResponseType.OK)
    native_primary(dialog.get_widget_for_response(Gtk.ResponseType.OK))
    dialog.set_default_response(Gtk.ResponseType.OK)
    dialog.set_response_sensitive(Gtk.ResponseType.OK, False)
    native_class(dialog.get_action_area(), "accord-footer")
    # Scrolling content is independent of the action bar, so small windows
    # retain the Save/Cancel actions while exposing all fields.
    container = dialog.get_content_area()
    container.set_border_width(0)
    body_scroll = Gtk.ScrolledWindow()
    body_scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
    body_scroll.set_min_content_height(120)
    body_scroll.set_vexpand(True)
    container.pack_start(body_scroll, True, True, 0)
    content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=7, margin=9)
    body_scroll.add(content)
    credentials, credential_body = native_section("CONNECTION")
    grid = Gtk.Grid(column_spacing=7, row_spacing=4)
    credential_body.pack_start(grid, False, False, 0)
    content.pack_start(credentials, False, False, 0)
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
    name, endpoint, models, key = [Gtk.Entry(width_chars=9) for _ in range(4)]
    name.set_max_length(120)
    endpoint.set_max_length(2048)
    key.set_max_length(4096)
    endpoint.set_placeholder_text("https://…")
    models.set_placeholder_text("Comma-separated, default first")
    key.set_visibility(False)
    key.set_input_purpose(Gtk.InputPurpose.PASSWORD)
    fields = [("Connection", profile), ("Name", name), ("Protocol", protocol),
              ("Endpoint", endpoint), ("API key", key)]
    for row, (label, widget) in enumerate(fields):
        if new and widget is profile:
            continue
        widget.set_hexpand(True)
        row_label = native_class(Gtk.Label(label=label, xalign=0), "accord-muted")
        row_label.set_mnemonic_widget(widget)
        grid.attach(row_label, 0, row, 1, 1)
        grid.attach(widget, 1, row, 1, 1)
    ua = native_class(Gtk.Label(label="AccordCode/0.0.1", xalign=0, selectable=True), "accord-muted")
    ua.set_tooltip_text("Default API User-Agent, the real AccordCode identity. Existing explicit custom headers may override it.")
    grid.attach(native_class(Gtk.Label(label="User-Agent", xalign=0), "accord-muted"), 0, len(fields), 1, 1)
    grid.attach(ua, 1, len(fields), 1, 1)

    models_panel, models_body = native_section("MODELS")
    toolbar = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
    search = Gtk.SearchEntry(placeholder_text="Search models", width_chars=9)
    search.set_hexpand(True)
    load = native_primary(Gtk.Button(label="Load models"))
    spinner = Gtk.Spinner()
    toolbar.pack_start(search, True, True, 0)
    toolbar.pack_start(spinner, False, False, 0)
    toolbar.pack_end(load, False, False, 0)
    models_body.pack_start(toolbar, False, False, 0)
    status = native_class(Gtk.Label(xalign=0, wrap=True), "accord-muted")
    status.set_max_width_chars(44)
    models_body.pack_start(status, False, False, 0)
    listing = Gtk.ListStore(bool, str, str)
    filtered = listing.filter_new()
    def visible(model, tree_iter, _data):
        query = search.get_text().strip().casefold()
        return not query or query in model[tree_iter][1].casefold() or query in model[tree_iter][2].casefold()
    filtered.set_visible_func(visible, None)
    tree = Gtk.TreeView(model=filtered, headers_visible=False, enable_search=False)
    toggle = Gtk.CellRendererToggle(activatable=True)
    tree.append_column(Gtk.TreeViewColumn("Use", toggle, active=0))
    renderer = Gtk.CellRendererText(ellipsize=Pango.EllipsizeMode.END, ypad=4, xpad=3)
    tree.append_column(Gtk.TreeViewColumn("Model", renderer, text=2))
    tree.get_column(1).set_expand(True)
    tree.set_tooltip_column(1)
    scroll = Gtk.ScrolledWindow()
    scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
    scroll.set_min_content_height(86)
    scroll.set_vexpand(True)
    scroll.add(tree)
    models_body.pack_start(scroll, True, True, 0)
    footer = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=7)
    count = native_class(Gtk.Label(xalign=0), "accord-muted")
    default = Gtk.ComboBoxText()
    default.set_hexpand(True)
    for combo in (profile, default):
        for cell in combo.get_cells():
            if isinstance(cell, Gtk.CellRendererText):
                cell.set_property("ellipsize", Pango.EllipsizeMode.END)
                cell.set_property("width-chars", 12)
                cell.set_property("max-width-chars", 28)
    footer.pack_start(count, False, False, 0)
    footer.pack_end(default, True, True, 0)
    footer.pack_end(native_class(Gtk.Label(label="Default"), "accord-muted"), False, False, 0)
    models_body.pack_start(footer, False, False, 0)
    advanced = Gtk.Expander(label="Enter model IDs manually")
    advanced.add(models)
    models_body.pack_start(advanced, False, False, 0)
    content.pack_start(models_panel, True, True, 0)
    if open_clients:
        button = Gtk.Button(label="Installed clients…")
        button.set_tooltip_text("Use Codex CLI, Claude Code or OpenCode with its own account.")
        button.connect("clicked", lambda *_: dialog.response(Gtk.ResponseType.APPLY))
        content.pack_start(button, False, False, 0)

    catalog, selected_ids = {}, []
    epoch = 0
    updating = True
    closed = False
    manual_edited = False

    def selected_profile():
        return next((item for item in profiles["connections"] if item["id"] == profile.get_active_id()), None)

    def form(require_models=False):
        selected = selected_profile()
        payload = {"name": name.get_text().strip(), "base_url": endpoint.get_text().strip(),
                   "protocol": protocol.get_active_id()}
        if not all(payload.values()):
            raise ValueError("Enter a name, endpoint and protocol.")
        if len(payload["name"].encode("utf-8")) > 120 or len(payload["base_url"].encode("utf-8")) > 2048:
            raise ValueError("The name or endpoint is too long.")
        if any(ord(c) < 32 or 127 <= ord(c) <= 159 or 0x202a <= ord(c) <= 0x202e
               or 0x2066 <= ord(c) <= 0x2069 for value in payload.values() for c in value):
            raise ValueError("Invalid connection details.")
        endpoint_origin(payload["base_url"])
        if key.get_text():
            if any(not 33 <= ord(c) <= 126 for c in key.get_text()):
                raise ValueError("API keys cannot contain spaces or control characters.")
            payload["api_key"] = key.get_text()
        elif (not selected or selected.get("editable") is not True
                or selected["base_url"] != payload["base_url"] or selected["protocol"] != payload["protocol"]):
            raise ValueError("Enter a new API key when changing endpoint or protocol.")
        if require_models:
            ids = [model.strip() for model in models.get_text().split(",")] if manual_edited else list(selected_ids)
            if (not 1 <= len(ids) <= 32 or len(ids) != len(set(ids)) or not all(ids)
                    or any(len(m.encode("utf-8")) > 256 or m.strip() != m or any(
                        ord(c) < 32 or 127 <= ord(c) <= 159 or 0x202a <= ord(c) <= 0x202e
                        or 0x2066 <= ord(c) <= 0x2069 for c in m) for m in ids)):
                raise ValueError("Select 1–32 unique models or enter their IDs in Advanced.")
            payload["model_ids"] = ids
        elif selected:
            payload["profile_id"] = selected["id"]
        return payload

    def editable():
        item = selected_profile()
        return item is None or item.get("editable") is True

    def ready():
        if not editable():
            return False
        try:
            form()
            return True
        except ValueError:
            return False

    def update_save():
        if not editable():
            selected = selected_profile() or {}
            available = not (selected.get("auth_kind") == "chatgpt_plan" and selected.get("signed_in") is False)
            dialog.set_response_sensitive(Gtk.ResponseType.OK, available)
            return
        try:
            form(require_models=True)
        except ValueError:
            dialog.set_response_sensitive(Gtk.ResponseType.OK, False)
        else:
            dialog.set_response_sensitive(Gtk.ResponseType.OK, True)

    def set_selection(ids, write_manual=True):
        nonlocal selected_ids, updating, manual_edited
        previous = updating
        updating = True
        selected_ids = list(dict.fromkeys(ids))
        if write_manual:
            manual_edited = False
            models.set_text(", ".join(selected_ids))
        default.remove_all()
        for ident in selected_ids:
            default.append(ident, catalog.get(ident, ident))
        if selected_ids:
            default.set_active_id(selected_ids[0])
        default.set_sensitive(editable() and bool(selected_ids))
        count.set_text(f"{len(selected_ids)} / 32 selected")
        known = dict(catalog)
        known.update((ident, catalog.get(ident, ident)) for ident in selected_ids)
        listing.clear()
        for ident, label in sorted(known.items(), key=lambda pair: (pair[1].casefold(), pair[0])):
            listing.append([ident in selected_ids, ident, label if label == ident else f"{label}  ·  {ident}"])
        filtered.refilter()
        updating = previous
        update_save()

    def default_changed(*_):
        if updating:
            return
        chosen = default.get_active_id()
        if chosen in selected_ids:
            set_selection([chosen] + [m for m in selected_ids if m != chosen])

    def toggled(_cell, path):
        if not editable():
            return
        row = filtered[path]
        ident = row[1]
        ids = list(selected_ids)
        if ident in ids:
            ids.remove(ident)
        elif len(ids) < 32:
            ids.append(ident)
        else:
            status.set_text("Select at most 32 models.")
            return
        set_selection(ids)

    def manual_changed(*_):
        nonlocal manual_edited
        if updating:
            return
        manual_edited = True
        ids = [model.strip() for model in models.get_text().split(",") if model.strip()]
        set_selection(ids, False)

    def invalidate():
        nonlocal epoch, catalog
        epoch += 1
        catalog = {}
        spinner.stop()
        set_selection(selected_ids, False)
        load.set_sensitive(ready())

    def completed(generation, catalog_result, failure):
        nonlocal catalog
        # The request carries credentials only inside the native worker and
        # completes against the form snapshot, never a subsequently edited one.
        if closed or generation != epoch:
            return False
        spinner.stop()
        load.set_sensitive(ready())
        if catalog_result is None:
            message = {"unauthorized": "Provider rejected credentials.",
                       "rate_limited": "Provider rate limit reached.",
                       "models_unsupported": "This provider does not expose a model list."}.get(failure,
                       "Could not load models. Retry or enter IDs manually in Advanced.")
            status.set_text(message)
            advanced.set_expanded(True)
        else:
            catalog = catalog_result
            set_selection(selected_ids, False)
            status.set_text(f"{len(catalog)} models available." if catalog else "No models returned.")
            if not catalog:
                advanced.set_expanded(True)
        return False

    def discover(*_):
        nonlocal epoch
        if closed or not ready():
            return False
        try:
            payload = form()
        except ValueError:
            return False
        epoch += 1
        generation = epoch
        load.set_sensitive(False)
        spinner.start()
        status.set_text("Loading models from " + endpoint.get_text().strip() + "…")
        def work():
            try:
                response = discover_connection_models(origin, token, payload)
                result = ({row["id"]: row.get("display_name") or row["id"]
                           for row in response["models"]} if response["ok"] else None)
                failure = response.get("code")
            except (OSError, ValueError, HTTPException, KeyError, TypeError):
                result, failure = None, "unavailable"
            finally:
                payload.pop("api_key", None)
            GLib.idle_add(completed, generation, result, failure)
        threading.Thread(target=work, daemon=True).start()
        return False

    def input_changed(widget):
        if updating:
            return
        if widget in (endpoint, protocol):
            set_selection([])
        invalidate()
        status.set_text("Load models or enter IDs manually." if ready() else "Enter connection details and API key.")

    def select(_combo):
        nonlocal updating, catalog
        updating = True
        invalidate()
        selected = selected_profile()
        allow_edit = editable()
        for _, field in fields[1:]:
            field.set_sensitive(allow_edit)
        for widget in (search, tree, models, advanced):
            widget.set_sensitive(allow_edit)
        name.set_text(selected["name"] if selected else "")
        endpoint.set_text(selected["base_url"] if selected else "")
        protocol.set_active_id(selected["protocol"]) if selected else protocol.set_active(0)
        key.set_text("")
        key.set_placeholder_text("Leave blank to keep saved key" if selected and allow_edit
                                 else "Not editable" if selected else "Stored in the OS keyring")
        key.set_tooltip_text("Changing endpoint or protocol requires a new key." if selected and allow_edit else None)
        catalog = {}
        set_selection(selected["model_ids"] if selected else [])
        dialog.get_widget_for_response(Gtk.ResponseType.OK).set_label(
            "Activate" if selected and not allow_edit else "Save and activate")
        load.set_sensitive(ready())
        status.set_text("Load models or enter IDs manually." if ready() else "Enter connection details and API key." if allow_edit else "Read-only connection.")
        updating = False
        update_save()

    toggle.connect("toggled", toggled)
    search.connect("search-changed", lambda *_: filtered.refilter())
    models.connect("changed", manual_changed)
    default.connect("changed", default_changed)
    load.connect("clicked", discover)
    for widget in (name, endpoint, protocol, key):
        widget.connect("changed", input_changed)
    profile.connect("changed", select)
    if new or not profiles.get("active_connection") or not profile.set_active_id(profiles["active_connection"]):
        profile.set_active(0)
    select(profile)
    if new and preset in API_PRESETS:
        suggested_name, suggested_endpoint, suggested_protocol, key_url = API_PRESETS[preset]
        name.set_text(suggested_name)
        endpoint.set_text(suggested_endpoint)
        protocol.set_active_id(suggested_protocol)
        key_link = Gtk.LinkButton(uri=key_url,label="Get API key")
        key_link.set_tooltip_text(key_url)
        credential_body.pack_start(key_link,False,False,0)
    dialog.show_all()
    response = Gtk.ResponseType.CANCEL
    try:
        while (response := dialog.run()) == Gtk.ResponseType.OK:
            selected = selected_profile()
            ident = selected["id"] if selected else None
            try:
                if selected and selected.get("editable") is not True:
                    saved = connection_request(origin, token, "POST", ident)
                else:
                    try:
                        payload = form(require_models=True)
                    except ValueError as ex:
                        error(dialog, str(ex))
                        continue
                    try:
                        saved = connection_request(origin, token, "PUT" if ident else "POST", ident, payload)
                    finally:
                        payload.pop("api_key", None)
                if saved.get("active") is not True or saved.get("cleanup_pending") is True:
                    error(dialog, "Connection saved, but activation or secure-store cleanup needs attention. Review your saved connections.")
                if on_changed is not None:
                    on_changed()
                else:
                    workspace_view(parent).evaluate_javascript(
                        'window.dispatchEvent(new Event("accordcode:connections-changed"))',
                        -1, None, None, None, None, None)
                break
            except (OSError, HTTPException, ValueError):
                error(dialog, "Could not save or activate the connection. Check the endpoint, models and unlocked keyring, then review your saved connections before retrying.")
    finally:
        closed = True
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
        self.windows = {}  # exactly one main window, pointing to its active folder
        self.docks = {}
        self.client_windows = {}
        self.browsers = {}
        self.browser_endpoints = {}
        self.browser_link_target = browser_link_target(self.args.storage)
        self.voice_sessions = {}
        self.voice_setup_active = False
        self.notification_tracker = NotificationTracker()
        self.notification_poll_busy = False
        self.notification_stopping = False
        self.notification_timer = GLib.timeout_add_seconds(3, self.poll_notifications)
        self.checking_update = False
        self.oauth_busy = False
        self.tray = Indicator.Indicator.new("accordcode", str(ICON) if ICON.exists() else "accordcode",
                                           Indicator.IndicatorCategory.APPLICATION_STATUS)
        menu = Gtk.Menu()
        for label, action in [("Show AccordCode", self.show), ("New task", self.new_task),
                              ("Open project…", self.choose), ("Browser", self.tray_browser), ("Installed clients…", self.tray_clients),
                              ("Check for updates", self.check_updates),
                              ("Quit", Gtk.main_quit)]:
            item = Gtk.MenuItem(label=label)
            item.connect("activate", lambda _, callback=action: callback())
            menu.append(item)
        menu.show_all()
        self.tray.set_menu(menu)
        self.tray.set_status(Indicator.IndicatorStatus.ACTIVE)

    def _notification_focused(self):
        # A visible, focused native child/dialog counts as using AccordCode too.
        return any(window.get_visible() and window.is_active() for window in Gtk.Window.list_toplevels())

    def poll_notifications(self):
        if self.notification_stopping:
            return False
        if self.notification_poll_busy:
            return True
        live = [(folder, proc, origin, token) for folder, (proc, origin, token, _context)
                in self.servers.items() if proc.poll() is None]
        keys = {(folder, proc.pid) for folder, proc, _origin, _token in live}
        self.notification_tracker.forget_missing(keys)
        if not live:
            return True
        self.notification_poll_busy = True
        def worker():
            results = []
            for folder, proc, origin, token in live:
                try:
                    results.append((folder, proc, notification_snapshot(origin, token)))
                except (OSError, ValueError, HTTPException, KeyError, TypeError):
                    # An older engine, no native endpoint or lost server is not a task event.
                    continue
            GLib.idle_add(self._notification_poll_complete, results)
        threading.Thread(target=worker, daemon=True).start()
        return True

    def _notification_poll_complete(self, results):
        self.notification_poll_busy = False
        if self.notification_stopping:
            return False
        focused = self._notification_focused()
        for folder, proc, snapshot in results:
            if folder not in self.servers or self.servers[folder][0] is not proc or proc.poll() is not None:
                continue
            notice = self.notification_tracker.observe((folder, proc.pid), snapshot, focused)
            if notice is not None and not focused:
                self._send_notification(notice)
        return False

    def _send_notification(self, notice):
        # Do not autolaunch a bus/daemon. The session's existing freedesktop
        # service gets only fixed UI strings, no IDs, task text or code.
        if self.notification_stopping or self._notification_focused() or not os.environ.get("DBUS_SESSION_BUS_ADDRESS"):
            return False
        def bus_ready(_obj, result, *_):
            if self.notification_stopping or self._notification_focused():
                return
            try:
                connection = Gio.bus_get_finish(result)
                arguments = GLib.Variant("(susssasa{sv}i)", (
                    "AccordCode", 0, "accordcode", notice["title"], notice["body"], [],
                    {"suppress-sound": GLib.Variant("b", True),
                     "desktop-entry": GLib.Variant("s", "accordcode")}, 5000))
                def delivered(conn, reply, *_):
                    try:
                        conn.call_finish(reply)
                    except (GLib.Error,ValueError):
                        return
                    if (notice["sound"] and notice["volume"] and
                            not self.notification_stopping and not self._notification_focused()):
                        threading.Thread(target=play_notification_sound,
                                         args=(notice["kind"],notice["volume"]),daemon=True).start()
                connection.call("org.freedesktop.Notifications", "/org/freedesktop/Notifications",
                                "org.freedesktop.Notifications", "Notify", arguments,
                                GLib.VariantType.new("(u)"), Gio.DBusCallFlags.NO_AUTO_START,
                                1800, None, delivered, None)
            except (GLib.Error, ValueError, TypeError):
                return
        try:
            Gio.bus_get(Gio.BusType.SESSION, None, bus_ready, None)
        except (GLib.Error, ValueError, TypeError):
            pass
        return False

    def system_notification_settings(self, window):
        if window in self.windows and not open_notification_settings():
            error(window, "System notification settings are not available in this desktop environment.")
        return False

    def choose(self, parent=None, auto_full=False):
        if parent is None and self.windows:
            parent = next((w for w in self.windows if w.is_active()), next(reversed(self.windows)))
        current = Path.home() if auto_full else (self.windows.get(parent) or Path.home())
        dialog = Gtk.Dialog(title="Open full-access workspace" if auto_full else "Open project", transient_for=parent, modal=True,
                            destroy_with_parent=True, use_header_bar=True)
        style_native(dialog)
        dialog.set_resizable(True)
        dialog.set_default_size(420, 420)
        dialog.set_position(Gtk.WindowPosition.CENTER_ON_PARENT if parent else Gtk.WindowPosition.CENTER)
        dialog.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Open project", Gtk.ResponseType.OK)
        native_primary(dialog.get_widget_for_response(Gtk.ResponseType.OK))
        dialog.set_default_response(Gtk.ResponseType.OK)
        content = dialog.get_content_area()
        content.set_border_width(9)
        content.set_spacing(6)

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
        host_environment.get_child().set_line_wrap(True)
        host_environment.get_child().set_max_width_chars(42)
        host_environment.set_tooltip_text("Local owner only. Gives shell commands access to your SSH signing socket; leave off for untrusted projects.")
        host_environment.set_active(self.args.host_environment and self.args.sandbox == "workspace-write")
        host_environment.set_sensitive(self.args.sandbox == "workspace-write")
        content.pack_start(host_environment, False, False, 0)
        full_access = Gtk.CheckButton(label="Full access to my Linux files and network (local owner only)")
        full_access.get_child().set_line_wrap(True)
        full_access.get_child().set_max_width_chars(42)
        full_access.set_sensitive(self.args.sandbox == "workspace-write")
        full_access.set_active(auto_full and self.args.sandbox == "workspace-write")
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
        style_native(warning)
        warning.format_secondary_text(
            "The agent can access or change all files readable/writable by your Linux account, "
            "and use the network, including SSH. Auto mode handles ordinary files in your project and home without repetitive prompts. Unknown commands, destructive actions and sensitive paths require one-time approval. "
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
        old_endpoint = self.browser_endpoints.pop(folder, None)
        if old_endpoint is not None:
            old_endpoint.stop()
        old_browser = self.browsers.pop(folder, None)
        if old_browser is not None:
            old_browser.close()
        endpoint = None
        try:
            endpoint = BrowserEndpoint(
                lambda request: self.dispatch_browser(folder, request),
                GLib.idle_add,
            )
        except OSError:
            # Browser automation may be unavailable in restricted container
            # environments. Keep ordinary Desktop and manual browser usable.
            pass
        env = {k: v for k, v in os.environ.items()
               if k not in ("ACCORDCODE_API_TOKEN", "ACCORDCODE_BROWSER_SOCKET")}
        if endpoint is not None:
            env["ACCORDCODE_BROWSER_SOCKET"] = endpoint.path
        try:
            proc = subprocess.Popen(argv,
                                    stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True, env=env)
        except BaseException:
            if endpoint is not None:
                endpoint.stop()
            raise
        if endpoint is not None:
            endpoint.pid = proc.pid
        try:
            url, token = read_bootstrap(proc.stdout)
            self.servers[folder] = proc, url, token, WebKit2.WebContext.new_ephemeral()
            self.host_grants[folder] = bool(host_environment and self.args.sandbox == "workspace-write")
            self.full_grants[folder] = bool(full_access)
            if endpoint is not None:
                self.browser_endpoints[folder] = endpoint
        except BaseException:
            if endpoint is not None:
                endpoint.stop()
            stop_process(proc)
            proc.stdout.close()
            raise

    @staticmethod
    def project_key(folder):
        return hashlib.sha256(os.fsencode(folder)).hexdigest()

    def sync_open_projects(self):
        projects = [{"id": self.project_key(folder), "path": str(folder)}
                    for folder in self.docks]
        script = ('window.__accordcodeOpenProjects=' + json.dumps(projects) + ';'
                  'window.dispatchEvent(new Event("accordcode:open-projects-changed"))')
        for dock in self.docks.values():
            view = dock.get_child1()
            if view is not None and getattr(view, "_accord_ready", False):
                view.evaluate_javascript(script, -1, None, None, None, None, None)

    def switch_open_project(self, window, ident):
        if window not in self.windows:
            return False
        for folder in tuple(self.docks):
            if self.project_key(folder) == ident:
                self.new(folder, parent=window)
                break
        return False

    def new(self, folder=None, resume="", host_environment=None, full_access=None, parent=None):
        if folder is None:
            if not self.windows:
                return self.choose()
            folder = list(self.windows.values())[-1]
        folder = folder.resolve()
        if self.windows:
            main = next(iter(self.windows))
            if self.windows[main] != folder and (self.oauth_busy or getattr(self, "mcp_auth_busy", False)
                    or self.voice_setup_active or any(w.get_visible() and w.get_modal()
                    and w.get_transient_for() is main for w in Gtk.Window.list_toplevels())):
                main.present()
                return
        active = folder in self.servers and self.servers[folder][0].poll() is None
        if active and full_access is not None and bool(full_access) != self.full_grants.get(folder, False):
            error(parent, "Access is fixed for a running workspace. Quit AccordCode from the tray before reopening with a different access scope.")
            return
        if (host_environment is not None and folder in self.servers and self.servers[folder][0].poll() is None
                and bool(host_environment) != self.host_grants.get(folder, False)):
            error(None, "SSH access is fixed for the running workspace. Quit AccordCode from the tray before reopening with a different grant.")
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
        window = next(iter(self.windows), None)
        if window is None:
            window = Gtk.Window()
            window.set_default_size(1260, 760)
            stack = Gtk.Stack()
            stack.set_transition_type(Gtk.StackTransitionType.NONE)
            window.add(stack)
            window.connect("focus-out-event", lambda *_: self.cancel_voice(window) or False)
            window.connect("key-press-event", self.shortcut)
            window.connect("delete-event", self.close)
        else:
            stack = window.get_child()
            if self.windows[window] != folder:
                self.cancel_voice(window)
                old_panel = self.browsers.get(self.windows[window])
                if old_panel is not None and not old_panel.closed:
                    # Do not keep a browser grant active in a background project.
                    old_panel.suspend()
                client = self.client_windows.get(window)
                if client is not None and client.folder != folder:
                    client.hide()
                    # ClientWindow sessions are pinned to their actual folder.
                    # Never display a different project's client as the current one.
                    self.client_windows.pop(window, None)
                    self.client_windows[(window, client.folder)] = client
        dock = self.docks.get(folder)
        # One WebView, retained draft, transcript and running stream per folder.
        # If the server was restarted, discard only its obsolete origin.
        if dock is not None and getattr(dock, "_accord_origin", None) != origin:
            stack.remove(dock)
            dock.destroy()
            self.docks.pop(folder)
            dock = None
        fresh = dock is None
        if fresh:
            view = WebKit2.WebView.new_with_context(context)
            view._accord_browser_link_nonce = os.urandom(16).hex()
            view._accord_ready = False
            view._accord_pending_resume = None
            view.get_user_content_manager().add_script(WebKit2.UserScript.new(
                "window.__accordcodeNativeVoice = true;window.__accordcodeNativeNotifications="
                + json.dumps(notification_capabilities()) + ";window.__accordcodeNativeBrowserSettings="
                + json.dumps({"link_target":self.browser_link_target,"open":False}) + ";"
                + browser_link_script(view._accord_browser_link_nonce), WebKit2.UserContentInjectedFrames.TOP_FRAME,
                WebKit2.UserScriptInjectionTime.START, None, None))
            def loaded(widget, event):
                if event == WebKit2.LoadEvent.FINISHED:
                    widget._accord_ready = True
                    self.sync_open_projects()
                    if workspace_view(window) is not widget:
                        return
                    panel = self.browsers.get(folder)
                    if panel is not None and panel.parent is window:
                        self._sync_browser_dock(window, True)
                    self._sync_browser_settings(window)
                    pending = widget._accord_pending_resume
                    widget._accord_pending_resume = None
                    if pending:
                        self.activate_view(widget, pending)
                elif event == WebKit2.LoadEvent.STARTED:
                    widget._accord_ready = False
                    if workspace_view(window) is widget:
                        self.cancel_voice(window, False)
            view.connect("load-changed", loaded)
            view.connect("context-menu", lambda *_: True)
            view.connect("permission-request", self.deny)
            view.connect("decide-policy", self.policy, window, origin)
            dock = Gtk.Paned(orientation=Gtk.Orientation.HORIZONTAL)
            dock.set_wide_handle(True)
            dock._accord_origin = origin
            native_class(dock, "accord-dock-layout")
            dock.pack1(view, resize=True, shrink=True)
            stack.add(dock)
            self.docks[folder] = dock
            dock.show_all()
        else:
            view = dock.get_child1()
        self.windows[window] = folder
        stack.set_visible_child(dock)
        window._accord_browser_link_nonce = view._accord_browser_link_nonce
        access_label = "  ·  Full access" if self.full_grants.get(folder, False) else ""
        window.set_title(f"AccordCode 0.0.1  ·  {folder.name}{access_label}")
        stack.show()
        window.show()
        window.present()
        if fresh:
            fragment = f"token={token}&desktop=1&workspace={quote(str(folder))}"
            if resume:
                fragment += "&resume=" + quote(resume)
            view.load_uri(f"{origin}/#{fragment}")
        else:
            # Do not reload a live view (would lose its draft/stream). A saved
            # session ID is checked again by that view's own server.
            if view._accord_ready:
                self.activate_view(view, resume or view._accord_pending_resume)
                view._accord_pending_resume = None
                self._sync_browser_settings(window)
            elif resume:
                view._accord_pending_resume = resume
        self.sync_open_projects()
        return window

    @staticmethod
    def activate_view(view, resume):
        payload = json.dumps({"session": resume or None})
        view.evaluate_javascript(
            'window.dispatchEvent(new CustomEvent("accordcode:workspace-activated",{detail:' + payload + '}))',
            -1, None, None, None, None, None)

    def new_task(self, window=None):
        if window is None:
            window = next(iter(self.windows), None)
        if window is None:
            self.choose()
            return False
        window.present()
        view = workspace_view(window)
        if view is not None:
            view.evaluate_javascript('document.getElementById("new-chat")?.click()',
                                     -1, None, None, None, None, None)
        return False

    def connection_settings(self, window, new=False, preset=None):
        if window not in self.windows:
            return
        proc, origin, token, _ = self.servers[self.windows[window]]
        if proc.poll() is not None:
            error(window, "The local workspace is not running.")
            return
        settings(window, origin, token, None if new else lambda: self.clients(window),
                 new=new, on_changed=self.connections_changed, preset=preset)

    def _sync_browser_settings(self, window):
        if window not in self.windows or window.in_destruction():
            return
        view = workspace_view(window)
        if view is None:
            return
        panel = self.browsers.get(self.windows.get(window))
        state = {"link_target":self.browser_link_target,"open":bool(panel is not None and not panel.closed and panel.parent is window)}
        script = ('window.__accordcodeNativeBrowserSettings=' + json.dumps(state) + ';'
                  'window.dispatchEvent(new CustomEvent("accordcode:browser-settings",{detail:window.__accordcodeNativeBrowserSettings}));')
        view.evaluate_javascript(script, -1, None, None, None, None, None)

    def set_browser_link_target(self, window, target):
        if window not in self.windows or not window.get_visible():
            return False
        try:
            save_browser_link_target(self.args.storage, target)
            self.browser_link_target = target
        except (OSError,ValueError,TypeError):
            error(window,"Could not save browser preferences. Check private application storage.")
        for item in tuple(self.windows):
            self._sync_browser_settings(item)
        return False

    def show_browser(self, window):
        if window in self.windows and window.get_visible():
            try:
                self._browser_for(self.windows[window],window)
            except Exception:
                error(window,"Cannot open the isolated browser. Check WebKitGTK support.")
        return False

    def reset_browser(self, window):
        if window not in self.windows or not window.get_visible():
            return False
        folder = self.windows[window]
        panel = self.browsers.get(folder)
        if panel is not None and not panel.closed and panel.parent is not window:
            error(window,"The browser belongs to another window. Reset its session from that window.")
            return False
        dialog=Gtk.MessageDialog(transient_for=window,modal=True, destroy_with_parent=True,
            message_type=Gtk.MessageType.QUESTION,buttons=Gtk.ButtonsType.NONE,text="Clear browser session?")
        dialog.format_secondary_text("Close the current isolated page, clear temporary browser data and sharing, cancel any pending browser action, and open a fresh empty browser. Your system browser, workspace and conversations are unaffected.")
        dialog.add_buttons("Cancel",Gtk.ResponseType.CANCEL,"Clear and reopen",Gtk.ResponseType.OK)
        dialog.set_default_response(Gtk.ResponseType.CANCEL)
        style_native(dialog)
        response=dialog.run();dialog.destroy()
        if response==Gtk.ResponseType.OK and window in self.windows:
            # Recheck ownership after the modal; a different window must never
            # have its browser torn down by this action.
            panel=self.browsers.get(folder)
            if panel is not None and not panel.closed:
                if panel.parent is not window:
                    return False
                panel.close()
            self.show_browser(window)
            self._sync_browser_settings(window)
        return False

    def open_clicked_public_link(self, window, raw):
        if window not in self.windows or not window.get_visible():
            return False
        try:
            uri=public_url(raw)  # same strict HTTPS URL parser; never pass a custom scheme to the host
        except (ValueError,TypeError):
            error(window,"Only public HTTPS links are supported. Local addresses and custom schemes are blocked.")
            return False
        if self.browser_link_target=="embedded":
            try:
                panel=self._browser_for(self.windows[window],window)
                panel.address.set_text(uri)
                panel.manual_navigate()  # manual navigation always revokes sharing
            except Exception:
                error(window,"Cannot open the isolated browser.")
        else:
            try:
                if not Gtk.show_uri_on_window(window,uri,Gdk.CURRENT_TIME):
                    raise ValueError("System browser unavailable")
            except (GLib.Error,ValueError):
                error(window,"Could not open the system browser.")
        return False

    def _sync_browser_dock(self, window, opened, inspect=False):
        if window not in self.windows or window.in_destruction():
            return
        view = workspace_view(window)
        if view is None:
            return
        script = ('window.dispatchEvent(new CustomEvent("accordcode:browser-dock",'
                  '{"detail":' + json.dumps({"open": opened, "inspect": inspect}) + '}))')
        if opened:
            panel = self.browsers.get(self.windows.get(window))
            def theme_ready(widget, result, *_):
                if panel is None or panel.closed or panel.parent is not window:
                    return
                try:
                    panel.set_theme(widget.evaluate_javascript_finish(result).to_string())
                except (GLib.Error, ValueError, TypeError):
                    pass
            script += '; document.documentElement.dataset.theme || "dark"'
            view.evaluate_javascript(script, -1, None, None, None, theme_ready, None)
        else:
            view.evaluate_javascript(script, -1, None, None, None, None, None)
        self._sync_browser_settings(window)

    def _browser_for(self, folder, parent):
        panel = self.browsers.get(folder)
        if panel is not None and not panel.closed:
            # One ephemeral browser per exact workspace. Do not silently move
            # its public page or sharing grant into another window.
            panel.present()
            return panel
        dock = workspace_dock(parent)
        if not isinstance(dock, Gtk.Paned):
            raise RuntimeError("Browser dock unavailable")
        def removed():
            if self.browsers.get(folder) is panel:
                self.browsers.pop(folder, None)
            if self.windows.get(parent) != folder:
                return
            self._sync_browser_dock(parent, False)
            if parent in self.windows and not parent.in_destruction():
                view = workspace_view(parent)
                if view is not None:
                    view.grab_focus()
        panel = BrowserPanel(parent, removed)
        style_native(panel.widget)
        self.browsers[folder] = panel
        dock.pack2(panel.widget, resize=False, shrink=True)
        width = dock.get_allocated_width()
        if width < 50:
            width = parent.get_size()[0]
        # Roomier than the Changes inspector for web pages. The divider is
        # draggable, and the same chat WebView retains sessions and drafts.
        dock.set_position(max(320, width - min(680, max(340, int(width * .43)))))
        self._sync_browser_dock(parent, True)
        panel.present()
        return panel

    def close_browser(self, window, inspect=False):
        panel = self.browsers.get(self.windows.get(window))
        if panel is not None and panel.parent is window:
            panel.close()
        if inspect:
            self._sync_browser_dock(window, False, True)
        return False

    def open_browser(self, window):
        if window not in self.windows or not window.get_visible():
            return False
        panel = self.browsers.get(self.windows[window])
        if panel is not None and not panel.closed and panel.parent is window:
            return self.close_browser(window)
        try:
            self._browser_for(self.windows[window], window)
        except Exception:
            error(window, "Cannot open the isolated browser. Check WebKitGTK support.")
        return False

    def tray_browser(self):
        if self.windows:
            window = next((w for w in self.windows if w.is_active()), next(reversed(self.windows)))
            window.present()
            try:
                self._browser_for(self.windows[window], window)
            except Exception:
                error(window, "Cannot open the isolated browser. Check WebKitGTK support.")

    def dispatch_browser(self, folder, request):
        if not request.alive():
            return False
        # A browser belongs to this exact workspace server, never a different
        # workspace, another browser, or a hidden session.
        windows = [window for window, path in self.windows.items()
                   if path == folder and window.get_visible()]
        if not windows:
            request.finish({"ok": False, "error": "Open the owning workspace before using its browser"})
            return False
        panel = self.browsers.get(folder)
        try:
            if (panel is None or panel.closed) and request.value["action"] == "navigate":
                panel = self._browser_for(folder, next((w for w in windows if w.is_active()), windows[-1]))
            if panel is None or panel.closed or panel.parent not in windows or not panel.visible():
                request.finish({"ok": False, "error": "Open the visible AccordCode browser first"})
                return False
            panel.dispatch(request)
        except Exception:
            request.finish({"ok": False, "error": "Isolated browser unavailable"})
        return False

    def tray_clients(self):
        if self.windows:
            window = next((w for w in self.windows if w.is_active()), next(reversed(self.windows)))
            window.present()
            self.clients(window)

    def clients(self, window, selected=None):
        if window not in self.windows:
            return
        key = (window, self.windows[window])
        if window not in self.client_windows and key in self.client_windows:
            self.client_windows[window] = self.client_windows.pop(key)
        if window in self.client_windows:
            panel = self.client_windows[window]
            if selected and not panel.turn:
                panel.combo.set_active_id(selected)
            panel.present()
            return
        panel = ClientWindow(window, BIN, self.args.storage, self.windows[window], self.args.sandbox, selected=selected)
        self.client_windows[window] = panel
        def removed(*_):
            for key, value in list(self.client_windows.items()):
                if value is panel:
                    self.client_windows.pop(key, None)
        panel.connect("destroy", removed)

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
            style_native(dialog)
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
        # All retained workspaces share the connection store. Keep each session's model;
        # the Web UI refreshes its catalog without selecting for the user.
        for dock in self.docks.values():
            view = dock.get_child1()
            if view is not None:
                view.evaluate_javascript(
                    'window.dispatchEvent(new Event("accordcode:connections-changed"))',
                    -1, None, None, None, None, None)

    def open_oauth(self, window):
        # Native UI; the authorization code never enters the WebKit origin.
        if window not in self.windows:
            return False
        if self.oauth_busy:
            error(window, "An account sign-in is already in progress.")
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
        style_native(dialog)
        dialog.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Continue", Gtk.ResponseType.OK)
        native_primary(dialog.get_widget_for_response(Gtk.ResponseType.OK))
        dialog.set_default_response(Gtk.ResponseType.OK)
        box = dialog.get_content_area()
        box.set_spacing(7)
        box.set_border_width(10)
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
            style_native(prompt)
            prompt.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Connect", Gtk.ResponseType.OK)
            native_primary(prompt.get_widget_for_response(Gtk.ResponseType.OK))
            prompt.set_default_response(Gtk.ResponseType.OK)
            content = prompt.get_content_area()
            content.set_border_width(10)
            content.set_spacing(7)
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
                style_native(dialog)
                detail = "Choose it in the model menu or Connections settings."
                if cleanup_pending:
                    detail += "\nSecure-store cleanup is pending. Review your saved connections."
                dialog.format_secondary_text(detail)
                dialog.run()
                dialog.destroy()
            return False

        threading.Thread(target=begin, daemon=True).start()
        return False

    def open_chatgpt(self, window, profile_id=None):
        """Native system-browser loopback sign-in. WebKit never sees the URL."""
        if window not in self.windows or (profile_id is not None and not plan_profile_id(profile_id)):
            return False
        if self.oauth_busy:
            error(window, "An account sign-in is already in progress.")
            return False
        folder = self.windows[window]
        proc, origin, token, _ = self.servers[folder]
        if proc.poll() is not None:
            error(window, "Local engine is not running.")
            return False
        confirm = Gtk.MessageDialog(transient_for=window, modal=True,
            text="Continue with ChatGPT", message_type=Gtk.MessageType.INFO,
            buttons=Gtk.ButtonsType.NONE)
        style_native(confirm)
        confirm.format_secondary_text(
            "Sign in securely in your browser. Eligible requests use the selected ChatGPT plan or credits, "
            "with limits shared with ChatGPT and Codex. Existing accounts remain separate.")
        confirm.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Continue with ChatGPT", Gtk.ResponseType.OK)
        native_primary(confirm.get_widget_for_response(Gtk.ResponseType.OK))
        confirm.set_default_response(Gtk.ResponseType.CANCEL)
        response = confirm.run()
        confirm.destroy()
        if response != Gtk.ResponseType.OK:
            return False
        self.oauth_busy = True
        prompt = None
        stopped = False
        closing = False
        first_account = False

        def alive():
            return (window in self.windows and self.windows[window] == folder
                    and self.servers.get(folder, (None,))[0] is proc and proc.poll() is None)

        def call(action, payload):
            return chatgpt_request(origin, token, action, payload)

        def close_prompt():
            nonlocal closing, prompt
            closing = True
            if prompt is not None:
                current, prompt = prompt, None
                current.destroy()

        def completed(result=None, failure=False):
            self.oauth_busy = False
            close_prompt()
            # A response may be lost after a successful exchange. Reload only
            # metadata and never blindly retry or select a different account.
            self.connections_changed()
            if alive() and not stopped:
                if failure:
                    error(window, "ChatGPT sign-in failed or expired. Check your saved connections before trying again.")
                elif result and not result["catalog_ready"]:
                    error(window, "ChatGPT account saved, but its model list is unavailable. Use Check models in Connections to retry.")
                elif first_account:
                    welcome = Gtk.MessageDialog(transient_for=window, modal=True,
                        text="You're using your ChatGPT plan", buttons=Gtk.ButtonsType.OK)
                    style_native(welcome)
                    welcome.format_secondary_text(
                        "Eligible requests use this plan when you select this account in the model menu. "
                        "Review usage and manage limits in ChatGPT settings.")
                    welcome.get_widget_for_response(Gtk.ResponseType.OK).set_label("Got it")
                    welcome.run()
                    welcome.destroy()
            return False

        def cancel(ident):
            try:
                call("cancel", {"flow_id": ident})
            except (OSError, ValueError, HTTPException, TypeError):
                pass

        def finish(ident):
            try:
                result = call("finish", {"flow_id": ident})
                if profile_id is not None and result["profile_id"] != profile_id:
                    raise ValueError("Account mismatch")
                GLib.idle_add(completed, result)
            except (OSError, ValueError, HTTPException, KeyError, TypeError):
                GLib.idle_add(completed, None, True)

        def begin():
            nonlocal first_account
            data = None
            try:
                if profile_id is None:
                    existing = connection_request(origin, token)["connections"]
                    first_account = not any(p.get("auth_kind") == "chatgpt_plan" for p in existing)
                data = call("start", {"profile_id": profile_id})
                ident, url, expires = parse_chatgpt_begin(data, returning=profile_id is not None)
                GLib.idle_add(show_browser, ident, url, time.monotonic() + expires)
            except (OSError, ValueError, HTTPException, KeyError, TypeError):
                if isinstance(data, dict) and pending_oauth_id(data.get("flow_id")):
                    cancel(data["flow_id"])
                GLib.idle_add(completed, None, True)

        def show_browser(ident, url, deadline):
            nonlocal prompt, stopped
            if not alive() or time.monotonic() >= deadline:
                stopped = True
                threading.Thread(target=lambda: (cancel(ident), GLib.idle_add(completed)), daemon=True).start()
                return False
            prompt = Gtk.Dialog(title="ChatGPT sign-in", transient_for=window,
                                modal=True, destroy_with_parent=True)
            style_native(prompt)
            prompt.set_default_size(360, 145)
            prompt.add_button("Cancel", Gtk.ResponseType.CANCEL)
            body = prompt.get_content_area()
            body.set_border_width(10)
            body.set_spacing(7)
            spinner = Gtk.Spinner()
            body.add(spinner)
            note = Gtk.Label(label="Complete sign-in in your browser. This window will close automatically.",
                             xalign=0, wrap=True)
            note.set_max_width_chars(55)
            body.add(note)

            def stop(*_):
                nonlocal stopped
                if closing or stopped:
                    return
                stopped = True
                threading.Thread(target=cancel, args=(ident,), daemon=True).start()
                close_prompt()
            prompt.connect("response", stop)
            def destroyed(*_):
                nonlocal prompt
                prompt = None
                stop()
            prompt.connect("destroy", destroyed)
            prompt.show_all()
            spinner.start()
            try:
                if not Gtk.show_uri_on_window(prompt, url, Gdk.CURRENT_TIME):
                    raise ValueError("Cannot open system browser")
            except (GLib.Error, ValueError):
                stop()
                error(window, "Could not open your browser. Start sign-in again.")
                GLib.idle_add(completed)
                return False
            threading.Thread(target=finish, args=(ident,), daemon=True).start()
            return False

        threading.Thread(target=begin, daemon=True).start()
        return False

    def signout_chatgpt(self, window, profile_id):
        if window not in self.windows or not plan_profile_id(profile_id):
            return False
        if self.oauth_busy:
            error(window, "An account sign-in is already in progress.")
            return False
        folder = self.windows[window]
        proc, origin, token, _ = self.servers[folder]
        if proc.poll() is not None:
            error(window, "Local engine is not running.")
            return False
        try:
            profile = next(p for p in connection_request(origin, token)["connections"]
                           if p["id"] == profile_id and p.get("auth_kind") == "chatgpt_plan")
        except (OSError, ValueError, KeyError, StopIteration, HTTPException):
            error(window, "ChatGPT account unavailable.")
            return False
        dialog = Gtk.MessageDialog(transient_for=window, modal=True,
            text="Sign out of this ChatGPT account?", message_type=Gtk.MessageType.QUESTION,
            buttons=Gtk.ButtonsType.NONE)
        style_native(dialog)
        dialog.format_secondary_text(
            profile["name"] + "\n\nOnly this account in AccordCode will be signed out. Other accounts remain unchanged.")
        dialog.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Sign out", Gtk.ResponseType.OK)
        dialog.set_default_response(Gtk.ResponseType.CANCEL)
        response = dialog.run()
        dialog.destroy()
        if response != Gtk.ResponseType.OK:
            return False
        self.oauth_busy = True

        def complete(result):
            self.oauth_busy = False
            self.connections_changed()
            if window in self.windows:
                if result is None:
                    error(window, "Sign-out could not be confirmed. Check your saved connections.")
                elif not result["revocation_confirmed"]:
                    error(window, "Signed out locally. Remote revocation was not confirmed; disconnect AccordCode in ChatGPT settings.")
            return False

        def work():
            try:
                result = chatgpt_request(origin, token, "signout", {"profile_id": profile_id})
            except (OSError, ValueError, KeyError, HTTPException, TypeError):
                result = None
            GLib.idle_add(complete, result)
        threading.Thread(target=work, daemon=True).start()
        return False

    @staticmethod
    def open_chatgpt_usage(window):
        try:
            if not Gtk.show_uri_on_window(window, "https://chatgpt.com/settings/usage", Gdk.CURRENT_TIME):
                error(window, "Could not open ChatGPT settings.")
        except GLib.Error:
            error(window, "Could not open ChatGPT settings.")
        return False

    @staticmethod
    def open_settings(window):
        workspace_view(window).evaluate_javascript(
            'document.getElementById("settings-open")?.click()', -1, None, None,
            None, None, None)

    def cancel_voice(self, window, notify=True):
        session = self.voice_sessions.pop(window, None)
        if session is not None:
            session.cancel()
            if notify and window in self.windows:
                self.voice_event(window, {"state": "idle"})
        return False

    def voice_event(self, window, detail):
        if window in self.windows:
            view = workspace_view(window)
            if view is not None:
                view.evaluate_javascript(voice_event_script(detail), -1, None, None, None, None, None)
        return False

    def voice_setup(self, window):
        if self.voice_setup_active or window not in self.windows:
            return False
        self.voice_setup_active = True
        dialog = Gtk.Dialog(title="Offline voice dictation", transient_for=window,
                            modal=True, destroy_with_parent=True)
        style_native(dialog)
        dialog.add_buttons("Close", Gtk.ResponseType.CANCEL,
                           "Download model · 142 MiB", Gtk.ResponseType.OK)
        content = dialog.get_content_area()
        content.set_border_width(18)
        content.set_spacing(12)
        note = Gtk.Label(label="The local speech model is missing or could not be verified. "
                              "Download the multilingual base model once. No audio is uploaded.",
                         xalign=0, wrap=True, selectable=True)
        note.set_max_width_chars(55)
        content.add(note)
        content.show_all()
        if dialog.run() == Gtk.ResponseType.OK:
            cancel = threading.Event()
            download = dialog.get_widget_for_response(Gtk.ResponseType.OK)
            download.set_sensitive(False)
            dialog.get_widget_for_response(Gtk.ResponseType.CANCEL).set_label("Cancel download")
            status = Gtk.ProgressBar()
            status.set_show_text(True)
            status.set_text("0 / 147,951,465 bytes")
            content.add(status)
            status.show()

            def progress(received, total):
                def update():
                    if not cancel.is_set():
                        status.set_fraction(received / total)
                        status.set_text(f"{received:,} / {total:,} bytes")
                    return False
                GLib.idle_add(update)

            def done(message):
                if not cancel.is_set():
                    note.set_text(message)
                    status.hide()
                    dialog.get_widget_for_response(Gtk.ResponseType.CANCEL).set_label("Close")
                return False

            def worker():
                try:
                    if install_voice_model(cancel, progress):
                        GLib.idle_add(done, "Model verified and installed. Close this dialog and tap the microphone again.")
                except (OSError, ValueError, RuntimeError):
                    GLib.idle_add(done, "Could not download or verify the model. No partial model was installed. See Desktop README for manual setup.")
            threading.Thread(target=worker, daemon=True).start()
            dialog.run()
            cancel.set()
        dialog.destroy()
        self.voice_setup_active = False
        return False

    def voice_action(self, window, action):
        if window not in self.windows:
            return False
        session = self.voice_sessions.get(window)
        if action == "cancel":
            self.cancel_voice(window)
        elif action == "stop" and session is not None:
            session.stop()
        elif action == "start" and window.is_active() and (session is None or session.done.is_set()):
            if any(not item.done.is_set() for owner, item in self.voice_sessions.items() if owner != window):
                return self.voice_event(window, {"state": "error", "message": "Another workspace is using dictation."})
            def emit(detail):
                def deliver():
                    if self.voice_sessions.get(window) is attempt and not attempt.canceled.is_set():
                        self.voice_event(window, detail)
                        if detail.get("state") == "error" and detail.get("message") == VOICE_SETUP:
                            self.voice_setup(window)
                    return False
                GLib.idle_add(deliver)
            attempt = VoiceSession(self.windows[window], emit)
            self.voice_sessions[window] = attempt
            attempt.start()
        return False

    @staticmethod
    def deny(view, request):
        request.deny()
        return True

    def _mcp_task(self, parent, title, function, cancellable=True):
        """Run blocking network/keyring work off GTK. Cancellation never commits stale work."""
        dialog=Gtk.Dialog(title=title, transient_for=parent, modal=True);style_native(dialog)
        label=Gtk.Label(label="Working…");label.set_margin_top(18);label.set_margin_bottom(18);label.set_margin_start(24);label.set_margin_end(24)
        dialog.get_content_area().pack_start(label,True,True,0)
        cancel=threading.Event();state={"done":False}
        if cancellable:dialog.add_button("Cancel",Gtk.ResponseType.CANCEL)
        # Avoid closing a keyring write halfway through the commit.
        dialog.set_deletable(cancellable)
        def finish(result=None,problem=None):
            state.update(done=True,result=result,problem=problem);dialog.response(Gtk.ResponseType.OK);return False
        def work():
            try:result=function(cancel)
            except McpAuthError as exc:GLib.idle_add(finish,None,str(exc))
            except Exception:GLib.idle_add(finish,None,"MCP authentication failed. No credential details were logged.")
            else:GLib.idle_add(finish,result,None)
        dialog.show_all();threading.Thread(target=work,daemon=True).start()
        while not state["done"]:
            response=dialog.run()
            if not state["done"] and cancellable:
                cancel.set();label.set_text("Cancelling…");dialog.set_response_sensitive(Gtk.ResponseType.CANCEL,False);dialog.set_deletable(False)
        dialog.destroy()
        if state.get("problem"):raise McpAuthError(state["problem"])
        if cancel.is_set():
            if isinstance(state.get("result"),McpOAuthAttempt):state["result"].close()
            raise McpAuthError("MCP OAuth cancelled.")
        return state.get("result")

    def _mcp_confirm(self,parent,title,detail,action):
        dialog=Gtk.MessageDialog(transient_for=parent,modal=True,message_type=Gtk.MessageType.QUESTION,buttons=Gtk.ButtonsType.NONE,text=title)
        style_native(dialog);dialog.format_secondary_text(detail);dialog.add_button("Cancel",Gtk.ResponseType.CANCEL);dialog.add_button(action,Gtk.ResponseType.OK);dialog.set_default_response(Gtk.ResponseType.CANCEL)
        accepted=dialog.run()==Gtk.ResponseType.OK;dialog.destroy();return accepted

    def _mcp_notify_change(self):
        for dock in self.docks.values():
            view=dock.get_child1()
            if view:view.evaluate_javascript('window.dispatchEvent(new Event("accordcode:mcp-changed"))',-1,None,None,None,None,None)

    def open_mcp_auth(self,window,server_id,expected_revision):
        if window not in self.windows or getattr(self,"mcp_auth_busy",False):return False
        folder=self.windows[window]
        if self.args.sandbox!="workspace-write" or self.full_grants.get(folder,False):
            error(window,"Open a restricted write workspace to manage MCP authentication.");return False
        self.mcp_auth_busy=True
        def call(action,revision='-',payload=None):return mcp_native_command(BIN,self.args.storage,folder,server_id,action,revision,payload)
        def task(title,fn,cancellable=True):return self._mcp_task(window,title,fn,cancellable)
        try:
            status=task("Read MCP authentication status",lambda _:call('status'),False)
            if status['revision']!=expected_revision:raise McpAuthError("MCP configuration changed; refresh Settings and review again.")
            while window in self.windows:
                endpoint=status['endpoint'];revision=status['revision']
                dialog=Gtk.Dialog(title="MCP authentication",transient_for=window,modal=True);style_native(dialog)
                content=dialog.get_content_area();content.set_spacing(12);content.set_border_width(18)
                title=Gtk.Label(label=server_id);title.set_xalign(0);title.get_style_context().add_class('title');content.pack_start(title,False,False,0)
                detail=Gtk.Label(label=endpoint);detail.set_line_wrap(True);detail.set_selectable(True);detail.set_xalign(0);content.pack_start(detail,False,False,0)
                state={'none':'No credential configured','legacy':'Legacy reference: re-enter to bind securely','ready':'Credential available in OS keyring','expired':'OAuth credential expired: sign in again','unavailable':'Credential missing or keyring unavailable'}.get(status['state'],'Unknown credential state')
                label=Gtk.Label(label=state);label.set_xalign(0);content.pack_start(label,False,False,0)
                if status.get('expires_at'):
                    expiry=Gtk.Label(label='Expires: '+time.strftime('%Y-%m-%d %H:%M',time.localtime(status['expires_at'])));expiry.set_xalign(0);content.pack_start(expiry,False,False,0)
                note=Gtk.Label(label="Credentials stay in the OS keyring. Changes disable this server until you enable it separately.");note.set_line_wrap(True);note.set_xalign(0);content.pack_start(note,False,False,0)
                dialog.add_button("Close",Gtk.ResponseType.CANCEL);dialog.add_button("Set / rotate bearer",101)
                oauth=dialog.add_button("OAuth sign in",102);oauth.set_sensitive(bool(status.get('trusted')))
                if status['state']!='none':dialog.add_button("Remove locally",103)
                if status.get('revocable') and status.get('trusted'):dialog.add_button("Revoke and remove",104)
                if status.get('refreshable') and status.get('trusted'):dialog.add_button("Refresh OAuth",105)
                if status.get('cleanup_pending'):dialog.add_button("Clean inactive entries",106)
                dialog.set_default_response(Gtk.ResponseType.CANCEL);dialog.show_all();response=dialog.run();dialog.destroy()
                if response not in (101,102,103,104,105,106):break
                try:
                    if response==101:
                        entry_dialog=Gtk.Dialog(title="Set bearer credential",transient_for=window,modal=True);style_native(entry_dialog);box=entry_dialog.get_content_area();box.set_border_width(14);box.set_spacing(10)
                        text=Gtk.Label(label="Enter the token for this exact server and endpoint:\n"+endpoint);text.set_line_wrap(True);box.pack_start(text,False,False,0)
                        entry=Gtk.Entry();entry.set_visibility(False);entry.set_input_purpose(Gtk.InputPurpose.PASSWORD);entry.set_activates_default(True);entry.set_max_length(6144);box.pack_start(entry,False,False,0)
                        entry_dialog.add_button("Cancel",Gtk.ResponseType.CANCEL);entry_dialog.add_button("Store securely",Gtk.ResponseType.OK);entry_dialog.set_default_response(Gtk.ResponseType.CANCEL);entry_dialog.show_all();entry.grab_focus();answer=entry_dialog.run();secret=entry.get_text() if answer==Gtk.ResponseType.OK else None;entry.set_text('');entry_dialog.destroy()
                        if secret is None:continue
                        try:status=task("Store credential in OS keyring",lambda _:call('bearer',revision,secret),False)
                        finally:secret=None
                    elif response==105:
                        if not self._mcp_confirm(window,"Refresh OAuth credential?",endpoint+"\nAn explicit refresh request will be sent to the bound issuer. The server will stay disabled until enabled separately.","Refresh"):continue
                        status=task("Refresh OAuth credential",lambda _:call('refresh',revision),False)
                    elif response==106:
                        if not self._mcp_confirm(window,"Clean inactive MCP keyring entries?","Only orphaned entries from prior credential changes will be removed. Active credentials will not be deleted.","Clean"):continue
                        status=task("Clean inactive credential entries",lambda _:call('cleanup',revision),False)
                    elif response in (103,104):
                        remote=response==104
                        if not self._mcp_confirm(window,"Revoke and remove MCP authentication?" if remote else "Remove local MCP authentication?",endpoint+"\n"+("The issuer will receive token revocation requests. The server will be disabled." if remote else "This deletes the local association. It does not revoke the remote grant."),"Revoke and remove" if remote else "Remove locally"):continue
                        status=task("Revoke and remove" if remote else "Remove credential",lambda _:call('revoke' if remote else 'remove',revision),False)
                    elif response==102:
                        if not self._mcp_confirm(window,"Discover MCP OAuth?",endpoint+"\nNo server tool will run. Discover the advertised authorization server over HTTPS.","Discover"):continue
                        task("Verify saved MCP configuration",lambda _:call('authorize',revision),False)
                        resource=task("Discover protected resource",lambda cancel:discover_mcp_oauth(endpoint,cancel))
                        choose=Gtk.Dialog(title="Select OAuth issuer",transient_for=window,modal=True);style_native(choose);box=choose.get_content_area();box.set_border_width(14);box.set_spacing(8)
                        label=Gtk.Label(label="Select the advertised authorization server. Verify its identity before continuing.");label.set_line_wrap(True);box.pack_start(label,False,False,0)
                        combo=Gtk.ComboBoxText();[combo.append_text(v) for v in resource['issuers']];combo.set_active(0);box.pack_start(combo,False,False,0)
                        choose.add_button("Cancel",Gtk.ResponseType.CANCEL);choose.add_button("Continue",Gtk.ResponseType.OK);choose.set_default_response(Gtk.ResponseType.CANCEL);choose.show_all();answer=choose.run();issuer=combo.get_active_text();choose.destroy()
                        if answer!=Gtk.ResponseType.OK:continue
                        discovery=task("Discover authorization metadata",lambda cancel:discover_mcp_issuer(resource,issuer,cancel))
                        registration=Gtk.Dialog(title="OAuth public client and scopes",transient_for=window,modal=True);style_native(registration);box=registration.get_content_area();box.set_border_width(14);box.set_spacing(8)
                        info=Gtk.Label(label="Issuer: "+issuer+"\nResource: "+endpoint);info.set_line_wrap(True);info.set_xalign(0);box.pack_start(info,False,False,0)
                        info=Gtk.Label(label="Use your own registered public-client ID or owner-published Client ID Metadata Document URL. Leave empty only to explicitly register a new AccordCode Desktop client.");info.set_line_wrap(True);box.pack_start(info,False,False,0)
                        client=Gtk.Entry();client.set_placeholder_text("Registered public-client ID / HTTPS metadata URL");client.set_max_length(1024);box.pack_start(client,False,False,0)
                        redirect_path='/mcp/oauth/callback/'+__import__('hashlib').sha256(issuer.encode()).hexdigest()[:16]
                        redirect_note=Gtk.Label(label="Register a native loopback redirect with dynamic port: http://127.0.0.1"+redirect_path);redirect_note.set_line_wrap(True);redirect_note.set_selectable(True);box.pack_start(redirect_note,False,False,0)
                        scopes=Gtk.Entry();scopes.set_text(' '.join(discovery['required_scopes']));scopes.set_placeholder_text("Optional space-separated scopes");box.pack_start(scopes,False,False,0)
                        scope_note=Gtk.Label(label="Advertised scopes: "+(', '.join(discovery['scopes']) or 'none')+"\nRequired: "+(', '.join(discovery['required_scopes']) or 'none'));scope_note.set_line_wrap(True);box.pack_start(scope_note,False,False,0)
                        registration.add_button("Cancel",Gtk.ResponseType.CANCEL);registration.add_button("Prepare authorization",Gtk.ResponseType.OK);registration.set_default_response(Gtk.ResponseType.CANCEL);registration.show_all();answer=registration.run();client_id=client.get_text().strip();requested=scopes.get_text().split();registration.destroy()
                        if answer!=Gtk.ResponseType.OK:continue
                        if not client_id and not self._mcp_confirm(window,"Register a new public AccordCode client?",issuer+"\nThis sends only public client metadata and the exact loopback redirect. It does not access an account.","Register"):continue
                        # Recheck revision/trust before any registration/browser action.
                        task("Verify saved MCP configuration",lambda _:call('authorize',revision),False)
                        attempt=task("Prepare OAuth authorization",lambda cancel:McpOAuthAttempt(discovery,client_id,requested,cancel))
                        try:
                            if not self._mcp_confirm(window,"Open the authorization browser?",issuer+"\nResource: "+endpoint+"\nClient: "+attempt.client_id+"\nScopes: "+(' '.join(requested) or 'provider default')+"\nChoose the account and approve only the requested access in your browser.","Open browser"):continue
                            task("Verify saved MCP configuration",lambda _:call('authorize',revision),False)
                            browser_url=task("Verify browser authorization destination",lambda cancel:attempt.validate_browser_destination(cancel))
                            Gtk.show_uri_on_window(window,browser_url,Gdk.CURRENT_TIME)
                            credential=task("Waiting for OAuth consent and callback",lambda cancel:attempt.finish(cancel))
                            # The Rust keyring commit verifies the exact saved revision again.
                            try:status=task("Store OAuth credential securely",lambda _:call('oauth',revision,credential),False)
                            finally:credential.clear()
                        finally:attempt.close()
                    cleanup=status.get('cleanup_pending')
                    if status.get('legacy_detached'):error(window,"The legacy unbound reference is detached. Its old keyring entry was not deleted because it may be shared; review it separately in the OS keyring.")
                    self._mcp_notify_change()
                    if cleanup:error(window,"The configuration is saved, but inactive keyring entries remain. Use Clean inactive entries to retry.")
                    status=task("Read MCP authentication status",lambda _:call('status'),False)
                except McpAuthError as exc:
                    message=str(exc)
                    if response==102 and "cancelled" in message.lower():message+=" No credential was stored. If you already granted access in the browser, review or revoke that grant at the issuer."
                    error(window,message);self._mcp_notify_change();status=task("Refresh MCP authentication status",lambda _:call('status'),False)
                except Exception:
                    error(window,"MCP OAuth could not open or complete the native authorization flow.");self._mcp_notify_change();status=task("Refresh MCP authentication status",lambda _:call('status'),False)
        except McpAuthError as exc:error(window,str(exc))
        finally:self.mcp_auth_busy=False
        return False

    def policy(self, view, decision, kind, window, origin):
        if kind == WebKit2.PolicyDecisionType.RESPONSE:
            return False
        action = decision.get_navigation_action()
        uri = action.get_request().get_uri()
        if kind == WebKit2.PolicyDecisionType.NAVIGATION_ACTION and uri.startswith(origin + "/"):
            return False
        decision.ignore()
        if workspace_view(window) is not view or window not in self.windows:
            return True
        def defer(callback, *args):
            def run():
                if window in self.windows and workspace_view(window) is view:
                    callback(*args)
                return False
            GLib.idle_add(run)
        if action.is_user_gesture():
            # Settings and ordinary public links originate only in the trusted
            # workspace WebView, by an actual user click. The isolated public
            # WebView has its own policy and never reaches this handler.
            workspace_origin = (view.get_uri() or "").startswith(origin + "/")
            if workspace_origin:
                if (kind == WebKit2.PolicyDecisionType.NAVIGATION_ACTION
                        and uri.rstrip("/") == "accordcode://project/full-auto"):
                    defer(self.choose, window, True)
                    return True
                if uri.rstrip("/") == "accordcode://notifications/settings":
                    defer(self.system_notification_settings, window)
                    return True
                preference = re.fullmatch(r"accordcode://browser/preferences/(system|embedded)/?",uri)
                if preference:
                    defer(self.set_browser_link_target, window, preference[1])
                    return True
                if uri.rstrip("/")=="accordcode://browser/open":
                    defer(self.show_browser,window)
                    return True
                if uri.rstrip("/")=="accordcode://browser/reset":
                    defer(self.reset_browser,window)
                    return True
                clicked=clicked_link_url(uri,getattr(window,"_accord_browser_link_nonce",None))
                if clicked is not None:
                    defer(self.open_clicked_public_link,window,clicked)
                    return True
                # Direct external navigation stays denied. WebKit's privileged
                # evaluate_javascript can otherwise report a synthetic click as
                # a user gesture; only the trusted DOM capture bridge qualifies.
            auth = re.fullmatch(r"accordcode://mcp-auth/([a-zA-Z0-9_][a-zA-Z0-9_-]{0,79})\?revision=([0-9a-f]{64})", uri)
            if auth and kind == WebKit2.PolicyDecisionType.NAVIGATION_ACTION and (view.get_uri() or "").startswith(origin + "/"):
                defer(self.open_mcp_auth,window,*auth.groups());return True
            voice = re.fullmatch(r"accordcode://voice/(start|stop|cancel)/?", uri)
            if voice and kind == WebKit2.PolicyDecisionType.NAVIGATION_ACTION and (view.get_uri() or "").startswith(origin + "/"):
                defer(self.voice_action, window, voice[1])
                return True
            opened = re.fullmatch(r"accordcode://workspace/([0-9a-f]{64})", uri)
            if opened and workspace_origin and kind == WebKit2.PolicyDecisionType.NAVIGATION_ACTION:
                defer(self.switch_open_project, window, opened[1])
                return True
            recent = re.fullmatch(r"accordcode://(resume|folder)/([a-zA-Z0-9_][a-zA-Z0-9_-]{0,127})", uri)
            if recent:
                defer(self.open_recent, window, *recent.groups())
                return True
            account = re.fullmatch(r"accordcode://connections/chatgpt/(reauth|signout)/([a-f0-9]{32})", uri)
            if account:
                callback = self.open_chatgpt if account[1] == "reauth" else self.signout_chatgpt
                defer(callback, window, account[2])
                return True
            preset = re.fullmatch(r"accordcode://connections/new/([a-z]+)", uri.rstrip("/"))
            if preset and preset[1] in API_PRESETS:
                defer(self.connection_settings, window, True, preset[1])
                return True
            native_client = re.fullmatch(r"accordcode://clients/(claude|codex|opencode)", uri.rstrip("/"))
            if native_client:
                defer(self.clients,window,native_client[1])
                return True
            actions = {"accordcode://quit": Gtk.main_quit,
                       "accordcode://minimize": window.iconify,
                       "accordcode://maximize": window.unmaximize if window.is_maximized() else window.maximize,
                       "accordcode://close": window.close,
                       "accordcode://new": lambda: self.new_task(window),
                       "accordcode://settings": lambda: self.open_settings(window),
                       "accordcode://check-updates": lambda: self.check_updates(window),
                       "accordcode://connections/new": lambda: self.connection_settings(window, new=True),
                       "accordcode://connections/oauth": lambda: self.open_oauth(window),
                       "accordcode://connections/chatgpt": lambda: self.open_chatgpt(window),
                       "accordcode://connections/chatgpt/usage": lambda: self.open_chatgpt_usage(window),
                       "accordcode://connections": lambda: self.connection_settings(window),
                       "accordcode://clients": lambda: self.clients(window),
                       "accordcode://browser": lambda: self.open_browser(window),
                       "accordcode://browser/close": lambda: self.close_browser(window, True),
                       "accordcode://project": lambda: self.choose(window)}
            callback = actions.get(uri.rstrip("/"))
            if callback:
                defer(callback)
        return True

    def shortcut(self, window, event):
        modifiers = Gdk.ModifierType
        masked = event.state & (modifiers.CONTROL_MASK | modifiers.SHIFT_MASK |
                                modifiers.MOD1_MASK | modifiers.SUPER_MASK | modifiers.META_MASK)
        ctrl = modifiers.CONTROL_MASK
        shift = modifiers.SHIFT_MASK
        key = event.keyval
        lower = Gdk.keyval_to_lower(key)
        # Native commands are exact chords; never consume AltGr or unrelated
        # Ctrl+Shift variants such as Ctrl+Shift+B. GTK/WebKit handles text input.
        if masked == ctrl | shift and lower == Gdk.KEY_n:
            self.new_task(window)
            return True
        zoom_in = key in (Gdk.KEY_plus, Gdk.KEY_KP_Add) or (key == Gdk.KEY_equal and masked == ctrl)
        if (masked == ctrl and (zoom_in or key in (Gdk.KEY_minus, Gdk.KEY_KP_Subtract, Gdk.KEY_0, Gdk.KEY_KP_0))) or (
                masked == ctrl | shift and key == Gdk.KEY_plus):
            view = workspace_view(window)
            if view is not None:
                if key in (Gdk.KEY_0, Gdk.KEY_KP_0):
                    level = 1.0
                else:
                    level = max(.7, min(1.5, round(view.get_zoom_level() + (.1 if zoom_in else -.1), 2)))
                view.set_zoom_level(level)
                return True
            return False
        if masked != ctrl:
            return False
        panel = self.browsers.get(self.windows.get(window))
        if panel is not None and not panel.closed and panel.parent is window:
            if lower == Gdk.KEY_l:
                panel.address.grab_focus()
                panel.address.select_region(0, -1)
                return True
            focus = window.get_focus()
            if lower == Gdk.KEY_w and focus is not None and focus.is_ancestor(panel.widget):
                panel.close()
                return True
        action = {Gdk.KEY_o: lambda: self.choose(window),
                  Gdk.KEY_w: window.close, Gdk.KEY_q: Gtk.main_quit,
                  Gdk.KEY_b: lambda: self.open_browser(window),
                  Gdk.KEY_comma: lambda: self.open_settings(window)}.get(lower)
        if action:
            action()
            return True
        return False

    def close(self, window, event):
        self.cancel_voice(window)
        for panel in list(self.browsers.values()):
            panel.suspend()
        for panel in self.client_windows.values():
            panel.hide()
        window.hide()
        return True

    def stop(self):
        self.notification_stopping = True
        if self.notification_timer:
            GLib.source_remove(self.notification_timer)
            self.notification_timer = None
        for panel in list(self.browsers.values()):
            panel.close()
        for endpoint in list(self.browser_endpoints.values()):
            endpoint.stop()
        self.browser_endpoints.clear()
        for session in list(self.voice_sessions.values()):
            session.cancel()
        for session in list(self.voice_sessions.values()):
            session.worker.join(timeout=5)
        self.voice_sessions.clear()
        for panel in list(self.client_windows.values()):
            panel.destroy()
        for proc, *_ in self.servers.values():
            stop_process(proc)
            proc.stdout.close()
        self.servers.clear()
        self.host_grants.clear()
        self.full_grants.clear()


def acquire_instance_lock(storage):
    """Fallback against duplicate hosts when the session bus is unavailable.

    The file is never used as an IPC or credential transport. Keep the
    descriptor open for the host lifetime; the kernel releases it on exit.
    """
    fd = os.open(storage / ".desktop-instance.lock",
                 os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    try:
        info = os.fstat(fd)
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                or info.st_nlink != 1 or info.st_mode & 0o077):
            raise OSError("Unsafe instance lock")
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return fd
    except BaseException:
        os.close(fd)
        raise


def main():
    parser = argparse.ArgumentParser()
    desktop = Path.home() / "Desktop"
    parser.add_argument("--cwd", type=Path)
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
    # One instance per storage/profile on the user's graphical session bus.
    # A second launch restores the existing window; explicit paths use the
    # primary owner's normal native permission checks, not a second process.
    identity = "su.accordcode.Desktop.p" + hashlib.sha256(os.fsencode(args.storage)).hexdigest()[:32]
    application = Gio.Application(application_id=identity)
    try:
        application.register(None)
    except GLib.Error:
        # A session bus is generally available with a desktop environment.
        # Without it, normal in-process navigation still uses one window.
        application = None
    if application is not None and application.get_is_remote():
        if args.cwd is not None or args.full_access or args.host_environment:
            application.activate_action("open-project", GLib.Variant("(ssbb)", (
                str(args.cwd.resolve()) if args.cwd is not None else "", args.sandbox,
                args.full_access, args.host_environment)))
        else:
            application.activate()
        return
    try:
        instance_lock = acquire_instance_lock(args.storage)
    except BlockingIOError:
        print("AccordCode is already running. Restore it from the tray.", file=sys.stderr)
        return
    except OSError:
        parser.exit(1, "Cannot safely open AccordCode's desktop instance lock. Check private storage permissions.\n")
    app = Desktop(args)
    if application is not None:
        application.connect("activate", lambda *_: app.show())
        open_project = Gio.SimpleAction.new("open-project", GLib.VariantType.new("(ssbb)"))
        def open_existing(_action, parameter):
            raw, sandbox, full, host = parameter.unpack()
            current = next(iter(app.windows), None)
            app.show()
            if sandbox != args.sandbox:
                error(current, "Quit AccordCode before changing the sandbox.")
                return
            folder = Path(raw) if raw else app.windows.get(current)
            if folder is not None and folder.is_dir():
                # Unspecified grants preserve running workspace permissions, but
                # explicit elevation still passes native owner confirmation.
                folder = folder.resolve()
                running = folder in app.servers and app.servers[folder][0].poll() is None
                if host and not app.host_grants.get(folder, False):
                    error(current, "Enable SSH access using the Open project dialog.")
                    return
                app.new(folder, host_environment=app.host_grants.get(folder, False) if running else False,
                        full_access=True if full else (None if running else False), parent=current)
        open_project.connect("activate", open_existing)
        application.add_action(open_project)
    add_unix_signal = getattr(GLibUnix, "signal_add", None) or GLib.unix_signal_add
    for sig in (signal.SIGTERM, signal.SIGINT):
        add_unix_signal(GLib.PRIORITY_DEFAULT, sig, Gtk.main_quit)
    try:
        app.new(args.cwd or (desktop if desktop.is_dir() else None))
        if app.windows:
            Gtk.main()
    finally:
        try:
            app.stop()
        finally:
            os.close(instance_lock)


if __name__ == "__main__":
    main()
