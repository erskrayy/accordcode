#!/usr/bin/env python3
"""Real browser compact native-desktop geometry and interaction checks.
Run: CHROMIUM=/path/to/chrome-headless-shell python3 web/desktop-compact.test.py
Optional SCREENSHOTS directory writes screenshots of the actual web app.
"""
import importlib.util
import os
from pathlib import Path
from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("mobile_chat_fixture", WEB / "mobile-chat.test.py")
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)
check, rect, tick = fixture.check, fixture.rect, fixture.tick
SHOT = os.environ.get("SCREENSHOTS")

def screenshot(page, name):
    if SHOT:
        directory = Path(SHOT)
        directory.mkdir(parents=True, exist_ok=True)
        page.screenshot(path=str(directory / (name + ".png")))

def inside(p, selector, width, height):
    box = rect(p, selector)
    check(box and box["x"] >= -0.5 and box["y"] >= -0.5 and
          box["x"] + box["width"] <= width + 0.5 and box["y"] + box["height"] <= height + 0.5,
          selector + " is reachable inside viewport")

def main(browser):
    for w,h in [(320,390),(360,420),(400,480),(520,360),(720,300)]:
        label = f"{w}x{h}"
        ctx, p, errors, posts = fixture.start(browser, WEB, None, (w,h),touch=False,desktop=True)
        check(p.locator("html").get_attribute("data-compact-desktop") is not None, label+" compact desktop active")
        check(p.locator("html").get_attribute("data-mobile-chat") is None, label+" never adopts touch mode")
        check(p.evaluate("document.documentElement.scrollWidth <= innerWidth && document.body.scrollWidth <= innerWidth"),
              label+" no horizontal overflow")
        check(rect(p, ".topbar")["height"] <= 36.5, label+" slim topbar")
        check(rect(p, "#session-title")["width"] >= 40, label+" session title still visible")
        for selector in ("#open-sidebar","#task-menu-open","#details",".controls a:last-child",
                         "#prompt-input","#send-btn","#add-open","#model-open","#mode-open","#context-open","#voice-input"):
            inside(p, selector, w,h)
        check(rect(p,".options")["height"] <= 32, label+" composer options one compact row")
        check(rect(p,"#messages")["height"] >= h-156 and rect(p,"#messages")["height"] > rect(p,".compose-area")["height"],
              label+" conversation owns remaining height")
        check(rect(p,"#mode-open")["height"] <= 30 and rect(p,"#model-open")["height"] <= 30,
              label+" model and mode no oversized touch targets")
        check(rect(p,"#model-name")["width"] >= 40, label+" selected model still readable")
        check(p.locator("#mode-readout").is_visible(),
              label+" selected permission mode still readable")
        screenshot(p,label+"-normal")
        mode=p.locator("#mode-open")
        p.keyboard.press("Tab"); mode.focus()
        check(mode.evaluate("e=>getComputedStyle(e).outlineStyle !== 'none' && parseFloat(getComputedStyle(e).outlineWidth)<=2"),
              label+" keyboard focus remains a subtle inset outline")
        mode.click(); inside(p,"#mode-menu",w,h)
        p.locator('#mode-menu [data-mode-value="auto"]').click()
        check(p.locator("#mode-select").input_value()=="auto",label+" compact mode changes actual selection")
        screenshot(p,label+"-auto")
        p.locator("#model-open").click(); inside(p,"#model-menu",w,h)
        screenshot(p,label+"-models")
        p.locator("#model-search").fill("short")
        p.locator("#model-results button").click()
        p.wait_for_function("document.querySelector('#model-name')?.textContent==='fixture/short'")
        check(posts==[{"connection_id":"c","model":"fixture/short"}],label+" actual selected model changed exactly once")
        inp=p.locator("#prompt-input"); inp.fill(("draft\n"*48).strip())
        tick(p)
        check(inp.evaluate("e=>e.scrollHeight>e.clientHeight"),label+" long prompt scrolls within bounded input")
        check(rect(p,"#messages")["height"]>=70,label+" long draft still leaves usable transcript")
        check(p.evaluate("document.documentElement.scrollWidth <= innerWidth"),label+" long draft no overflow")
        inside(p,"#send-btn",w,h)
        screenshot(p,label+"-long-draft")
        inp.fill("")
        check(p.locator("#settings-direct").count()==0,label+" duplicate sidebar settings removed")
        p.locator("#open-sidebar").click()
        p.locator("#profile").click()
        check(p.locator("#account-menu").is_hidden(),label+" direct settings hides account popup")
        p.locator("#settings").wait_for()
        p.locator("#settings-close").click()
        p.locator("#close-sidebar").click()
        p.keyboard.press("Control+,")
        p.locator("#settings").wait_for()
        p.locator("#settings-close").click()
        check(not errors,label+" profile Settings and Ctrl+, work without JS errors")
        ctx.close()
    # Wider native desktop must keep its ordinary scale and all settings paths.
    ctx,p,errors,_=fixture.start(browser,WEB,None,(1280,800),touch=False,desktop=True)
    check(p.locator("html").get_attribute("data-compact-desktop") is None,"wide desktop not compact")
    check(rect(p,".topbar")["height"]==34 and rect(p,"#mode-open")["height"]<=30,"wide desktop compact density")
    check(p.locator("#settings-direct").count()==0 and p.locator("#profile").is_visible(),"wide profile remains only sidebar settings entry")
    p.set_viewport_size({"width":400,"height":480});tick(p)
    check(p.locator("html").get_attribute("data-compact-desktop") is not None,"wide to compact transition")
    p.set_viewport_size({"width":1280,"height":800});tick(p)
    check(p.locator("html").get_attribute("data-compact-desktop") is None and rect(p,".topbar")["height"]==34,
          "compact to wide restores desktop")
    check(not errors,"resizing clean")
    ctx.close()

if __name__=="__main__":
    with sync_playwright() as pw:
        browser=pw.chromium.launch(executable_path=os.environ.get("CHROMIUM"),args=["--disable-gpu"],headless=True)
        try:
            print("Chromium",browser.version,flush=True)
            main(browser)
        finally: browser.close()
    print(f"{fixture.count} compact desktop checks passed")
