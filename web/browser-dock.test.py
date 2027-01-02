#!/usr/bin/env python3
"""Real web workspace test for native dock state and inspector restoration."""
import importlib.util,os
from pathlib import Path
from playwright.sync_api import sync_playwright
WEB=Path(__file__).parent
spec=importlib.util.spec_from_file_location('fixture',WEB/'mobile-chat.test.py')
f=importlib.util.module_from_spec(spec);spec.loader.exec_module(f)
with sync_playwright() as pw:
    browser=pw.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'),args=['--disable-gpu','--no-sandbox'],headless=True)
    ctx,p,errors,posts=f.start(browser,WEB,None,(1440,840),touch=False,desktop=True,plan=True)
    def event(opened,inspect=False):
        p.evaluate("d=>window.dispatchEvent(new CustomEvent('accordcode:browser-dock',{detail:d}))",{"open":opened,"inspect":inspect})
    p.locator('#details').click()
    assert p.locator('#environment').is_visible()
    p.locator('#prompt-input').fill('unsent draft')
    event(True)
    p.set_viewport_size({"width":850,"height":840})
    assert p.locator('#environment').is_hidden()
    assert p.locator('#browser-open').get_attribute('aria-pressed')=='true'
    assert p.locator('#prompt-input').input_value()=='unsent draft'
    assert p.locator('.turn-response,.message.user').count()>0
    assert p.locator('#composer').bounding_box()['width']>0
    event(True) # duplicate native notification must not erase saved state
    p.set_viewport_size({"width":1440,"height":840})
    event(False)
    assert p.locator('#environment').is_visible()
    assert p.locator('#browser-open').get_attribute('aria-pressed')=='false'
    assert p.locator('#prompt-input').input_value()=='unsent draft'
    p.locator('#details').click()
    assert p.locator('#environment').is_hidden()
    event(True);event(False)
    assert p.locator('#environment').is_hidden()
    event(True);event(False,True)
    assert p.locator('#environment').is_visible()
    assert not errors and not posts
    print('Browser dock: inspector hidden/restored, draft and chat preserved, repeated transitions clean')
    ctx.close();browser.close()
