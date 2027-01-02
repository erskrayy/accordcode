#!/usr/bin/env python3
"""Real embedded engine + isolated Chromium + local HTTP MCP fixture (no real providers)."""
import json, os, subprocess, tempfile, threading, urllib.request, urllib.error, sys, time
from pathlib import Path
from playwright.sync_api import sync_playwright
sys.path.insert(0,str(Path(__file__).resolve().parents[1]/"tests/fixtures"))
from mcp_http import start
TOKEN="accord-mcp-http-test-local-dummy"
COUNT=0
def check(ok,label):
    global COUNT
    assert ok,label
    COUNT+=1;print("ok",COUNT,label,flush=True)
def main():
    with tempfile.TemporaryDirectory(prefix="accord-mcp-http-") as dirname:
        home,storage,work=[Path(dirname)/n for n in ("home","storage","work")]
        for p in (home,storage,work):p.mkdir(mode=0o700)
        fixture=start();threading.Thread(target=fixture.serve_forever,daemon=True).start()
        url=f"http://127.0.0.1:{fixture.server_port}/mcp"
        env=dict(os.environ,HOME=str(home),XDG_CONFIG_HOME=str(home/".config"),XDG_DATA_HOME=str(home/".local/share"))
        server=subprocess.Popen([os.environ["ACCORDCODE_BIN"],"serve","--storage",str(storage),"--cwd",str(work),"--port","0","--token",TOKEN,"--sandbox","workspace-write"],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        try:
            for line in server.stdout:
                if line.startswith("ACCORDCODE_SERVER_URL="):origin=line.strip().split("=",1)[1];break
            else:raise RuntimeError(server.stderr.read())
            def req(path,body=None,method=None,token=TOKEN):
                headers={"Content-Type":"application/json"}
                if token:headers["Authorization"]="Bearer "+token
                request=urllib.request.Request(origin+"/api/v1/desktop/"+path, data=None if body is None else json.dumps(body).encode(),headers=headers,method=method)
                try:
                    with urllib.request.urlopen(request,timeout=20) as res:return res.status,json.load(res)
                except urllib.error.HTTPError as e:return e.code,json.load(e)
            snapshot=req("mcp")[1]
            check(not snapshot["available"] and not fixture.events,"no auto-run, untrusted initial state")
            payload={"format":"claude","text":json.dumps({"mcpServers":{"fixture":{"url":url,"enabled":True},"blocked":{"command":"/bin/echo","env":{"SECRET":"private-fixture-value"}}}})}
            check(req("mcp/import-preview",payload,token="")[0]==401,"import requires authorization")
            status,preview=req("mcp/import-preview",payload)
            candidate=preview["servers"][0]
            check(status==200 and candidate["enabled"] is False and "private-fixture-value" not in json.dumps(preview) and not fixture.events,"preview is disabled, secret redacted, no execution")
            check(req("mcp",{"servers":[dict(candidate,enabled=True)],"revision":snapshot["revision"]},"PUT")[0]==400,"new HTTP server cannot be immediately enabled")
            status,doc=req("mcp",{"servers":[candidate],"revision":snapshot["revision"],"confirmed_removals":[]},"PUT")
            check(status==200 and not fixture.events,"save disabled, no execution")
            check(req("mcp/test",{"id":"fixture","confirm":"fixture","revision":doc["revision"]})[0]==400,"untrusted test denied")
            check(req("workspace",{"trust":True})[0]==200,"explicitly trust fixture workspace")
            check(req("mcp/test",{"id":"fixture","confirm":"fixture","revision":doc["revision"]})[0]==400,"disabled test denied")
            status,doc=req("mcp",{"servers":[dict(candidate,enabled=True)],"revision":doc["revision"],"confirmed_removals":[]},"PUT")
            check(status==200 and not fixture.events,"explicitly enabled after saved review, still no execution")
            check(req("mcp/test",{"id":"fixture","confirm":"fixture","revision":"stale"})[0]==400,"stale test denied")
            check(req("mcp/test",{"id":"fixture","confirm":"fixture","revision":doc["revision"]})[0]==200,"real confirmed HTTP MCP discovery")
            check(sum(e[0]=="initialize" for e in fixture.events)==1 and not any(e[0]=="tools/call" for e in fixture.events),"list only, one HTTP session")
            with sync_playwright() as pw:
                chromium=pw.chromium.launch(headless=True,executable_path=os.environ.get("CHROMIUM"),args=["--disable-gpu"])
                try:
                    page=chromium.new_page(viewport={"width":1280,"height":800});errors=[];page.on("pageerror",lambda e:errors.append(str(e)))
                    page.goto(origin+"/#desktop=1&token="+TOKEN);page.wait_for_timeout(800)
                    if page.locator("#settings-fallback").is_visible():page.locator("#settings-fallback").click()
                    elif page.locator("#settings-direct").count() and page.locator("#settings-direct").is_visible():page.locator("#settings-direct").click()
                    else:page.locator("#profile").click()
                    page.locator('#settings-nav [data-page="mcp"]').click()
                    box=page.locator('[data-mcp-id="fixture"]');box.wait_for()
                    check(box.get_by_label("Transport").input_value()=="http","real UI loads HTTP transport")
                    box.get_by_role("button",name="Test saved server").click()
                    check(page.locator(".settings-confirm").get_by_text(url,exact=False).count()==1,"UI confirms exact endpoint")
                    page.get_by_role("button",name="Confirm",exact=True).click()
                    page.get_by_text("Connection verified.",exact=True).wait_for()
                    check(box.get_by_text("Resources · 1",exact=True).count()==1 and box.get_by_text("Prompts · 1",exact=True).count()==1,"UI shows discovered resources/prompts")
                    if os.environ.get("SCREENSHOTS"):
                        out=Path(os.environ["SCREENSHOTS"]);out.mkdir(parents=True,exist_ok=True)
                        page.screenshot(path=str(out/"mcp-http.png"),animations="disabled")
                    check(not errors,"no unhandled UI errors")
                finally:chromium.close()
            check((storage/"mcp-servers.json").stat().st_mode & 0o077==0,"private on-disk configuration")
            check(req("mcp",{"servers":[],"revision":doc["revision"],"confirmed_removals":[]},"PUT")[0]==400,"existing removal confirmation preserved")
            check(req("mcp",{"servers":[],"revision":doc["revision"],"confirmed_removals":["fixture"]},"PUT")[0]==200,"confirmed deletion succeeds")
            check(not any(e[0]=="tools/call" for e in fixture.events),"all UI/API discovery remained read-only catalog")
        finally:
            server.terminate();server.wait(timeout=10);fixture.shutdown();fixture.server_close()
if __name__=="__main__":main()
