#!/usr/bin/env python3
"""Real embedded-server tool rule and desktop interaction checks. No model calls."""
import json, os, subprocess, tempfile, urllib.request, urllib.error
from pathlib import Path
from playwright.sync_api import sync_playwright
TOKEN="accord-permissions-dummy-local-token-012345"
N=0
def check(ok,label):
    global N
    assert ok,label
    N+=1; print("ok",N,label,flush=True)
def write(path,value):
    path.parent.mkdir(parents=True,exist_ok=True)
    path.write_text(json.dumps(value))
def run(server,browser,storage,root):
    for line in server.stdout:
        if line.startswith("ACCORDCODE_SERVER_URL="):origin=line.strip().split("=",1)[1];break
    else: raise RuntimeError(server.stderr.read())
    def req(body=None,token=TOKEN):
        headers={"Content-Type":"application/json"}
        if token:headers["Authorization"]="Bearer "+token
        url=origin+"/api/v1/desktop/permissions"
        request=urllib.request.Request(url,data=None if body is None else json.dumps(body).encode(),headers=headers)
        try:
            with urllib.request.urlopen(request,timeout=10) as res:return res.status,json.load(res)
        except urllib.error.HTTPError as e:return e.code,json.load(e)
    initial=req()[1];check(initial["deny"]==["read_file:private.txt","bash:rm *"] and initial["allow"]==["read_file:README.md"],"persisted allow and deny read")
    check(initial["project_deny"]==["write_file"],"trusted project denials exposed without editing")
    check(req(token="")[0]==401,"unauthenticated rules rejected")
    change={"list":"deny","action":"add","rule":"ssh_remote","revision":initial["revision"],"confirm":False}
    check(req(change)[0]==400,"explicit confirm needed")
    change["confirm"]=True
    check(req(dict(change,rule="invalid_tool"))[0]==400,"unknown rule blocked")
    check(req(dict(change,list="allow",rule="bash:rm *"))[0]==400,"unsafe persistent grant rejected")
    result=req(change)[1]
    check(result["deny"]==initial["deny"]+["ssh_remote"] and result["allow"]==initial["allow"],"append preserves original rules")
    check(req(change)[0]==400,"stale revision rejected")
    check(req(dict(change,revision=result["revision"],rule="ssh_remote"))[0]==400,"duplicate rule rejected")
    cfg=json.loads((storage/"config.json").read_text())
    check(cfg["context_window"]==17345 and cfg["trusted_directories"]==[str(root)],"unrelated global settings preserved")
    check(json.loads((root/".accordcode/config.local.json").read_text())=={"deny_tools":["write_file"]},"project deny file untouched")
    page=browser.new_page(viewport={"width":1280,"height":800}); errors=[]
    page.on("pageerror",lambda e: errors.append(str(e)))
    page.goto(origin+"/#desktop=1&token="+TOKEN)
    page.wait_for_timeout(800)
    if page.locator("#settings-fallback").is_visible():page.locator("#settings-fallback").click()
    elif page.locator("#settings-direct").count() and page.locator("#settings-direct").is_visible():page.locator("#settings-direct").click()
    else:
        page.locator("#profile").click()
        if not page.locator("#settings").is_visible():page.locator("#settings-open").click()
    page.locator('#settings-nav [data-page="trust"]').click()
    page.get_by_text("Denied rules",exact=True).wait_for()
    check(page.get_by_text("Trusted project denials",exact=True).count()==1,"real security page shows project policy")
    page.get_by_label("New deny rule").fill("web_fetch")
    page.locator(".settings-card").filter(has_text="Denied rules").get_by_role("button",name="Add rule").click()
    check(page.get_by_text('"web_fetch"',exact=False).count()==1 and req()[1]["deny"]==result["deny"],"exact review precedes persistence")
    page.locator(".settings-confirm").get_by_role("button",name="Cancel",exact=True).click()
    check(req()[1]["deny"]==result["deny"],"cancel leaves rules untouched")
    page.get_by_label("New deny rule").fill("web_fetch")
    page.locator(".settings-card").filter(has_text="Denied rules").get_by_role("button",name="Add rule").click()
    page.get_by_role("button",name="Confirm",exact=True).click()
    page.get_by_text("Permission rules saved.",exact=True).wait_for()
    check(req()[1]["deny"]==result["deny"]+["web_fetch"],"browser confirmation saved new deny")
    box=page.locator(".settings-card").filter(has_text="Denied rules")
    box.locator(".settings-actions").filter(has_text='"web_fetch"').get_by_role("button",name="Remove rule").click()
    check(page.get_by_text("Removing this deny rule",exact=False).count()==1,"deny removal explicit warning")
    page.get_by_role("button",name="Confirm",exact=True).click()
    page.get_by_text("Permission rules saved.",exact=True).wait_for()
    check(req()[1]["deny"]==result["deny"],"exact rule removed without affecting other denies")
    if os.environ.get("SCREENSHOTS"):
        out=Path(os.environ["SCREENSHOTS"]);out.mkdir(parents=True,exist_ok=True)
        page.locator("#settings-body").evaluate("e=>e.scrollTop=0")
        page.screenshot(path=str(out/"security-trust.png"),animations="disabled")
    check(not errors,"no unhandled browser errors")
    page.close()
