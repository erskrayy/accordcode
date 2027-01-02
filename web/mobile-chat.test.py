#!/usr/bin/env python3
"""Exercise the actual shared web app with a fake local API and controllable SSE.
Run: CHROMIUM=/path/to/chromium python3 web/mobile-chat.test.py
Requires Python 3.10+ and Playwright. No account, server, APK, or network needed.
--baseline /path/to/clean/source adds byte-for-byte desktop geometry comparisons.
"""
import argparse, json, os, sys
from pathlib import Path
from urllib.parse import urlsplit
from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parent
MODEL = "fixture/very-long-model-name-" + "2026-" * 16
SESSION = {"id":"fixture", "cwd":"/fixture","model":MODEL,"connection_id":"c","first_message":"Local fixture"}
HISTORY = [{"role": "user", "content":"Saved prompt " + str(i), "turn":i} for i in range(24)]
PREFS = {"theme":"dark","language":"en","send_enter":True,"show_environment":False,"default_mode":"write"}
ORIGIN = "http://accordcode.test"
count = 0

def check(ok, label):
    global count
    assert ok, label
    count += 1
    print("ok", count, label, flush=True)

def start(browser, web, native, size, touch=True, desktop=False, fallback=False,
          full_access=False, role="admin", file_access=False, context_detail=None, plan=False):
    ctx = browser.new_context(viewport=dict(width=size[0],height=size[1]), is_mobile=touch, has_touch=touch,
                              reduced_motion="reduce", service_workers="block")
    page = ctx.new_page(); page.set_default_timeout(5000)
    if fallback:
        page.add_init_script("delete HTMLElement.prototype.showPopover; delete HTMLElement.prototype.hidePopover;")
    errors, posts = [], []
    session = dict(SESSION)
    if plan: session["model"]="gpt-6.2-sol"
    page.on("pageerror", lambda error: errors.append(str(error)))
    def route(req):
        path = urlsplit(req.request.url).path
        if not req.request.url.startswith(ORIGIN+"/"):
            errors.append("Unexpected external request"); return req.abort()
        # Match crates/cli/src/platform/web.rs: one combined embedded script.
        if path == "/app.js":
            return req.fulfill(content_type="application/javascript",
                body="\n;".join((web/name).read_text() for name in ("language.js","settings.js","git.js","question.js","app.js")))
        if path in ("/","/index.html","/styles.css","/language.js","/app.js","/settings.js"):
            return req.fulfill(path=web / ("index.html" if path == "/" else path[1:]))
        values = {"/devices/me":{"role":role, "file_access":file_access}, "/desktop/preferences":{"username":"QA","preferences":PREFS},
            "/desktop/workspace":{"workspace":"/fixture","full_access":full_access,"git":{"branch":"topic/"+"b"*60}},
            "/models":{"connections":[{"id":"c","name":"Fixture","active":True,"model_ids":[MODEL,"fixture/short"]}]},
            "/sessions":{"sessions":[session]}, "/sessions/fixture":{"id":"fixture","session":session,"model":session["model"],
                "connection_id":"c","cwd":"/fixture","messages":HISTORY,"context":context_detail or {}}, "/sessions/fixture/messages":{"prompt_id":"turn-qa"}}
        key = path.removeprefix("/api/v1")
        if plan:
            values["/models"] = {"connections":[{"id":"c","name":"ChatGPT","active":True,"signed_in":True,"auth_kind":"chatgpt_plan","model_ids":["gpt-6.2-sol"],"models":[{"id":"gpt-6.2-sol","display_name":"GPT-6.2 Sol","reasoning_efforts":["auto","low","medium","high","xhigh","max"]}]}],"reasoning_default":"medium"}
        if key == "/sessions/fixture/model" and req.request.method == "POST":
            selected = req.request.post_data_json
            posts.append(selected)
            session.update(selected)
            return req.fulfill(json={})
        if key == "/sessions/fixture/messages":
            posts.append(req.request.post_data_json)
        if key not in values:
            errors.append("Unexpected request: " + path); return req.fulfill(status=404,body="{}")
        req.fulfill(json=values[key])
    page.route("**/*",route)
    page.add_init_script("""(() => {
      const orig = window.fetch;
      window.fetch = function(url, options) {
        if (typeof url === "string" && url.startsWith("/api/v1/sessions/fixture/events?")) {
          let n = 0;
          return Promise.resolve(new Response(new ReadableStream({start(c) {
            window.fixtureEvent = (type, text) => c.enqueue(new TextEncoder().encode(
              "id: " + (++n) + "\\nevent: " + type + "\\ndata: " + JSON.stringify({
                type, prompt_id:"turn-qa", response_index:0, ...(typeof text === "object" && text !== null ? text : {text})}) + "\\n\\n"));
          }}), {headers:{"Content-Type":"text/event-stream"}}));
        }
        return orig.call(this,url,options);
      };
    })()""")
    page.goto(ORIGIN + "/#token=local-fixture" + ("&desktop=1" if desktop else ""))
    try: page.wait_for_selector("#app-shell.active-chat", timeout=6000)
    except Exception: raise AssertionError((errors, page.locator("#auth-error").text_content(), page.locator("#feedback").text_content()))
    if native:
        # Same order as onPageFinished, using the unmodified host assets.
        page.evaluate("document.documentElement.classList.add('android-app');document.body.classList.add('android-app','android-native')")
        page.add_style_tag(path=native / "mobile-material.css")
        page.evaluate((native / "mobile-workspace.js").read_text())
    page.evaluate("() => new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))")
    return ctx,page,errors,posts

