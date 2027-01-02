#!/usr/bin/env python3
"""Real embedded settings UI with synthetic local native capabilities/preferences."""
import os
from pathlib import Path
from urllib.parse import urlsplit
from playwright.sync_api import sync_playwright
WEB=Path(__file__).resolve().parent
ORIGIN="http://accordcode.test"
W="/projects/accordcode"

def run(browser, sound, system):
    ctx=browser.new_context(viewport={"width":1260,"height":800},service_workers="block")
    ctx.add_init_script("window.__accordcodeNativeNotifications={sound:"+str(sound).lower()+",system_settings:"+str(system).lower()+"};")
    p=ctx.new_page()
    p.set_default_timeout(5000)
    errors=[]
    p.on("pageerror", lambda e:errors.append(str(e)))
    prefs={"theme":"dark","language":"en","font_size":14,"transcript":"normal","send_enter":True,"show_environment":False,
           "default_mode":"write","reduced_motion":True,"interface_font":"system","code_font":"system","winter_decorations":False,
           "transcript_width":"normal","code_font_size":13,"high_contrast":False,"agent_notifications":False,
           "notification_sound":False,"notification_volume":70}
    puts=[]
    def route(r):
        if not r.request.url.startswith(ORIGIN+"/"):return r.abort()
        path=urlsplit(r.request.url).path
        if path=="/app.js":return r.fulfill(content_type="application/javascript",body="\n;".join((WEB/n).read_text() for n in ("language.js","settings.js","git.js","question.js","app.js")))
        if path in ("/","/index.html","/styles.css"):
            return r.fulfill(path=WEB/("index.html" if path=="/" else path[1:]))
        key=path.removeprefix("/api/v1")
        if key=="/desktop/preferences" and r.request.method=="PUT":
            puts.append(r.request.post_data_json)
            prefs.update(puts[-1])
        values={"/devices/me":{"role":"admin"}, "/desktop/preferences":{"username":"Erskrayy","preferences":prefs},
            "/desktop/workspace":{"workspace":W,"full_access":False,"git":{"branch":"main","dirty":False,"additions":0,"deletions":0}},
            "/models":{"connections":[{"id":"c","name":"DeepSeek","active":True,"model_ids":["deepseek-flash"]}]},
            "/sessions":{"sessions":[]}, "/desktop/extensions":{"plugins":[],"commands":[],"skills":[]}}
        return r.fulfill(json=values.get(key,{}))
    p.route("**/*",route)
    p.goto(ORIGIN+"/#token=local-fixture&desktop=1&workspace="+W)
    p.locator("#app-shell").wait_for()
    p.locator("#profile").click()
    p.locator("#settings-nav [data-page=notifications]").click()
    master=p.locator("[name=agent_notifications]")
    nsound=p.locator("[name=notification_sound]")
    volume=p.locator("[name=notification_volume]")
    assert not master.is_checked() and nsound.is_disabled() and volume.is_disabled()
    master.check()
    assert nsound.is_enabled()==sound
    assert (p.locator('a[href="accordcode://notifications/settings"]').count()==1)==system
    if sound:
        nsound.check()
        volume.fill("45")
        assert p.locator(".notification-volume-value").inner_text()=="45%"
        assert volume.is_enabled()
    else:
        assert volume.is_disabled()
        assert "System sound playback is unavailable" in p.locator("#settings-body").inner_text()
    if sound and not system and os.environ.get("SCREENSHOTS"):
        folder=Path(os.environ["SCREENSHOTS"]);folder.mkdir(parents=True,exist_ok=True)
        p.screenshot(path=str(folder/"notifications.png"), animations="disabled")
    p.locator("#settings-save").click()
    p.wait_for_function("document.querySelector('#settings').hidden || !document.querySelector('#settings').open")
    assert puts and puts[-1]["agent_notifications"] is True
    assert puts[-1]["notification_sound"]==sound
    assert puts[-1]["notification_volume"]==(45 if sound else 70)
    p.locator("#profile").click()
    p.locator("#settings-nav [data-page=notifications]").click()
    assert master.is_checked()
    assert nsound.is_checked()==sound
    assert volume.input_value()==("45" if sound else "70")
    assert not errors,errors
    print("PASS notification settings, sound=",sound,"system=",system,flush=True)
    ctx.close()

with sync_playwright() as pw:
    browser=pw.chromium.launch(executable_path=os.environ.get("CHROMIUM","/usr/bin/chromium"),args=["--no-sandbox","--disable-gpu"],headless=True)
    run(browser,True,False)
    run(browser,False,False)
    run(browser,True,True)
    browser.close()