if __name__=="__main__":
    with tempfile.TemporaryDirectory(prefix="accord-permissions-") as work:
        home,root,storage=(Path(work)/name for name in ("home","project","storage"))
        for p in (home,root,storage):p.mkdir(mode=0o700)
        write(storage/"config.json",{"context_window":17345,"trusted_directories":[str(root)],"permissions":{"allow":["read_file:README.md"],"deny":["read_file:private.txt","bash:rm *"]}})
        write(root/".accordcode/config.local.json",{"deny_tools":["write_file"]})
        env=dict(os.environ,HOME=str(home),XDG_CONFIG_HOME=str(home/".config"),XDG_DATA_HOME=str(home/".local/share"))
        server=subprocess.Popen([os.environ["ACCORDCODE_BIN"],"serve","--storage",str(storage),"--cwd",str(root),"--port","0","--token",TOKEN],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        try:
            with sync_playwright() as pw:
                browser=pw.chromium.launch(headless=True,executable_path=os.environ.get("CHROMIUM"),args=["--disable-gpu"])
                try:run(server,browser,storage,root)
                finally:browser.close()
        finally:
            server.terminate();server.wait(timeout=10)
        # Process ceilings are read-only and enforced by the endpoint itself.
        server=subprocess.Popen([os.environ["ACCORDCODE_BIN"],"serve","--storage",str(storage),"--cwd",str(root),"--port","0","--token",TOKEN,"--sandbox","read-only","--no-network"],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        try:
            for line in server.stdout:
                if line.startswith("ACCORDCODE_SERVER_URL="):origin=line.strip().split("=",1)[1];break
            else:raise RuntimeError(server.stderr.read())
            url=origin+"/api/v1/desktop/permissions"; headers={"Authorization":"Bearer "+TOKEN,"Content-Type":"application/json"}
            with urllib.request.urlopen(urllib.request.Request(url,headers=headers)) as response: info=json.load(response)
            check(info["read_only"] and info["no_network"] and any(b["tool"]=="bash" for b in info["blocked_tools"]),"actual read-only/no-network process constraints")
            body={"action":"add","list":"deny","rule":"grep","revision":info["revision"],"confirm":True}
            try:
                urllib.request.urlopen(urllib.request.Request(url,headers=headers,data=json.dumps(body).encode()))
                raise AssertionError("read-only update accepted")
            except urllib.error.HTTPError as error:check(error.code==400,"read-only server rejects even restrictive rule edit")
        finally:server.terminate();server.wait(timeout=10)
