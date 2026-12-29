"""Real GTK/WebKit smoke test. Run via test_web.py --native on a desktop."""
import sys
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "desktop"))
from desktop import Desktop, GLib, Gtk, settings

storage, work = map(Path, sys.argv[1:])
app = Desktop(SimpleNamespace(storage=storage, sandbox="workspace-write"))
loop = GLib.MainLoop()


def evaluate(script):
    results = []

    def done(view, response):
        results.append(view.evaluate_javascript_finish(response).to_string())
        loop.quit()

    view.evaluate_javascript(script, -1, None, None, None, done)
    loop.run()
    return results[0]


def expect(condition):
    for _ in range(100):
        if evaluate(condition) == "true":
            return
        GLib.timeout_add(100, loop.quit)
        loop.run()
    raise AssertionError(condition)


try:
    app.new(work)
    window = next(iter(app.windows))
    view = window.get_child()
    expect("document.querySelector('#model-select option')?.textContent === 'mock-model'")
    assert "dummy-web-key" not in evaluate("document.documentElement.outerHTML")
    evaluate("""document.querySelector('#prompt-input').value = 'Hello native';
                document.querySelector('#composer').requestSubmit(); true""")
    expect("document.body.innerText.includes('Mock reply: Hello native') && document.querySelector('#stop-btn').hidden")
    previous = evaluate("document.querySelector('.session-item.active').dataset.id")
    evaluate("document.querySelector('#new-chat').click(); true")
    expect(f"""document.querySelector('.session-item.active')?.dataset.id !== '{previous}'
              && !!document.querySelector('.session-item.active') && !!document.querySelector('#review').offsetWidth""")
    evaluate("""document.querySelector('#review').click();
                document.querySelector('#prompt-input').value = 'Review this change';
                document.querySelector('#composer').requestSubmit(); true""")
    expect("document.querySelectorAll('.council-grid > .council-agent').length === 4 && document.querySelectorAll('.council-agent[data-status=completed]').length === 2 && document.querySelectorAll('.council-agent[data-status=skipped]').length === 2 && !!document.querySelector('.council-report') && document.querySelector('#stop-btn').hidden")
    assert evaluate("document.querySelector('.limits').open") == "false"
    dialogs = []

    def cancel_settings():
        for dialog in Gtk.Window.list_toplevels():
            if isinstance(dialog, Gtk.Dialog) and dialog.get_title() == "Connections":
                dialogs.append(dialog)
                dialog.response(Gtk.ResponseType.CANCEL)
                return False
        return True

    GLib.timeout_add(100, cancel_settings)
    settings(window, storage)
    assert dialogs
    session_id = evaluate("document.querySelector('.session-item.active').dataset.id")
    other = work / "other"
    other.mkdir()
    app.new(other)
    second = list(app.windows)[-1]
    app.open_recent(second, "resume", session_id)
    reopened = list(app.windows)[-1]
    assert len(app.windows) == 3 and app.windows[reopened] == work
    assert "resume=" + session_id in reopened.get_child().get_uri()
    view = reopened.get_child()
    expect(f"document.querySelector('.session-item.active')?.dataset.id === '{session_id}' && !location.hash")
    expect("document.querySelector('#mode-select').value === 'council' && document.querySelectorAll('.council-grid > .council-agent').length === 4 && !!document.querySelector('.council-result')")
    view = window.get_child()
    reopened.destroy()
    del app.windows[reopened]
    assert len(app.windows) == 2
    app.close(list(app.windows)[-1], None)
    assert len(app.windows) == 1
    app.close(window, None)
    assert not window.get_visible()
    app.show()
    assert window.get_visible()
    expect("document.querySelectorAll('.council-grid > .council-agent').length === 4 && !!document.querySelector('.council-result')")
    print("Native WebKit chat, Council, settings and window lifecycle passed")
finally:
    app.stop()
