#!/usr/bin/env python3
"""Real Chromium on the embedded AccordCode UI; all network fixtures are local.
CHROMIUM=/path/to/chrome-headless-shell SCREENSHOTS=... python3 web/studio-workspace.test.py
--before path/to/web optionally captures the same fixture in the previous UI.
"""
import argparse,os
from pathlib import Path
from urllib.parse import urlsplit
from playwright.sync_api import sync_playwright
WEB=Path(__file__).resolve().parent
ORIGIN="http://accordcode.test"
N=0
def check(ok,label):
    global N
    assert ok,label
    N+=1;print("ok",N,label,flush=True)
def captures(page,name):
    if path:=os.environ.get("SCREENSHOTS"):
        folder=Path(path);folder.mkdir(parents=True,exist_ok=True)
        page.screenshot(path=str(folder/(name+".png")),animations="disabled")
W="/projects/accordcode"
TITLES=["Group the command history","Check keyboard navigation","Refine the model picker"]
METRIC={"input_tokens":1123,"output_tokens":91,"cached_input_tokens":0,"local_input_bytes":5120,"local_output_chars":197,
        "text_tokens_per_second":18.125,"observed_ttft_ms":373,"request_elapsed_ms":1640,"local_chars_per_second":31.875,"calculated_cost_usd":0.00001234}
def boot(browser,web=WEB,size=(1360,840),lang="en",theme="dark",variant="default",titles=None):
    ctx=browser.new_context(viewport={"width":size[0],"height":size[1]},reduced_motion="reduce",service_workers="block")
    p=ctx.new_page(); p.set_default_timeout(4000);errors=[]
    p.on("pageerror",lambda e: errors.append(str(e)))
    prefs={"theme":theme,"language":lang,"font_size":14,"transcript":"normal","send_enter":True,"show_environment":False,
           "default_mode":"write","reduced_motion":True,"interface_font":"system","code_font":"system","winter_decorations":False,
           "transcript_width":"normal","code_font_size":13,"high_contrast":False}
    sessions=[{"id":str(i),"cwd":W,"model":"deepseek-flash","connection_id":"c","first_message":s} for i,s in enumerate(TITLES if titles is None else titles)]
    metric=dict(METRIC)
    if variant in ("partial","legacy"):
        metric.update(input_tokens=None,output_tokens=None,cached_input_tokens=None,text_tokens_per_second=None)
    if variant=="legacy": metric.update(estimated=True,input_tokens=52,output_tokens=29,text_tokens_per_second=27)
    msgs=[{"role":"user","content":"Group the command history without hiding individual results.","turn":0},
          {"role":"assistant","content":"I’ll check how the transcript groups completed commands.","turn":0,
           "tool_calls":[{"id":"call","name":"read_file","input":{"path":"web/app.js"}}]},
          {"role":"tool","id":"call","name":"read_file","content":"Read web/app.js.","turn":0},
          {"role":"assistant","content":"Command history is grouped by turn. Expand the activity row to see each command and its result.\n\n**Verified**\n- Keyboard navigation still reaches each result.\n- Failed commands remain distinguishable from successful retries.","turn":0,"metrics":metric}]
    c={"used_tokens":1214,"limit_tokens":8192,"message_count":4,"tool_count":1,"local_history_bytes":1359,
       "input_tokens":1123,"output_tokens":91,"configured_limit_tokens":4096}
    if variant=="partial": c.update(used_tokens=None,limit_tokens=None,input_tokens=None,output_tokens=None)
    if variant=="legacy": c.update(estimated=True,limit_estimated=True,used_tokens=441,limit_tokens=7777)
    def route(r):
        if not r.request.url.startswith(ORIGIN+"/"): errors.append(r.request.url);return r.abort()
        path=urlsplit(r.request.url).path
        if path=="/app.js":return r.fulfill(content_type="application/javascript",body="\n;".join((web/n).read_text() for n in ("language.js","settings.js","git.js","question.js","app.js")))
        if path in ("/","/index.html","/styles.css"):
            return r.fulfill(path=web/("index.html" if path=="/" else path[1:]))
        values={"/devices/me":{"role":"admin"}, "/desktop/preferences":{"username":"Erskrayy","preferences":prefs},
            "/desktop/workspace":{"workspace":W,"full_access":False,"git":{"branch":"main","dirty":False,"additions":0,"deletions":0}},
            "/models":{"connections":[{"id":"c","name":"DeepSeek","active":True,"model_ids":["deepseek-flash","deepseek-pro"]},
                {"id":"local","name":"Local","model_ids":["qwen-coder"]}]},
            "/sessions":{"sessions":sessions}, "/desktop/extensions":{"plugins":[],"commands":[],"skills":[]},
            "/desktop/extensions/plugins":{"items":[{"name":"Workspace notes","origin":"On this device","description":"Search notes attached to this workspace.","source":"qa:notes"},
                {"name":"Release checklist","origin":"On this device","description":"Review the checks before packaging a build.","source":"qa:release"}]}}
        key=path.removeprefix("/api/v1")
        if key.startswith("/sessions/") and key.rsplit("/",1)[1] in ["0","1","2"]:
            s=sessions[int(key[-1])];return r.fulfill(json={"id":s["id"],"session":s,"connection_id":"c","cwd":W,"model":s["model"],"messages":msgs,
                "context":c,"cost":{"calculated_total_usd":0.00001234}})
        if key not in values: errors.append(key);return r.fulfill(status=404,json={})
        return r.fulfill(json=values[key])
    p.route("**/*",route)
    p.goto(ORIGIN+"/#token=local-fixture&desktop=1&workspace="+W)
    p.locator("#app-shell").wait_for()
    return ctx,p,errors
