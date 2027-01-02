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
from desktop import workspace_view, Desktop, GLib, Gtk, WebKit2  # noqa: E402


def main():
    if not Gtk.init_check()[0]:
        raise RuntimeError("A real X11 or Wayland display is required")
    with tempfile.TemporaryDirectory(prefix="accordcode-native-ui-") as name:
        temp = Path(name)
        storage, work = temp / "storage", temp / "project"
        storage.mkdir(mode=0o700)
        work.mkdir(mode=0o700)
        theme = os.environ.get("ACCORDCODE_TEST_THEME", "dark")
        if theme not in ("dark", "glass", "oled"):
            raise ValueError("Unsupported native fixture theme")
        (storage / "desktop-preferences.json").write_text(json.dumps({"theme": theme}))
        (storage / "connections.json").write_text(json.dumps({
            "version": 1, "connections": [{"id": "fixture", "name": "Fixture",
            "base_url": "http://127.0.0.1:9/v1", "protocol": "open_ai_chat_completions",
            "auth": {"type": "api_key", "data": "unused-fixture"}, "model_ids": ["fixture-model", "alternate-model"]}],
            "pending_cleanup": [], "selected_connection": "fixture"}))
        os.chmod(storage / "connections.json", 0o600)
        os.environ["HOME"] = str(temp)
        skill = temp / ".claude/skills/native-review/SKILL.md"
        skill.parent.mkdir(parents=True)
        skill.write_text("---\nname: native-review\ndescription: Check work.\n---\nReview changes.\n")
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
                output = Path(directory)
                output.mkdir(parents=True, exist_ok=True)
                # Snapshot the actual WebKitGTK view after its layout/paint.
                GLib.timeout_add(400, loop.quit)
                loop.run()
                try:
                    gi.require_foreign("cairo")
                except ImportError:
                    # Some minimal GTK QA environments ship GdkPixbuf but not
                    # the Python cairo bridge. Capture the actual native window.
                    from gi.repository import Gdk
                    pixels = Gdk.pixbuf_get_from_window(window.get_window(), 0, 0,
                        window.get_allocated_width(), window.get_allocated_height())
                    if pixels is None:
                        raise RuntimeError("Native GTK window capture failed")
                    pixels.savev(str(output / name), "png", [], [])
                    return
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
            view = workspace_view(window)
            expect("!document.querySelector('#app-shell').hidden && document.querySelector('#model-select option')?.textContent === 'fixture-model'")
            expect("!!document.querySelector('.work-mascot').getBoundingClientRect().width && document.querySelector('#send-btn').disabled")
            expect("document.documentElement.dataset.season === ((new Date().getMonth()===11||new Date().getMonth()<2)?'winter':'none')")
            expect(f"document.documentElement.dataset.theme === {json.dumps(theme)}")
            expect("document.querySelector('.home-greeting').getBoundingClientRect().height>0 && document.querySelector('.work-mascot').getBoundingClientRect().y<innerHeight*0.65")
            expect("document.querySelector('#sidebar-settings-icon').getBoundingClientRect().width>0")
            if theme in ("oled", "glass"):
                expect("document.querySelector('#composer-project').getBoundingClientRect().bottom <= document.querySelector('#prompt-input').getBoundingClientRect().top")
                expect("document.querySelector('#model-open').getBoundingClientRect().left < document.querySelector('#mode-open').getBoundingClientRect().left")
            capture("native-start.png")
            expect("!document.querySelector('#mode-top') && document.querySelector('#model-provider').textContent === 'Fixture'")
            evaluate("document.querySelector('#model-open').click(); true")
            expect("document.querySelector('#model-results button[aria-pressed=true]')?.textContent === 'fixture-model'")
            capture("native-models.png")
            # A native profile save / focus refresh must not invalidate an
            # already-open model picker or lose its focused row.
            evaluate("""window.oldOption = document.querySelectorAll('#model-select option')[1];
                window.oldModelRow = [...document.querySelectorAll('#model-results button')].find(e=>e.textContent==='alternate-model');
                window.oldModelRow.focus();
                window.dispatchEvent(new Event('accordcode:connections-changed')); true""")
            expect("!window.oldOption.isConnected && !window.oldModelRow.isConnected && document.activeElement?.textContent==='alternate-model'")
            evaluate("[...document.querySelectorAll('#model-results button')].find(e=>e.textContent==='alternate-model').click(); true")
            expect("document.querySelector('#model-name').textContent==='alternate-model' && !document.querySelector('#model-open').disabled")
            evaluate("document.querySelector('#model-open').click(); true")
            expect("document.querySelector('#model-results button[aria-pressed=true]')?.textContent === 'alternate-model'")
            evaluate("[...document.querySelectorAll('#model-results button')].find(e=>e.textContent==='fixture-model').click(); true")
            expect("document.querySelector('#model-name').textContent==='fixture-model' && !document.querySelector('#model-open').disabled")
            evaluate("document.querySelector('#model-open').click(); true")
            expect("document.querySelector('#model-results button[aria-pressed=true]')?.textContent === 'fixture-model'")
            evaluate("const q=document.querySelector('#model-search'); q.value='missing'; q.dispatchEvent(new Event('input')); true")
            expect("!document.querySelector('#model-results button')")
            evaluate("document.querySelector('#model-open').click(); true")
            evaluate("document.querySelector('#context-open').click(); true")
            expect("!!document.querySelector('#context-panel .context-heading') && !!document.querySelector('#context-panel .context-note') && !document.querySelector('#context-panel .context-gauge')")
            capture("native-context.png")
            evaluate("document.querySelector('#context-open').click(); true")
            evaluate("document.querySelector('#profile').click(); true")
            expect("document.querySelector('#settings').open && document.querySelector('#profile').classList.contains('direct-settings')")
            capture("native-profile.png")
            expect("document.querySelector('#settings').open && document.querySelectorAll('#settings-nav [data-page]').length >= 10")
            capture("native-settings.png")
            evaluate("document.querySelector('#settings-nav [data-page=connections]').click(); true")
            expect("document.querySelectorAll('.provider-icon').length===9 && [...document.querySelectorAll('.provider-icon')].every(a=>a.querySelector('svg')&&a.getAttribute('aria-label')&&!a.textContent.trim()) && !!document.querySelector('.provider-icon[href=\"accordcode://connections/new/gemini\"]')")
            expect("document.querySelector('.connection-card code')?.textContent === 'fixture-model'")
            capture("native-connections.png")
            window.resize(390, 720)
            expect("window.innerWidth <= 420 && document.querySelector('#settings-body').scrollWidth <= document.querySelector('#settings-body').clientWidth+1")
            capture("native-connections-narrow.png")
            window.resize(1260, 760)
            expect("window.innerWidth >= 1000")
            evaluate("document.querySelector('#settings-nav [data-page=plugins]').click(); true")
            expect("document.querySelector('.market-item strong')?.textContent === 'native-review'")
            evaluate("document.querySelector('#settings-nav [data-page=skills]').click(); true")
            expect("!!document.querySelector('.skill-library button')")
            evaluate("document.querySelector('.skill-library button').click(); true")
            expect("document.querySelector('.document-editor > textarea')?.value.includes('Review changes.')")
            evaluate("document.querySelector('.document-editor > textarea').value += 'Check tests.'; document.querySelector('.document-editor .settings-actions button:last-child').click(); true")
            expect("!document.querySelector('.document-editor') && document.querySelector('.settings-result')?.textContent.includes('File saved.')")
            assert skill.read_text().endswith("Check tests.")
            evaluate("document.querySelector('#settings-close').click(); document.querySelector('#project-open').click(); true")
            expect("document.querySelector('#project-current-path').textContent.endsWith('/project')")
            capture("native-project.png")
            evaluate("document.querySelector('#project-open').click(); const input=document.querySelector('#prompt-input'); input.focus(); input.value='/'; input.dispatchEvent(new Event('input')); true")
            expect("!document.querySelector('#slash-menu').hidden && document.querySelector('#slash-menu').textContent.includes('/permissions') && !document.querySelector('#slash-menu').textContent.includes('/council')")
            capture("native-slash.png")
            expect("document.querySelector('#mode-select').value === 'write' && !document.querySelector('#review, [value=council], [value=council-write]')")
            print("NATIVE_UI_OK: marketplace, saved skill, profile, 10+ settings pages, workspace menu, slash commands, Confirm edits")
        finally:
            app.stop()
            for window in list(app.windows): window.destroy()


if __name__ == "__main__":
    main()
