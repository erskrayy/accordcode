#!/usr/bin/env python3
"""Credential-free, real GTK/WebKit smoke of the desktop controls (display required)."""
import json
import os
from pathlib import Path
import sys
import tempfile
import time
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "desktop"))
from desktop import Desktop, GLib, Gtk, WebKit2  # noqa: E402


def main():
    if not Gtk.init_check()[0]:
        raise RuntimeError("A real X11 or Wayland display is required")
    with tempfile.TemporaryDirectory(prefix="accordcode-native-ui-") as name:
        temp = Path(name)
        storage, work = temp / "storage", temp / "project"
        storage.mkdir(mode=0o700)
        work.mkdir(mode=0o700)
        (storage / "connections.json").write_text(json.dumps({
            "version": 1, "connections": [{"id": "fixture", "name": "Fixture",
            "base_url": "http://127.0.0.1:9/v1", "protocol": "open_ai_chat_completions",
            "auth": {"type": "api_key", "data": "unused-fixture"}, "model_ids": ["fixture-model"]}],
            "pending_cleanup": [], "selected_connection": "fixture"}))
        os.chmod(storage / "connections.json", 0o600)
        app = Desktop(SimpleNamespace(storage=storage, sandbox="workspace-write"))
        loop = GLib.MainLoop()
        def evaluate(script):
            result = []
            def done(view, response):
                try:
                    result.append(view.evaluate_javascript_finish(response).to_string())
                except Exception as error:
                    result.append(error)
                loop.quit()
            def timeout():
                result.append(RuntimeError("WebKit evaluation timed out"))
                loop.quit()
                return False
            timer = GLib.timeout_add(3000, timeout)
            view.evaluate_javascript(script, -1, None, None, None, done)
            loop.run()
            if result and not isinstance(result[0], Exception):
                GLib.source_remove(timer)
                return result[0]
            raise result[0]
        def expect(expression):
            deadline = time.monotonic() + 12
            while time.monotonic() < deadline:
                try:
                    if evaluate(expression) == "true": return
                except Exception:
                    pass
                GLib.timeout_add(100, loop.quit)
                loop.run()
            raise AssertionError(expression)
        def capture(name):
            directory = os.environ.get("ACCORDCODE_SCREENSHOTS")
            if directory:
                import gi
                gi.require_foreign("cairo")
                output = Path(directory)
                output.mkdir(parents=True, exist_ok=True)
                # Snapshot the actual WebKitGTK view after its layout/paint.
                GLib.timeout_add(400, loop.quit)
                loop.run()
                outcome = []
                def snapshot_done(widget, response):
                    try:
                        surface = widget.get_snapshot_finish(response)
                        surface.write_to_png(str(output / name))
                        outcome.append(True)
                    except Exception as error:
                        outcome.append(error)
                    loop.quit()
                timer = GLib.timeout_add(4000, loop.quit)
                view.get_snapshot(WebKit2.SnapshotRegion.VISIBLE, WebKit2.SnapshotOptions.NONE,
                                  None, snapshot_done)
                loop.run()
                if not outcome or outcome[0] is not True:
                    raise RuntimeError(f"Screenshot failed: {outcome}")
                GLib.source_remove(timer)
        try:
            app.new(work)
            window = next(iter(app.windows))
            view = window.get_child()
            expect("!document.querySelector('#app-shell').hidden && document.querySelector('#model-select option')?.textContent === 'fixture-model'")
            expect("!!document.querySelector('.work-mascot').getBoundingClientRect().width && document.querySelector('#send-btn').disabled")
            expect("document.documentElement.dataset.season === ((new Date().getMonth()===11||new Date().getMonth()<2)?'winter':'none')")
            capture("native-start.png")
            evaluate("document.querySelector('#context-open').click(); true")
            expect("!!document.querySelector('#context-panel .context-heading') && !!document.querySelector('#context-panel .context-note') && !document.querySelector('#context-panel .context-gauge')")
            capture("native-context.png")
            evaluate("document.querySelector('#context-open').click(); true")
            evaluate("document.querySelector('#profile').click(); true")
            expect("document.querySelector('#account-menu').matches(':popover-open') || document.querySelector('#account-menu').classList.contains('fallback-open')")
            capture("native-profile.png")
            evaluate("document.querySelector('#settings-open').click(); true")
            expect("document.querySelector('#settings').open && document.querySelectorAll('#settings-nav [data-page]').length >= 10")
            capture("native-settings.png")
            evaluate("document.querySelector('#settings-close').click(); document.querySelector('#project-open').click(); true")
            expect("document.querySelector('#project-current-path').textContent.endsWith('/project')")
            capture("native-project.png")
            evaluate("document.querySelector('#project-open').click(); const input=document.querySelector('#prompt-input'); input.focus(); input.value='/'; input.dispatchEvent(new Event('input')); true")
            expect("!document.querySelector('#slash-menu').hidden && document.querySelector('#slash-menu').textContent.includes('/council')")
            capture("native-slash.png")
            evaluate("[...document.querySelectorAll('#slash-menu button')].find(b=>b.textContent.includes('/council')).click(); true")
            expect("document.querySelector('#mode-select').value === 'council-write' && document.querySelector('#council').hidden")
            capture("native-council.png")
            print("NATIVE_UI_OK: profile, 10+ settings pages, workspace menu, slash commands, Council mode")
        finally:
            app.stop()
            for window in list(app.windows): window.destroy()


if __name__ == "__main__":
    main()
