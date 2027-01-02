"""Installed client workspace. No credentials, session tokens or prompt logs."""
import queue
import subprocess
import threading

from gi.repository import Gdk, GLib, Gtk

from native_rpc import CLIENTS, TERMINAL, Turn, discover, launch_login


# Scoped to native dialogs and the installed-client workspace. The embedded
# WebKit application owns its own theme and is never affected by these rules.
_native_provider = None
_native_settings = None


def native_class(widget, name):
    widget.get_style_context().add_class(name)
    return widget


def native_section(title, subtitle=None):
    outer = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5)
    heading = native_class(Gtk.Label(label=title, xalign=0), "accord-section-title")
    outer.pack_start(heading, False, False, 0)
    if subtitle:
        note = native_class(Gtk.Label(label=subtitle, xalign=0, wrap=True), "accord-muted")
        outer.pack_start(note, False, False, 0)
    surface = native_class(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5), "accord-surface")
    outer.pack_start(surface, True, True, 0)
    return outer, surface


def native_primary(button):
    if button is not None:
        native_class(button, "accord-primary")
    return button


def style_native(window):
    """Use a shared, accessible light/dark palette and system font."""
    global _native_provider, _native_settings
    native_class(window, "accord-native")
    if _native_provider is not None:
        return window
    provider = Gtk.CssProvider()
    settings = Gtk.Settings.get_default()

    def update(*_):
        import os
        theme = (os.environ.get("GTK_THEME", "") + " " + settings.get_property("gtk-theme-name")).lower()
        dark = settings.get_property("gtk-application-prefer-dark-theme") or "dark" in theme
        if dark:
            values = {
                "background":"#111315","surface":"#191c20","field":"#22262b","hover":"#2b3136",
                "text":"#e4e8ec","muted":"#9faab5","line":"#3a424a","accent":"#9bcbff",
                "accent_text":"#142b3f","focus":"#9bcbff","selection":"#253b50",
            }
        else:
            values = {
                "background":"#f3f5f7","surface":"#ffffff","field":"#e8ecf0","hover":"#dfe5eb",
                "text":"#232930","muted":"#5f6b77","line":"#cfd7df","accent":"#265e90",
                "accent_text":"#ffffff","focus":"#265e90","selection":"#d8e7f5",
            }
        css = """
            .accord-native { background-color: BACKGROUND; color: TEXT; font-size:13px; }
            .accord-native headerbar, .accord-native .titlebar {
                background: BACKGROUND; background-image:none; border:none;
                box-shadow:none; min-height:28px; padding: 2px 7px; color:TEXT;
            }
            .accord-native .titlebar .title { font-weight:600; font-size:13px; }
            .accord-native .titlebar .subtitle { color:MUTED; font-size:11px; }
            .accord-native headerbar button.titlebutton, .accord-native .titlebar button.titlebutton {
                padding:3px 6px; min-width:17px; min-height:20px;
                background-color:transparent; border-radius:7px;
            }
            .accord-native headerbar button.titlebutton:hover { background-color:HOVER; }
            .accord-native label { color:TEXT; }
            .accord-native .accord-muted { color:MUTED; font-size:12px; }
            .accord-native .accord-section-title {
                color:MUTED; font-weight:600; font-size:11px;
                margin: 1px 2px 0 2px;
            }
            .accord-native .accord-heading {
                font-size:14px; font-weight:600;
            }
            .accord-native .accord-surface {
                border-radius:8px; padding:4px 5px; background-color:SURFACE;
            }
            .accord-native .accord-status {
                border-radius:7px; padding:4px 6px; background-color:SURFACE; color:MUTED;
                font-size:12px;
            }
            .accord-native .accord-footer { padding-top:3px; }
            .accord-native button, .accord-native combobox button {
                border:none; background-image:none; box-shadow:none;
                color:TEXT; background-color:FIELD; border-radius:8px;
                padding:4px 9px; min-height:20px; font-weight:500;
            }
            .accord-native button:hover, .accord-native combobox button:hover {
                background-color:HOVER; border-color:transparent;
            }
            .accord-native button:focus, .accord-native entry:focus,
            .accord-native combobox button:focus {
                box-shadow:inset 0 0 0 2px FOCUS;
            }
            .accord-native button:disabled, .accord-native entry:disabled,
            .accord-native combobox button:disabled { opacity:0.48; }
            .accord-native button.accord-primary, .accord-native button.suggested-action {
                background-color:ACCENT; background-image:none; color:ACCENT_TEXT; font-weight:600;
            }
            .accord-native button.accord-primary:hover, .accord-native button.suggested-action:hover {
                background-color:shade(ACCENT,0.94);
            }
            .accord-native button.accord-primary label, .accord-native button.suggested-action label {
                color:ACCENT_TEXT; text-shadow:none;
            }
            .accord-native button label { text-shadow:none; }
            .accord-native entry {
                border:none; border-radius:8px; background-image:none;
                background-color:FIELD; color:TEXT; box-shadow:none;
                padding:4px 7px; min-height:20px;
            }
            .accord-native entry placeholder { color:MUTED; }
            .accord-native entry selection, .accord-native textview text selection {
                background-color:SELECTION; color:TEXT;
            }
            .accord-native treeview.view {
                background-color:SURFACE; color:TEXT; border:none;
            }
            .accord-native treeview.view:selected, .accord-native treeview.view:selected:focus {
                background-color:SELECTION; color:TEXT;
            }
            .accord-native treeview.view:hover { background-color:HOVER; }
            .accord-native check {
                background-image:none; background-color:FIELD; color:TEXT;
                border:1px solid LINE; border-radius:5px; box-shadow:none;
                min-width:14px; min-height:14px;
            }
            .accord-native check:checked {
                background-image:none; background-color:ACCENT;
                color:ACCENT_TEXT; border-color:ACCENT;
            }
            .accord-native check:focus { box-shadow:0 0 0 2px FOCUS; }
            .accord-native scrolledwindow, .accord-native viewport {
                border:none; background-color:transparent;
            }
            .accord-native textview, .accord-native textview text {
                background-color:SURFACE; color:TEXT; border:none;
            }
            .accord-native scrollbar { background-color:transparent; }
            .accord-native scrollbar slider {
                background-color:LINE; border:none; border-radius:5px; min-width:5px; min-height:5px;
            }
            .accord-native separator { background-color:LINE; }
            .accord-native .dialog-action-area { padding:5px 8px; }
            .accord-native .accord-composer {
                border:1px solid LINE; border-radius:10px;
                padding:5px; background-color:SURFACE;
            }
        """
        # Distinct uppercase placeholders, not provider/user strings.
        import re
        css = re.sub(r"\b(" + "|".join(key.upper() for key in values) + r")\b",
                     lambda match: values[match.group(0).lower()], css)
        provider.load_from_data(css.encode("utf-8"))

    update()
    Gtk.StyleContext.add_provider_for_screen(window.get_screen(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
    settings.connect("notify::gtk-theme-name", update)
    settings.connect("notify::gtk-application-prefer-dark-theme", update)
    _native_provider, _native_settings = provider, settings
    return window


class ClientWindow(Gtk.Window):
    def __init__(self, parent, binary, storage, folder, sandbox, selected=None):
        super().__init__(title="Installed clients", transient_for=parent, destroy_with_parent=True)
        self.binary, self.storage, self.folder = binary, storage, folder
        self.read_only = sandbox == "read-only"
        self.catalog, self.pending, self.turn = {}, {}, None
        self.session = None
        self.resume_allowed = False
        self.dead = False
        self.refreshing = False
        self.has_turn = False
        self.login_process = None
        self.usage = ""
        bar = Gtk.HeaderBar(title="Installed clients", show_close_button=True)
        bar.set_tooltip_text(str(folder))
        self.set_titlebar(bar)
        style_native(self)
        self.set_default_size(430, 500)
        self.connect("destroy", self.shutdown)
        layout = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, margin=9)
        self.add(layout)
        client_group, header = native_section("CLIENT")
        selector = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
        self.combo = Gtk.ComboBoxText()
        for ident, (name, _) in CLIENTS.items():
            self.combo.append(ident, name)
        if selected not in CLIENTS or not self.combo.set_active_id(selected):
            self.combo.set_active(0)
        self.combo.set_hexpand(True)
        selector.pack_start(self.combo, True, True, 0)
        self.refresh_btn = Gtk.Button(label="Refresh")
        self.refresh_btn.connect("clicked", lambda *_: self.refresh())
        selector.pack_end(self.refresh_btn, False, False, 0)
        header.pack_start(selector, False, False, 0)
        actions = Gtk.Box(spacing=6)
        self.login_btn = Gtk.Button(label="Sign in…")
        self.login_btn.connect("clicked", self.login)
        native_primary(self.login_btn)
        actions.pack_start(self.login_btn, True, True, 0)
        self.fresh = Gtk.Button(label="New conversation")
        self.fresh.connect("clicked", lambda *_: self.reset())
        actions.pack_end(self.fresh, True, True, 0)
        header.pack_start(actions, False, False, 0)
        self.help = native_class(Gtk.Label(xalign=0, wrap=True, selectable=True), "accord-muted")
        self.help.set_max_width_chars(40)
        header.pack_start(self.help, False, False, 0)
        self.trust = Gtk.CheckButton(label="I trust this workspace to run installed clients")
        self.trust.get_child().set_line_wrap(True)
        self.trust.get_child().set_max_width_chars(36)
        self.trust.set_tooltip_text("The client may run project hooks and tools using its own permissions.")
        header.pack_start(self.trust, False, False, 0)
        layout.pack_start(client_group, False, False, 0)
        self.trust.connect("toggled", lambda *_: self.controls())
        self.log = Gtk.TextView(editable=False, cursor_visible=False, wrap_mode=Gtk.WrapMode.WORD_CHAR,
                                left_margin=6, right_margin=6, top_margin=5, bottom_margin=5)
        transcript, transcript_body = native_section("CONVERSATION")
        scroll = Gtk.ScrolledWindow()
        scroll.set_min_content_height(55)
        scroll.add(self.log)
        transcript_body.pack_start(scroll, True, True, 0)
        layout.pack_start(transcript, True, True, 0)
        self.status = native_class(Gtk.Label(xalign=0, wrap=True), "accord-status")
        layout.pack_start(self.status, False, False, 0)
        self.actions = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        layout.pack_start(self.actions, False, False, 0)
        self.input = Gtk.TextView(wrap_mode=Gtk.WrapMode.WORD_CHAR, left_margin=8, right_margin=8)
        self.input.connect("key-press-event", self.shortcut)
        self.input.set_tooltip_text("Instruction for the selected client. Review before sending.")
        composer = native_class(Gtk.ScrolledWindow(), "accord-composer")
        composer.set_size_request(-1, 58)
        composer.add(self.input)
        layout.pack_start(composer, False, False, 0)
        footer = Gtk.Box(spacing=8)
        self.stop = Gtk.Button(label="Stop")
        self.stop.connect("clicked", lambda *_: self.cancel())
        footer.pack_start(self.stop, False, False, 0)
        self.send = native_primary(Gtk.Button(label="Send to client"))
        self.send.connect("clicked", lambda *_: self.submit())
        footer.pack_end(self.send, False, False, 0)
        layout.pack_start(footer, False, False, 0)
        self.input.get_buffer().connect("changed", lambda *_: self.controls())
        self.combo.connect("changed", lambda *_: self.reset())
        self.show_all()
        self.refresh()

    def login(self, *_):
        if not self.login_btn.get_sensitive() or self.turn or self.read_only:
            return
        try:
            self.login_process = launch_login(self.combo.get_active_id(), self.folder)
            self.status.set_text("Finish sign-in in the native client's terminal, then refresh.")
            self.controls()
            GLib.timeout_add(500, self.poll_login)
        except (ValueError, OSError):
            self.status.set_text("Login terminal unavailable. Run the displayed command in your terminal.")

    def poll_login(self):
        if self.dead or self.login_process is None:
            return False
        # Some terminal launchers return before the vendor process; never
        # interpret launcher exit as authentication success.
        if self.login_process.poll() is None:
            return True
        self.login_process = None
        self.controls()
        if not self.turn and not self.refreshing:
            self.status.set_text("Login launcher exited. Finish sign-in if still open; use Refresh to check installed clients.")
        return False

    def refresh(self):
        if self.refreshing or self.turn:
            return
        self.refreshing = True
        self.controls()
        self.status.set_text("Checking installed clients…")

        def worker():
            try:
                catalog = discover(self.binary, self.storage, self.folder)
            except (ValueError, OSError, KeyError, TypeError, subprocess.SubprocessError):
                catalog = None
            GLib.idle_add(self.discovered, catalog)

        threading.Thread(target=worker, daemon=True).start()

    def discovered(self, catalog):
        if self.dead:
            return False
        self.catalog = catalog or {}
        self.refreshing = False
        self.status.set_text("Choose a client and write an instruction." if catalog is not None
                             else "Could not read the client catalog. Check the engine and refresh.")
        self.controls()
        return False

    def controls(self):
        client = self.combo.get_active_id()
        name, login = CLIENTS[client]
        installed = self.catalog.get(client, {}).get("installed", False)
        self.help.set_text((f"{name} is installed." if installed else f"{name} not detected.")
                           + f" Setup command: {login}. The client manages its own account, usage and permissions. "
                             "Project tools can run outside AccordCode’s sandbox.")
        idle = self.turn is None and not self.refreshing
        for widget in (self.refresh_btn, self.combo, self.fresh):
            widget.set_sensitive(idle)
        self.login_btn.set_sensitive(idle and installed and not self.read_only
                                     and self.login_process is None)
        self.stop.set_sensitive(self.turn is not None)
        buf = self.input.get_buffer()
        text = buf.get_text(*buf.get_bounds(), True)
        self.trust.set_sensitive(idle and not self.read_only)
        can_continue = not self.has_turn or (self.session is not None and self.resume_allowed)
        self.send.set_sensitive(idle and installed and self.trust.get_active() and not self.read_only
                                and can_continue and bool(text.strip()) and len(text.encode()) <= 32768)
        if self.read_only:
            self.status.set_text("Native turns are disabled in a read-only window.")

    def append(self, text):
        buf = self.log.get_buffer()
        buf.insert(buf.get_end_iter(), text)
        if buf.get_char_count() > 180000:
            buf.delete(buf.get_start_iter(), buf.get_iter_at_offset(buf.get_char_count() - 150000))
        self.log.scroll_to_mark(buf.get_insert(), 0, True, 0, 1)

    def reset(self):
        if self.turn:
            return
        self.session, self.resume_allowed, self.has_turn = None, False, False
        self.log.get_buffer().set_text("")
        self.input.get_buffer().set_text("")
        self.status.set_text("New conversation")
        self.controls()

    def shortcut(self, widget, event):
        if event.keyval in (Gdk.KEY_Return, Gdk.KEY_KP_Enter) and event.state & Gdk.ModifierType.CONTROL_MASK:
            self.submit()
            return True
        return False

    def submit(self):
        if not self.send.get_sensitive() or self.turn:
            return
        buf = self.input.get_buffer()
        prompt = buf.get_text(*buf.get_bounds(), True)
        client = self.combo.get_active_id()
        # Never replay or silently start over if resume is unavailable.
        if self.session and not self.resume_allowed:
            self.status.set_text("This client did not confirm resume. Use New conversation to start over.")
            return
        try:
            self.turn = Turn(self.binary, self.storage, self.folder, client, prompt, self.session)
        except (OSError, ValueError):
            self.status.set_text("Cannot open the provider adapter. No prompt was sent.")
            return
        self.resume_allowed, self.has_turn, self.usage = False, True, ""
        self.append(f"\nYou\n{prompt}\n\n{CLIENTS[client][0]}\n")
        buf.set_text("")
        self.status.set_text("Starting…")
        self.controls()
        GLib.timeout_add(40, self.poll)

    def cancel(self):
        if not self.turn:
            return
        if not self.turn.control({"type": "cancel"}):
            # Startup may not have accepted the initial frame yet.
            self.turn.interrupt()
        self.stop.set_sensitive(False)
        self.status.set_text("Stopping…")

    def approval(self, event):
        ident = event["id"]
        if ident in self.pending:
            return
        row = native_class(Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6), "accord-surface")
        row.add(Gtk.Label(label=f'{event["tool"]}: {event["summary"]}', xalign=0, wrap=True,
                          selectable=True))
        buttons = Gtk.Box(spacing=8)
        for label, allow in (("Deny", False), ("Allow once", True)):
            button = Gtk.Button(label=label)
            if allow:
                native_primary(button)
            button.connect("clicked", lambda _, a=allow: self.decide(ident, a))
            buttons.add(button)
        row.add(buttons)
        self.actions.add(row)
        self.pending[ident] = row
        row.show_all()

    def decide(self, ident, allow):
        if self.turn and ident in self.pending:
            self.pending[ident].set_sensitive(False)
            if not self.turn.control({"type": "decide", "id": ident, "allow": allow}):
                self.status.set_text("Decision could not be delivered; check the client before retrying.")

    def poll(self):
        if self.dead or self.turn is None:
            return False
        for _ in range(32):
            try:
                event = self.turn.events.get_nowait()
            except queue.Empty:
                break
            kind = event["type"]
            if kind == "message":
                self.append(event["text"])
            elif kind == "approval":
                self.approval(event)
            elif kind == "approval_closed":
                row = self.pending.pop(event["id"], None)
                if row:
                    row.destroy()
            elif kind == "session":
                self.session = event["id"]
            elif kind == "session_options":
                self.resume_allowed = bool(event["resume"])
            elif kind in ("status", "progress"):
                self.status.set_text(event.get("state") or event.get("stage") or "Running")
            elif kind == "tool":
                self.status.set_text(f'{event["name"]}: {event["phase"]}')
            elif kind == "usage":
                measured = [f"{label}: {event[key]}" for key, label in (("input", "in"), ("output", "out"))
                            if event.get(key) is not None]
                if measured:
                    self.usage = f"Tokens ({event['scope']}): " + ", ".join(measured)
            elif kind in TERMINAL:
                self.turn = None
                for row in self.pending.values():
                    row.destroy()
                self.pending.clear()
                self.controls()
                info = {"finished": "Turn finished", "cancelled": "Stopped", "error": "Turn failed"}[kind]
                detail = event.get("code") or event.get("reason")
                message = info + (f": {detail}" if detail else "")
                if detail == "disconnected":
                    message += ". Check the workspace; the outcome is uncertain."
                if self.usage:
                    message += "  ·  " + self.usage
                if not self.session or not self.resume_allowed:
                    message += "  ·  Use New conversation to start again."
                self.status.set_text(message)
                return False
        return True

    def shutdown(self, *_):
        self.dead = True
        if self.turn:
            self.turn.close()
