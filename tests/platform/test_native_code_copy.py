"""Actual GTK/WebKit gesture and X clipboard test; no credentials or provider call."""
import ctypes
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from test_browser_dock import DockHost, DISPLAY
if DISPLAY:
    from desktop import Desktop, workspace_view, Gtk, Gdk, GLib

@unittest.skipUnless(DISPLAY and os.environ.get("DISPLAY"), "X11 native test display unavailable")
class NativeCopy(DockHost):
    # Reuse real host helpers, not its unrelated browser test.
    test_native_dock_replaces_inspector_and_preserves_chat = None
    def test_real_os_clipboard(self):
        with tempfile.TemporaryDirectory(prefix="accord-copy-") as tmp:
            root=Path(tmp);storage=root/"storage";work=root/"project"
            storage.mkdir(mode=0o700);work.mkdir(mode=0o700)
            (storage/"connections.json").write_text(json.dumps({"version":1,"connections":[
                {"id":"fixture","name":"Fixture","base_url":"http://127.0.0.1:9/v1","protocol":"open_ai_chat_completions",
                 "auth":{"type":"api_key","data":"unused-fixture"},"model_ids":["fixture-model"]}],
                "pending_cleanup":[],"selected_connection":"fixture"}))
            os.chmod(storage/"connections.json",0o600)
            old=os.environ.get("HOME");os.environ["HOME"]=str(root)
            app=Desktop(SimpleNamespace(storage=storage,sandbox="workspace-write"))
            try:
                app.new(work)
                window=next(iter(app.windows));view=workspace_view(window)
                self.expect(view,"!document.querySelector('#app-shell').hidden && !!document.querySelector('#model-select option')")
                value="python3 guess.py\n  printf '<>& Привет'"
                # The browser test separately verifies the real Markdown renderer.
                # This fixture uses the same class/structure and shipped event handler
                # to verify physical XTest click -> GTK system clipboard.
                script="""((value)=>{
                  const messages=document.querySelector('#messages');
                  const shell=document.querySelector('#app-shell');shell.classList.add('active-chat');
                  const block=document.createElement('div');block.className='code-block';
                  block.innerHTML='<div class="code-lang"><span>bash</span><button type="button" class="code-copy" aria-label="Copy code">Copy</button></div><pre class="code-text"><code></code></pre>';
                  block.querySelector('code').textContent=value;messages.append(block);block.scrollIntoView();
                  return JSON.stringify(block.querySelector('button').getBoundingClientRect().toJSON())
                })("""+json.dumps(value)+")"
                self.evaluate(view,script)
                self.expect(view,"document.querySelector('.code-copy').getBoundingClientRect().width>0")
                rect=json.loads(self.evaluate(view,"JSON.stringify(document.querySelector('.code-copy').getBoundingClientRect().toJSON())"))
                clipboard=Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD); clipboard.set_text("previous value",-1); clipboard.store()
                x11=ctypes.CDLL("libX11.so.6");xtst=ctypes.CDLL("libXtst.so.6")
                x11.XOpenDisplay.argtypes=[ctypes.c_char_p];x11.XOpenDisplay.restype=ctypes.c_void_p
                x11.XFlush.argtypes=[ctypes.c_void_p]
                x11.XCloseDisplay.argtypes=[ctypes.c_void_p]
                xtst.XTestFakeMotionEvent.argtypes=[ctypes.c_void_p,ctypes.c_int,ctypes.c_int,ctypes.c_int,ctypes.c_ulong]
                xtst.XTestFakeButtonEvent.argtypes=[ctypes.c_void_p,ctypes.c_uint,ctypes.c_int,ctypes.c_ulong]
                display=x11.XOpenDisplay(None);self.assertTrue(display)
                try:
                    origin=window.get_window().get_origin()
                    _,ox,oy=origin
                    coords=view.translate_coordinates(window,0,0)
                    dx,dy=coords if len(coords)==2 else coords[-2:]
                    x=round(ox+dx+rect["x"]+rect["width"]/2)
                    y=round(oy+dy+rect["y"]+rect["height"]/2)
                    self.assertTrue(xtst.XTestFakeMotionEvent(display,-1,x,y,0))
                    self.assertTrue(xtst.XTestFakeButtonEvent(display,1,1,0))
                    self.assertTrue(xtst.XTestFakeButtonEvent(display,1,0,0))
                    x11.XFlush(display)
                    self.expect(view,"document.querySelector('.code-copy').dataset.copyState==='copied'")
                    result=[]
                    clipboard.request_text(lambda _c,text,_d:result.append(text),None)
                    self.assertTrue(self.pump(lambda:bool(result)))
                    self.assertEqual(result[0],value)
                finally:x11.XCloseDisplay(display)
            finally:
                app.stop()
                for window in list(app.windows):window.destroy()
                if old is not None:os.environ["HOME"]=old
                else:os.environ.pop("HOME",None)
if __name__=="__main__":
    unittest.main()
