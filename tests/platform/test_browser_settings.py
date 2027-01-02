#!/usr/bin/env python3
"""Native Browser preference, actual WebKitGTK link clicks, and clear-session smoke.
No external website loading: system browser launch and public navigation are intercepted.
Set ACCORDCODE_DESKTOP_DIR for testing an isolated source tree.
Requires GTK/WebKit and X11 with XTest for the native test.
"""
import ctypes
import json
import os
from pathlib import Path
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch

DESKTOP=Path(os.environ.get('ACCORDCODE_DESKTOP_DIR',Path(__file__).resolve().parents[2]/'desktop'))
sys.path.insert(0,str(DESKTOP))
import browser_support as support
try:
    import desktop as host
    from desktop import Desktop,workspace_view,Gtk,GLib,Gdk,WebKit2
    from browser_panel import BrowserPanel
    DISPLAY=Gtk.init_check()[0]
except (ImportError,ValueError):DISPLAY=False

class Preferences(unittest.TestCase):
    def test_persistence_and_bounds(self):
        with tempfile.TemporaryDirectory() as name:
            path=Path(name)
            self.assertEqual(support.browser_link_target(path),'system')
            support.save_browser_link_target(path,'embedded')
            self.assertEqual(support.browser_link_target(path),'embedded')
            self.assertEqual((path/support.BROWSER_PREFS).stat().st_mode&0o777,0o600)
            support.save_browser_link_target(path,'system')
            self.assertEqual(support.browser_link_target(path),'system')
            self.assertEqual(json.loads((path/support.BROWSER_PREFS).read_text()),{'link_target':'system'})
            with self.assertRaises(ValueError):support.save_browser_link_target(path,'unrestricted')
    def test_malformed_and_linked_preferences_do_not_overwrite(self):
        with tempfile.TemporaryDirectory() as name:
            path=Path(name);prefs=path/support.BROWSER_PREFS;other=path/'private'
            other.write_text('leave me alone');other.chmod(0o600);prefs.symlink_to(other)
            self.assertEqual(support.browser_link_target(path),'system')
            with self.assertRaises(OSError):support.save_browser_link_target(path,'embedded')
            self.assertEqual(other.read_text(),'leave me alone');prefs.unlink()
            prefs.write_text('{"link_target":"system","cookie":"private"}');prefs.chmod(0o600)
            self.assertEqual(support.browser_link_target(path),'system')
            with self.assertRaises(ValueError):support.save_browser_link_target(path,'embedded')
            self.assertIn('cookie',prefs.read_text())
    def test_public_link_restrictions(self):
        for url in ('file:///etc/passwd','http://example.com','https://127.0.0.1/','https://user:pass@example.com/','https://private.local/','https://example.com:8443/'):
            with self.subTest(url=url),self.assertRaises(ValueError):support.public_url(url)
        self.assertEqual(support.public_url('https://Example.com/docs'),'https://example.com/docs')
        self.assertEqual(support.clicked_link_url('accordcode://browser/link/'+ 'a'*32+'/https%3A%2F%2Fexample.com%2Fdocs','a'*32),'https://example.com/docs')
        self.assertIsNone(support.clicked_link_url('accordcode://browser/link/'+ 'a'*32+'/https%3A%2F%2Fexample.com','b'*32))
        self.assertIn('event.isTrusted',support.browser_link_script('a'*32))