def open_first(p):
    p.locator(".project").first.click() if not p.locator(".session-item").first.is_visible() else None
    p.locator(".session-item").first.click();p.locator(".turn-answer").wait_for()
def run(b,before):
    if before:
        ctx,p,_=boot(b,before);captures(p,"before-home");open_first(p);captures(p,"before-chat");ctx.close()
    ctx,p,errors=boot(b)
    check(p.locator("#resume-list button").all_text_contents()==TITLES,"home offers only actual recent sessions")
    check(p.locator("#intro-location").text_content()=="accordcode","actual project belongs to home")
    captures(p,"home-dark")
    p.locator("#resume-list button").first.click();p.locator(".turn-answer").wait_for()
    check(p.locator(".turn-tool-group").count()==1 and p.locator(".turn-tool-group details").first.is_hidden(),"compact expandable activity")
    check(p.locator(".response-stats summary").inner_text()=="18.1 tok/s · 1.6 s","compact measured token rate and total duration")
    captures(p,"chat-dark")
    p.locator("#add-open").click();captures(p,"add-menu")
    check(p.locator("#attach").is_visible() and p.locator("#add-skills").is_visible(),"plus menu contains real attachment and extension routes")
    p.locator("#add-plan").click()
    check(p.locator("#mode-select").input_value()=="plan","plus Plan activates real read-only mode")
    p.locator("#mode-open").click();p.locator('[data-mode-value="write"]').click()

    p.locator(".response-stats summary").click()
    check("0.00001234" in p.locator(".response-stats dl").inner_text(),"small calculated cost not rounded to zero")
    check("5,120" in p.locator(".response-stats dl").inner_text(),"exact locally measured input bytes")
    check("18.125 tok/s" in p.locator(".response-stats dl").inner_text() and "1,640" in p.locator(".response-stats dl").inner_text(),"expanded metrics preserve precise rate and duration")
    p.locator(".response-stats summary").click()
    p.locator("#context-open").click()
    check(p.locator('[role=meter]').get_attribute("aria-valuetext")=="1,214 / 8,192 tokens","exact counts for nonterminating short percentage")
    check(p.locator("#context-panel").inner_text().find("1,359")>=0,"exact history bytes coexist with token counts")
    p.keyboard.press("Escape")
    p.locator("#model-open").click();captures(p,"model-picker");p.keyboard.press("Escape")
    p.locator("#mode-open").click()
    p.wait_for_function("document.activeElement?.closest('#mode-menu')")
    check(p.locator("#mode-menu :focus").count()==1,"permission menu keyboard focus")
    captures(p,"permission-picker");p.keyboard.press("Escape")
    p.locator("#project-open").click();check(p.locator("#project-current-path").inner_text()==W,"project menu retains actual path");p.keyboard.press("Escape")
    p.locator("#details").click();p.locator("#inspector-usage summary").click();check(p.locator("#cost-stat").inner_text()=="Calculated cost: $0.00001234","inspector distinguishes calculated cost")
    captures(p,"environment");p.locator("#details").click()
    p.locator("#profile").click();p.locator("#settings").wait_for();captures(p,"profile")
    p.locator('#settings-nav [data-page="appearance"]').click()
    check(p.locator("#settings-body .setting-group").count()>0,"settings render grouped preferences")
    captures(p,"appearance");p.locator("#settings-close").click()
    p.locator("#plugins-open").click();p.locator(".market-item").first.wait_for()
    check(p.locator(".market-item").count()==2,"marketplace renders real endpoint items")
    captures(p,"marketplace");p.locator("#settings-close").click()
    for w,h in [(320,420),(400,480),(720,450),(950,1150),(960,640),(1280,800),(2048,1152)]:
        p.set_viewport_size({"width":w,"height":h});p.locator("#prompt-input").wait_for()
        check(p.evaluate("document.documentElement.scrollWidth <= innerWidth && document.body.scrollWidth <= innerWidth"),f"{w} CSS pixel viewport fits")
        check(p.locator("#messages").bounding_box()["height"]>h/2,f"{w} CSS pixel viewport chat stays usable")
        if w<=400:
            check(p.locator("#context-percent").evaluate("e=> e.textContent==='1,214 / 8,192' && e.scrollWidth<=e.clientWidth"),f"{w}px complete exact numeric count visible")
        if w in (400,950): captures(p,f"chat-{w}")
    check(not errors,"no unhandled JS errors or unexpected network requests");ctx.close()
    for v in ("partial","legacy"):
        ctx,p,errors=boot(b,variant=v);open_first(p)
        check("31.9 chars/s" in p.locator(".response-stats summary").inner_text(),v+" falls back to actual character rate")
        p.locator("#context-open").click()
        check(p.locator("#context-panel [role=meter]").count()==0,v+" never invents usage percentage")
        check("1,359" in p.locator("#context-panel").inner_text(),v+" local history count remains available")
        check(not errors,v+" clean");ctx.close()
    ctx,p,errors=boot(b,size=(1280,800),lang="ru",theme="light");captures(p,"home-light-ru")
    check(p.locator("#resume-section h2").inner_text()=="Продолжить задачу","Russian home label")
    check(p.locator("#intro-location").inner_text()=="accordcode","project is not translated")
    check(p.locator("html").get_attribute("data-theme")=="light","saved light theme")
    check(not errors,"light Russian clean");ctx.close()
if __name__=="__main__":
    ap=argparse.ArgumentParser();ap.add_argument("--before",type=Path);args=ap.parse_args()
    with sync_playwright() as pw:
        browser=pw.chromium.launch(headless=True,executable_path=os.environ.get("CHROMIUM"),args=["--disable-gpu"])
        print("Chromium",browser.version,flush=True)
        try:run(browser,args.before)
        finally:browser.close()
    print(f"{N} studio workspace checks passed")
