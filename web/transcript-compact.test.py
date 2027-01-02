#!/usr/bin/env python3
"""Exercise the real shared transcript at narrow widths with a local mock API.
No provider credentials, external sites, or paid requests.
Run CHROMIUM=/path/to/chrome-headless-shell python3 web/transcript-compact.test.py
"""
import os
from pathlib import Path
from urllib.parse import urlsplit
from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parent
ORIGIN = "http://accordcode.test"
SESSION = {"id":"fixture","cwd":"/fixture","model":"fixture","connection_id":"c","first_message":"Local fixture"}
PREFS = {"theme":"dark","language":"en","send_enter":True,"show_environment":False,"default_mode":"write","transcript":"normal"}
NOTICE = "DeepSeek live reasoning is shown when the exact provider stream is available. Exact in-memory replay is not saved. Older/restarted history uses non-thinking compatibility."


def start(browser, width, height, touch=False, native=False):
    ctx = browser.new_context(viewport={"width":width,"height":height},is_mobile=touch,has_touch=touch,
                              reduced_motion="reduce",service_workers="block")
    page = ctx.new_page()
    page.set_default_timeout(5000)
    errors = []
    prefs=dict(PREFS)
    page.on("pageerror",lambda error: errors.append(str(error)))
    def route(req):
        path=urlsplit(req.request.url).path
        if not req.request.url.startswith(ORIGIN+"/"):
            errors.append("Unexpected external request"); return req.abort()
        if path=="/app.js":
            return req.fulfill(content_type="application/javascript",
                body="\n;".join((WEB/name).read_text() for name in ("language.js","settings.js","git.js","question.js","app.js")))
        if path in ("/","/index.html","/styles.css","/language.js","/settings.js"):
            return req.fulfill(path=WEB/("index.html" if path=="/" else path[1:]))
        if path=="/api/v1/desktop/preferences" and req.request.method=="PUT":
            prefs.update(req.request.post_data_json)
        values={"/devices/me":{"role":"admin"}, "/desktop/preferences":{"username":"QA","preferences":prefs},
            "/desktop/workspace":{"workspace":"/fixture","full_access":False,"git":{"branch":"main"}},
            "/models":{"connections":[{"id":"c","name":"Fixture","active":True,"model_ids":["fixture"]}]},
            "/sessions":{"sessions":[SESSION]},"/sessions/fixture":{"id":"fixture","session":SESSION,"model":"fixture",
                "connection_id":"c","cwd":"/fixture","messages":[{"role":"user","content":"Previous fixture","turn":0}]},
            "/sessions/fixture/messages":{"prompt_id":"turn-qa"}}
        key=path.removeprefix("/api/v1")
        if key not in values:
            errors.append("Unexpected request: "+path);return req.fulfill(status=404,body="{}")
        req.fulfill(json=values[key])
    page.route("**/*",route)
    page.add_init_script("""(() => {
      const orig=window.fetch;
      window.fetch=function(url,options){
        if(typeof url==="string"&&url.startsWith("/api/v1/sessions/fixture/events?")){
          let n=0;
          return Promise.resolve(new Response(new ReadableStream({start(c){
            window.fixtureEvent=(type,body={})=>c.enqueue(new TextEncoder().encode(
              "id: "+(++n)+"\\nevent: "+type+"\\ndata: "+JSON.stringify({
                type,prompt_id:"turn-qa",...body})+"\\n\\n"));
            window.fixtureClose=()=>c.close();
          }}),{headers:{"Content-Type":"text/event-stream"}}));
        }
        return orig.call(this,url,options);
      };
    })()""")
    page.goto(ORIGIN+"/#token=local-fixture"+("&desktop=1" if native else ""))
    page.wait_for_selector("#app-shell.active-chat")
    if touch:
        page.evaluate("document.documentElement.classList.add('android-app');document.body.classList.add('android-app','android-native')")
        native=WEB.parent/"android/app/src/main/assets"
        if (native/"mobile-material.css").exists():
            page.add_style_tag(path=native/"mobile-material.css")
            page.evaluate((native/"mobile-workspace.js").read_text())
    page.locator("#prompt-input").fill("Inspect narrow fixture")
    page.locator("#send-btn").click()
    page.wait_for_function("typeof fixtureEvent === 'function'")
    return ctx,page,errors


