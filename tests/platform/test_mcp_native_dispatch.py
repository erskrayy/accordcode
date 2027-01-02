#!/usr/bin/env python3
"""Exercise the actual desktop policy method via a minimal fake WebKit boundary.
No display required; real GTK interaction remains an acceptance check."""
import ast,re,types
from pathlib import Path
src=Path(__file__).resolve().parents[2]/'desktop/desktop.py'
tree=ast.parse(src.read_text());desktop=next(x for x in tree.body if isinstance(x,ast.ClassDef) and x.name=='Desktop')
policy=next(x for x in desktop.body if isinstance(x,ast.FunctionDef) and x.name=='policy')
notify=next(x for x in desktop.body if isinstance(x,ast.FunctionDef) and x.name=='_mcp_notify_change')
events=[]
ctx={'Gtk':types.SimpleNamespace(main_quit=lambda:None),'re':re,'WebKit2':types.SimpleNamespace(PolicyDecisionType=types.SimpleNamespace(RESPONSE='response',NAVIGATION_ACTION='navigation')),'GLib':types.SimpleNamespace(idle_add=lambda fn,*args:events.append((fn,args))),'clicked_link_url':lambda *_:None,'workspace_view':lambda window:window.privileged}
exec(compile(ast.Module(body=[policy,notify],type_ignores=[]),str(src),'exec'),ctx)
origin='http://127.0.0.1:8765';revision='a'*64
called_auth=[]
host=types.SimpleNamespace(open_mcp_auth=lambda *args:called_auth.append(args))
window=types.SimpleNamespace(iconify=lambda:None,unmaximize=lambda:None,maximize=lambda:None,is_maximized=lambda:False,close=lambda:None)
host.windows=[window]
def check(uri,source=origin+'/index.html',gesture=True,kind='navigation',active=True):
    action=types.SimpleNamespace(get_request=lambda:types.SimpleNamespace(get_uri=lambda:uri),is_user_gesture=lambda:gesture)
    decision=types.SimpleNamespace(get_navigation_action=lambda:action,ignore=lambda:None)
    view=types.SimpleNamespace(get_uri=lambda:source)
    if active: window.privileged=view
    return ctx['policy'](host,view,decision,kind,window,origin)
link='accordcode://mcp-auth/fixture?revision='+revision
check(link);assert len(events)==1
fn,args=events.pop();fn(*args);assert called_auth==[(window,'fixture',revision)]
for raw,source,gesture,kind in [(link,'https://example.test',True,'navigation'),(link,origin+'-fake/',True,'navigation'),(link,origin+'/',False,'navigation'),(link,origin+'/',True,'response'),(link+'&unexpected=1',origin+'/',True,'navigation'),('accordcode://mcp-auth/fixture?revision=bad',origin+'/',True,'navigation')]:
    check(raw,source,gesture,kind)
assert not events
check(link,active=False);assert not events
check(link);assert len(events)==1
# A native callback queued before a workspace switch must not run.
window.privileged=object()
fn,args=events.pop();fn(*args);assert len(called_auth)==1
# Ensure refresh targets privileged WebView, not the Gtk.Paned/browser panel.
called=[];window=types.SimpleNamespace(privileged=types.SimpleNamespace(evaluate_javascript=lambda *a:called.append(a)))
host.docks={'fixture':types.SimpleNamespace(get_child1=lambda:window.privileged)};ctx['_mcp_notify_change'](host)
assert len(called)==1 and 'accordcode:mcp-changed' in called[0][0]
print('MCP_NATIVE_DISPATCH_OK: exact revision, gesture, trusted origin, wrong source rejected, refresh targets privileged view')