@unittest.skipUnless(DISPLAY,'GTK/WebKit display unavailable')
class NativeSettings(unittest.TestCase):
    def pump(self,predicate,timeout=12):
        deadline=time.monotonic()+timeout
        while time.monotonic()<deadline:
            while Gtk.events_pending():Gtk.main_iteration_do(False)
            if predicate():return True
            time.sleep(.025)
        return bool(predicate())
    def evaluate(self,view,script):
        result=[]
        def done(widget,response,*_):
            try:result.append(widget.evaluate_javascript_finish(response).to_string())
            except Exception as error:result.append(error)
        view.evaluate_javascript(script,-1,None,None,None,done,None)
        self.assertTrue(self.pump(lambda:bool(result)))
        if isinstance(result[0],Exception):raise result[0]
        return result[0]
    def click(self,view,selector):
        point=json.loads(self.evaluate(view,'(()=>{let e=document.querySelector('+json.dumps(selector)+');e.scrollIntoView({block:"center"});let r=e.getBoundingClientRect();return JSON.stringify([r.x+r.width/2,r.y+r.height/2])})()'))
        origin=view.get_window().get_origin();x,y=origin[-2:]
        x11=ctypes.CDLL('libX11.so.6');xtst=ctypes.CDLL('libXtst.so.6')
        x11.XOpenDisplay.argtypes=[ctypes.c_char_p];x11.XOpenDisplay.restype=ctypes.c_void_p
        display=x11.XOpenDisplay(None);self.assertTrue(display)
        xtst.XTestFakeMotionEvent.argtypes=[ctypes.c_void_p,ctypes.c_int,ctypes.c_int,ctypes.c_int,ctypes.c_ulong]
        xtst.XTestFakeButtonEvent.argtypes=[ctypes.c_void_p,ctypes.c_uint,ctypes.c_int,ctypes.c_ulong]
        x11.XFlush.argtypes=[ctypes.c_void_p];x11.XCloseDisplay.argtypes=[ctypes.c_void_p]
        try:
            xtst.XTestFakeMotionEvent(display,-1,int(x+point[0]),int(y+point[1]),0)
            xtst.XTestFakeButtonEvent(display,1,1,0);xtst.XTestFakeButtonEvent(display,1,0,0);x11.XFlush(display)
        finally:x11.XCloseDisplay(display)
    def test_native_user_click_target_and_confirmed_clear(self):
        with tempfile.TemporaryDirectory(prefix='accord-browser-settings-') as name:
            storage=Path(name);work=storage/'work';work.mkdir(mode=0o700)
            app=Desktop.__new__(Desktop);app.args=SimpleNamespace(storage=storage);app.windows={};app.browsers={};app.browser_link_target=support.browser_link_target(storage)
            window=Gtk.Window(title='Browser QA');window.set_default_size(1200,750);app.windows[window]=work
            dock=Gtk.Paned(orientation=Gtk.Orientation.HORIZONTAL);view=WebKit2.WebView.new_with_context(WebKit2.WebContext.new_ephemeral());dock.pack1(view,True,True);window.add(dock)
            window._accord_browser_link_nonce='a'*32
            view.get_user_content_manager().add_script(WebKit2.UserScript.new(support.browser_link_script(window._accord_browser_link_nonce),WebKit2.UserContentInjectedFrames.TOP_FRAME,WebKit2.UserScriptInjectionTime.START,None,None))
            origin='http://127.0.0.1:8123';view.connect('decide-policy',app.policy,window,origin)
            window.show_all();window.present()
            view.load_html('''<html><meta charset=utf-8><style>body{padding:15px}a{display:block;width:220px;padding:8px;margin:6px;border:1px solid #999}</style>
                <a id="system" href="accordcode://browser/preferences/system">System</a>
                <a id="embedded" href="accordcode://browser/preferences/embedded">Embedded</a>
                <a id="open" href="https://example.com/docs" target="_blank">Public link</a>
                <a id="private" href="https://127.0.0.1/private" target="_blank">Blocked link</a>
                <a id="reset" href="accordcode://browser/reset">Reset</a>
                </html>''',origin+'/')
            self.assertTrue(self.pump(lambda:not view.is_loading() and view.get_uri() and view.get_uri().startswith(origin+'/')))
            launched=[];messages=[];embedded=[]
            self.addCleanup(window.destroy)
            with patch.object(host.Gtk,'show_uri_on_window',side_effect=lambda w,u,t:(launched.append(u),True)[1]),patch.object(host,'error',side_effect=lambda w,m:messages.append(m)),patch.object(BrowserPanel,'manual_navigate',side_effect=lambda panel=None:None,autospec=True) as nav:
                # Actual user gesture opens checked link; programmatic click cannot.
                self.evaluate(view,"document.querySelector('#open').click();true")
                self.pump(lambda:False,.2);self.assertEqual(launched,[])
                self.click(view,'#open');self.assertTrue(self.pump(lambda:launched==['https://example.com/docs']))
                self.click(view,'#private');self.assertTrue(self.pump(lambda:len(messages)==1));self.assertEqual(len(launched),1)
                self.click(view,'#embedded');self.assertTrue(self.pump(lambda:app.browser_link_target=='embedded'))
                self.assertEqual(support.browser_link_target(storage),'embedded')
                self.assertTrue(self.pump(lambda:self.evaluate(view,'window.__accordcodeNativeBrowserSettings.link_target')=='embedded'))
                self.click(view,'#open');self.assertTrue(self.pump(lambda:work in app.browsers and nav.called))
                old=app.browsers[work];self.assertEqual(old.address.get_text(),'https://example.com/docs');self.assertFalse(old.share.get_active())
                self.assertIsNot(old.context,view.get_context());self.assertTrue(old.context.is_ephemeral())
                self.assertTrue(self.pump(lambda:self.evaluate(view,'String(window.__accordcodeNativeBrowserSettings.open)')=='true'))
                # Cancel native-confirmed reset, then accept; new private context.
                def modal_response(response):
                    for d in Gtk.Window.list_toplevels():
                        if isinstance(d,Gtk.MessageDialog) and d.get_visible():d.response(response);return False
                    return True
                def request_reset(response):
                    timer=GLib.timeout_add(60,lambda:modal_response(response))
                    self.click(view,'#reset')
                    self.pump(lambda:False,.6)
                    try:GLib.source_remove(timer)
                    except Exception:pass
                request_reset(Gtk.ResponseType.CANCEL);self.assertIs(app.browsers[work],old);self.assertFalse(old.closed)
                request= support.BrowserRequest({'action':'read'});old.active_request=request
                request_reset(Gtk.ResponseType.OK)
                self.assertTrue(self.pump(lambda:old.closed and app.browsers.get(work) is not old and work in app.browsers))
                fresh=app.browsers[work];self.assertIsNot(fresh.context,old.context);self.assertTrue(fresh.context.is_ephemeral())
                self.assertFalse(fresh.share.get_active());self.assertTrue(request.done.is_set());self.assertFalse(request.result['ok'])
                self.assertEqual(launched,['https://example.com/docs']);self.assertIs(workspace_view(window),view)
                self.click(view,'#system');self.assertTrue(self.pump(lambda:app.browser_link_target=='system'))
                self.assertEqual(support.browser_link_target(storage),'system');fresh.close()

    @unittest.skipUnless(os.environ.get("ACCORDCODE_BIN"),"Set ACCORDCODE_BIN for actual settings page entry test")
    def test_actual_settings_page(self):
        with tempfile.TemporaryDirectory(prefix="accord-browser-settings-page-") as name:
            root=Path(name);storage=root/"storage";work=root/"project";storage.mkdir(mode=0o700);work.mkdir(mode=0o700)
            (storage/"connections.json").write_text(json.dumps({"version":1,"connections":[{"id":"fixture","name":"Fixture","base_url":"http://127.0.0.1:9/v1","protocol":"open_ai_chat_completions","auth":{"type":"api_key","data":"unused-fixture"},"model_ids":["fixture-model"]}],"selected_connection":"fixture"}));(storage/"connections.json").chmod(0o600)
            old_home=os.environ.get("HOME");os.environ["HOME"]=str(root)
            app=Desktop(SimpleNamespace(storage=storage,sandbox="workspace-write"))
            try:
                app.new(work);window=next(iter(app.windows));view=workspace_view(window)
                window.resize(1440,840)
                def ready(script):
                    def poll():
                        try:return self.evaluate(view,script)=="true"
                        except GLib.Error:return False
                    self.assertTrue(self.pump(poll),script)
                ready("!!document.querySelector('#model-select option') && !document.querySelector('#app-shell').hidden && !!window.__accordcodeNativeBrowserSettings")
                self.assertEqual(self.evaluate(view,"window.__accordcodeNativeBrowserSettings.link_target"),"system")
                app.open_settings(window)  # actual Ctrl+, native route
                ready("!!document.querySelector('#settings[open] [data-page=browser]')")
                self.click(view,"#settings-nav [data-page=browser]")
                ready("!!document.querySelector('a[href=\"accordcode://browser/preferences/system\"][aria-pressed=true]')")
                self.assertEqual(self.evaluate(view,"document.querySelector('#settings-body h2').textContent"),"Browser")
                ready("document.querySelector('#settings-save').hidden && document.querySelector('#settings-body').textContent.includes('Downloads and file uploads')")
                self.click(view,"a[href='accordcode://browser/preferences/embedded']")
                ready("!!document.querySelector('a[href=\"accordcode://browser/preferences/embedded\"][aria-pressed=true]')")
                self.assertEqual(support.browser_link_target(storage),"embedded")
                if filename:=os.environ.get("ACCORDCODE_BROWSER_SETTINGS_SCREENSHOT"):
                    snapshot=Gdk.pixbuf_get_from_window(window.get_window(),0,0,window.get_allocated_width(),window.get_allocated_height())
                    self.assertIsNotNone(snapshot);snapshot.savev(filename,"png",[],[])
                self.click(view,"a[href='accordcode://browser/open']")
                self.assertTrue(self.pump(lambda:work.resolve() in app.browsers and app.browsers[work.resolve()].visible()))
                self.assertTrue(app.browsers[work.resolve()].context.is_ephemeral())
                self.assertFalse(app.browsers[work.resolve()].share.get_active())
            finally:
                app.stop()
                for window in list(app.windows):window.destroy()
                if old_home is None:os.environ.pop("HOME",None)
                else:os.environ["HOME"]=old_home

if __name__=='__main__':unittest.main(verbosity=2)