def test(browser,width,height,touch=False,native=False):
    ctx,p,errors=start(browser,width,height,touch,native)
    emit=lambda typ,body: p.evaluate("([t,b])=>fixtureEvent(t,b)",[typ,body])
    p.wait_for_function("document.querySelector('.turn-working')&&!document.querySelector('.turn-working').hidden")
    emit("notice",{"text":NOTICE})
    emit("reasoning_delta",{"response_index":0,"text":"First thought","reasoning_chars_per_second":7})
    p.wait_for_function("document.querySelector('.thinking-title')?.textContent==='Thinking'")
    assert p.locator(".turn-reasoning-info").is_hidden()
    assert p.locator(".turn-thinking").get_attribute("data-active")=="true"
    emit("text_delta",{"response_index":0,"text":"I will inspect the project."})
    tools=[
        ("a","bash",{"command":"ls -al /some/path/"+"nested/"*60},False),
        ("b","ssh_remote",{"action":"run","host":"vps-fixture","command":"uptime"},False),
        ("c","read_file",{"path":"/skills/fixture/SKILL.md"},False),
    ]
    emit("message_complete",{"response_index":0,"text":"I will inspect the project.","reasoning":"First thought",
                             "tool_calls":[{"id":i,"name":n,"input":arg} for i,n,arg,_ in tools]})
    for i,name,arg,error in tools:
        emit("tool_start",{"response_index":0,"id":i,"name":name,"input":arg})
        emit("tool_result",{"response_index":0,"id":i,"name":name,"output":"fixture output "+i,"is_error":error})
    p.wait_for_function("document.querySelector('.tool-group-label')?.textContent==='Ran 2 commands · Explored 1 skill'")
    group=p.locator(".turn-tool-group").first
    assert group.get_attribute("open") is None
    assert p.locator(".turn-work-note").inner_text()=="I will inspect the project."
    assert p.locator(".thinking-title").inner_text()=="Thought"
    assert p.locator(".tool-card").count()==3
    assert p.locator(".tool-card").first.is_hidden()
    group.locator(":scope > summary").click()
    head=p.locator("[data-tool-id=a] > summary").first
    name=head.locator(".tool-name")
    assert name.evaluate("""e=>{const r=e.getBoundingClientRect(),s=getComputedStyle(e);
      return s.whiteSpace==='nowrap'&&r.width>14&&r.height<parseFloat(s.lineHeight)*1.5}""")
    assert p.evaluate("document.documentElement.scrollWidth <= innerWidth")
    head.click()
    assert p.locator("[data-tool-id=a] .tool-body").inner_text().find("fixture output a")>=0
    assert p.locator("[data-tool-id=a] .tool-body").inner_text().find("nested/nested")>=0
    assert p.locator("[data-tool-id=b] .tool-subtitle").text_content()=="vps-fixture · uptime"
    group.evaluate("e=>e.open=false")
    emit("reasoning_delta",{"response_index":1,"text":"Second thought"})
    emit("message_complete",{"response_index":1,"text":"Checking the final state.","reasoning":"Second thought",
                             "tool_calls":[{"id":"d","name":"bash","input":{"command":"false"}}]})
    emit("tool_start",{"response_index":1,"id":"d","name":"bash","input":{"command":"false"}})
    emit("tool_result",{"response_index":1,"id":"d","name":"bash","output":"confirmed error","is_error":True})
    emit("notice",{"text":"Real provider warning"})
    emit("text_delta",{"response_index":2,"text":"**Final** answer with `code`."})
    emit("message_complete",{"response_index":2,"text":"**Final** answer with `code`.","tool_calls":[]})
    emit("finished",{"ok":True,"interrupted":False});p.evaluate("fixtureClose()")
    p.wait_for_function("document.querySelector('.turn-answer .content strong')?.textContent==='Final'&&document.querySelector('#stop-btn').hidden")
    assert p.locator(".tool-group-label").all_text_contents()==["Ran 2 commands · Explored 1 skill","1 failed"]
    assert p.locator(".turn-tool-group").nth(1).get_attribute("data-failed")=="true"
    assert p.locator(".turn-actions .message.notice").inner_text()=="Real provider warning"
    assert p.locator(".turn-working").is_hidden()
    assert p.locator(".turn-reasoning-info").is_hidden()
    assert p.locator(".turn-thinking pre").text_content()=="First thought\n\nSecond thought"
    assert p.evaluate("document.querySelector('.turn-response').lastElementChild.classList.contains('turn-answer')")
    assert p.evaluate("document.documentElement.scrollWidth <= innerWidth")
    if width>1000:
        # Preference changes must expand/collapse already-rendered groups,
        # not only cards created by future tool calls.
        for mode,opened in [("verbose",True),("focus",False),("normal",False)]:
            p.keyboard.press("Control+,")
            p.locator("#settings-nav [data-page=appearance]").click()
            p.locator("[name=transcript]").select_option(mode)
            p.locator("#settings-save").click()
            p.wait_for_function("!document.querySelector('#settings').open")
            assert all((value is not None)==opened for value in p.locator(".turn-tool-group").evaluate_all("groups=>groups.map(g=>g.getAttribute('open'))"))
            assert all((value is not None)==(opened or index==3) for index,value in enumerate(
                p.locator(".tool-card").evaluate_all("cards=>cards.map(c=>c.getAttribute('open'))")))
            assert p.locator(".tool-group-label").nth(1).inner_text()=="1 failed"
    assert not errors,errors
    evidence=os.environ.get("TRANSCRIPT_SCREENSHOTS")
    if evidence:
        path=Path(evidence);path.mkdir(parents=True,exist_ok=True)
        p.screenshot(path=str(path/f"compact-{width}.png"))
    ctx.close()
    print(f"PASS {width}px ({'touch' if touch else 'desktop'}) grouped, expanded, live, warning, final, no overflow")


if __name__=="__main__":
    with sync_playwright() as pw:
        browser=pw.chromium.launch(executable_path=os.environ.get("CHROMIUM") or None,
             args=["--no-sandbox","--disable-dev-shm-usage","--disable-gpu"])
        for dimensions in [(400,480,False,True),(520,1000,False),(320,640,True),(1260,900,False)]:
            test(browser,*dimensions)
        browser.close()