def rect(page,selector):
    return page.locator(selector).bounding_box()

def tick(page):
    page.evaluate("() => new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)))")

def metrics(page):
    return page.evaluate("""() => Object.fromEntries(['#composer','#prompt-input','#model-open','#mode-select',
      '#messages','.sidebar','.topbar','#send-btn'].map(s=>{const e=document.querySelector(s), r=e.getBoundingClientRect();
      return [s,[r.x,r.y,r.width,r.height,getComputedStyle(e).fontSize]]}))""")

def run(browser, native, baseline):
    for w,h in [(320,640),(393,800),(650,410)]:
        ctx,p,errors,posts = start(browser,WEB,native,(w,h))
        check(p.locator("html").get_attribute("data-mobile-chat") is not None, f"{w}px Android layout active")
        check(p.locator("#composer .options").count() == 1, "production Android overlay integrated")
        form=rect(p,"#composer"); visible=[rect(p,s) for s in ("#add-open","#model-open","#mode-open","#send-btn","#voice-input")]
        check(all(r and r['width']>=47.9 and r['height']>=47.9 for r in visible), "primary targets at least 48×48")
        check(all(r['x']>=form['x']-1 and r['x']+r['width']<=form['x']+form['width']+1 for r in visible), "primary controls reachable without panning")
        check(p.evaluate("document.documentElement.scrollWidth <= innerWidth"), "no horizontal page overflow")
        tick_box=p.locator("#prompt-nav .prompt-tick").first.bounding_box()
        check(tick_box and tick_box["width"]>=48 and tick_box["height"]>=48,"transcript navigation has 48px touch targets")
        p.locator("#model-open").click()
        p.locator("#model-search").fill("short")
        check(p.locator("#model-results button").all_text_contents()==["fixture/short"],"model picker filter retains identity")
        box=rect(p,"#model-menu")
        check(box['x']>=0 and box['x']+box['width']<=w+1 and box['y']>=0 and box['y']+box['height']<=h+1,"picker fits viewport")
        p.locator("#model-search").fill("")
        p.locator('#model-results button[aria-pressed="true"]').click()
        p.locator("#model-menu").wait_for(state="hidden")
        p.locator("#mode-select").select_option("auto")
        check(p.locator("#mode-readout").inner_text()=="Auto" and "safe" in p.locator("#mode-select option:checked").inner_text(), "compact mode retains full native choice")
        inp=p.locator("#prompt-input"); inp.fill("beforeAFTER")
        inp.evaluate("e=>e.setSelectionRange(6,6)")
        p.locator("#insert-line").click()
        check(inp.input_value()=="before\nAFTER" and not posts,"touch newline edits at caret without submitting")
        inp.evaluate("""e=>e.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',isComposing:true,bubbles:true,cancelable:true}))""")
        check(not posts,"IME composition does not submit")
        inp.fill("line\n"*30)
        cap=rect(p,"#prompt-input")['height']
        p.set_viewport_size({"width":w,"height":280}); tick(p)
        check(rect(p,"#prompt-input")['height']<cap and rect(p,"#composer")['y']+rect(p,"#composer")['height']<=280,"resize-mode keyboard bounds textarea and composer")
        check(p.locator("#messages").evaluate("e=>e.clientHeight")>40 and inp.input_value()=="line\n"*30, "resizing preserves draft and readable transcript")
        # Host/browser retaining a tall layout viewport while the IME shrinks
        # only visualViewport. This is a geometry simulation, not a real IME.
        p.set_viewport_size({"width":w,"height":h}); tick(p)
        p.evaluate("""() => {let vv=visualViewport; Object.defineProperty(vv,'height',{value:255,configurable:true});
            vv.dispatchEvent(new Event('resize'));}""");tick(p)
        check(rect(p,"#app-shell")['height']==255 and rect(p,"#send-btn")['y']+48<=255,"overlay-mode visual viewport avoids double keyboard subtraction")
        p.evaluate("delete visualViewport.height; visualViewport.dispatchEvent(new Event('resize'))");tick(p)
        check(rect(p,"#app-shell")['height']==h,"keyboard close restores height")
        check(not errors, "no browser/runtime errors"); ctx.close()

    ctx,p,errors,posts=start(browser,WEB,native,(360,640))
    p.locator("#prompt-input").fill("Write a fixture");p.locator("#send-btn").click()
    try: p.wait_for_function("typeof fixtureEvent === 'function'")
    except Exception: raise AssertionError((posts, errors, p.locator("#feedback").inner_text(), p.locator("#status-stat").text_content(), p.locator("#prompt-input").input_value(),p.locator("#composer").evaluate("e=>e.checkValidity()")))
    check(len(posts)==1 and posts[0]['text']=="Write a fixture", "normal send generates exactly one mock POST")
    code="\x60\x60\x60js\n"+"let value = '"+"A"*400+"';\n"
    p.evaluate("s=>fixtureEvent('text_delta',s)",code)
    pre=p.locator(".turn-answer .code-text").last; pre.wait_for()
    check(pre.evaluate("e=>e.scrollWidth > e.clientWidth+100"), "unbroken code scrolls inside its own pane")
    gap="e=>e.scrollHeight-e.clientHeight-e.scrollTop"
    tick(p);check(p.locator("#messages").evaluate(gap)<3, "live stream follows tail")
    pre.evaluate("e=>e.scrollLeft=110");p.evaluate("fixtureEvent('text_delta','// next line\\n')")
    p.wait_for_function("document.querySelector('.turn-answer .code-text')?.textContent.includes('// next line')")
    check(pre.evaluate("e=>e.scrollLeft")>=108, "next streamed delta retains horizontal code position")
    p.locator("#messages").evaluate("e=>e.scrollTop=80");p.locator("#chat-latest").wait_for()
    y=p.locator("#messages").evaluate("e=>e.scrollTop")
    p.evaluate("s=>fixtureEvent('text_delta',s)","\x60\x60\x60\n"+"new paragraph\n\n"*32+"tail-marker")
    p.wait_for_function("document.querySelector('.turn-answer')?.textContent.includes('tail-marker')")
    check(abs(p.locator("#messages").evaluate("e=>e.scrollTop")-y)<3, "stream does not pull reader out of history")
    p.locator("#chat-latest").click();tick(p)
    check(p.locator("#messages").evaluate(gap)<3 and not p.locator("#chat-latest").is_visible(),"latest action resumes following")
    p.evaluate("fixtureEvent('finished','')");p.locator("#stop-btn").wait_for(state="hidden")
    check(len(posts)==1 and not errors,"stream completion has no replay or JS errors")
    ctx.close()

    ctx,p,errors,_=start(browser,WEB,None,(390,760))
    check(p.locator("#mode-readout").is_visible() and p.locator("#model-open").is_visible(),"shared touch browser works without host injection")
    p.set_viewport_size({"width":920,"height":680});tick(p)
    check(p.locator("html").get_attribute("data-mobile-chat") is None and not p.locator("#mode-readout").is_visible(),
          "wide resize restores normal controls")
    ctx.close()

    for size in [(1280,800),(600,580)]:
        ctx,p,errors,_=start(browser,WEB,None,size,touch=False,desktop=True)
        check(not p.locator("#insert-line").is_visible() and p.locator("html").get_attribute("data-mobile-chat") is None,"desktop retains existing controls")
        if baseline:
            c2,p2,e2,_=start(browser,baseline/"web",None,size,touch=False,desktop=True)
            check(metrics(p)==metrics(p2) and not e2, f"desktop {size[0]}px: 8 measured elements match original layout exactly")
            c2.close()
        check(not errors,"desktop boot clean");ctx.close()

if __name__=="__main__":
    op=argparse.ArgumentParser(description=__doc__)
    op.add_argument("--android-assets",type=Path,default=WEB.parent/"android/app/src/main/assets")
    op.add_argument("--baseline",type=Path);args=op.parse_args()
    with sync_playwright() as pw:
        browser=pw.chromium.launch(executable_path=os.environ.get("CHROMIUM"),args=["--disable-gpu"],headless=True)
        print("Chromium",browser.version, flush=True)
        try: run(browser,args.android_assets,args.baseline)
        finally: browser.close()
    print(f"{count} browser checks passed")
