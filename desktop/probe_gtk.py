"""Exercise the actual GTK WebView and engine in a disposable workspace."""

import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import types
import uuid
from pathlib import Path

from probe_provider import Scenario, ThreadingHTTPServer

root = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(root / "desktop"))
os.environ.setdefault("ACCORDCODE_BIN", str(root / "target/debug/accordcode"))
from desktop import Desktop, GLib, Gtk


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Scenario)
    server.interrupt_first = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    ref = "probe-" + uuid.uuid4().hex
    key = ["application", "accordcode", "reference", ref]
    subprocess.run(
        ["secret-tool", "store", "--label=AccordCode fixture", *key],
        input=b"dummy",
        check=True,
    )
    try:
        with tempfile.TemporaryDirectory() as d:
            work = Path(d) / "work"
            work.mkdir()
            storage = Path(d) / "storage"
            storage.mkdir(mode=0o700)
            path = storage / "connections.json"
            path.write_text(
                json.dumps(
                    dict(
                        version=1,
                        connections=[
                            dict(
                                id="mock",
                                name="Mock",
                                base_url=f"http://127.0.0.1:{server.server_port}/v1",
                                protocol="open_ai_chat_completions",
                                auth=dict(type="api_key", data=ref),
                                model_ids=["mock-model"],
                            )
                        ],
                        pending_cleanup=[],
                        selected_connection="mock",
                    )
                )
            )
            path.chmod(0o600)
            app = Desktop(
                types.SimpleNamespace(storage=storage, sandbox="workspace-write")
            )
            app.new(work)
            window = next(iter(app.windows))
            window.hide()
            view = window.get_child()
            start = time.monotonic()
            history = []
            exists = []

            def received(view, res, *args):
                try:
                    val = view.evaluate_javascript_finish(res).to_string()
                except Exception as e:
                    print(e)
                    return
                if not history or val != history[-1]:
                    if val.startswith("ALLOW"):
                        print(val.split("\n")[0])
                    history.append(val)
                if "PROBE_" in val:
                    Gtk.main_quit()

            def tick():
                exists.append((work / "probe001.py").exists())
                if time.monotonic() - start > 35:
                    Gtk.main_quit()
                    return False
                view.evaluate_javascript(
                    r"""(()=>{
               const p=document.getElementById('prompt-input');
               if(!p)return 'loading';
               if(!window.sent&&!p.disabled){
                 p.value='Run probe';p.dispatchEvent(new Event('input',{bubbles:true}));
                 let b=document.getElementById('send-btn');
                 if(!b.disabled){window.sent=true;b.click()}
               }
               if (!window.stopped && document.body.innerText.includes('STOP_HERE')) {
                 window.stopped=true;
                 document.getElementById('stop-btn').click();
               }
               const retry = document.querySelector('#feedback .feedback-action');
               if (window.stopped && retry && !window.retried) {
                 window.retried=true;
                 retry.click();
               }
               let button=document.querySelector('dialog[open] .allow:not(:disabled)');
               const action = button?.closest('dialog').querySelector('strong').textContent;
               if(button)button.click();
               return (button?'ALLOW '+action+'\n':'')+document.body.innerText.slice(-400)+' '+[...document.querySelectorAll('.tool-card')].map(e=>e.textContent.slice(-130)).join('|');
            })()""",
                    -1,
                    None,
                    None,
                    None,
                    received,
                    None,
                )
                return True

            GLib.timeout_add(200, tick)
            Gtk.main()
            app.stop()
            assert (
                history
                and "PROBE_PASS" in history[-1]
                and any(exists)
                and not (work / "probe001.py").exists()
            )
            for action in ("write_file", "bash", "delete_file"):
                assert any(h.startswith("ALLOW " + action + "\n") for h in history), (
                    action
                )
            assert any(
                "[stdout]" in h and "[stderr]" in h and "[exit code" not in h
                for h in history
            ), "missing live output"
            print("GTK PASS")
    finally:
        subprocess.run(["secret-tool", "clear", *key], check=True)


if __name__ == "__main__":
    main()
