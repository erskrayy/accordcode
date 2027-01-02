#!/usr/bin/env python3
"""Real embedded composer test: slash menu during a synthetic live SSE stream."""
import os,importlib.util
from pathlib import Path
from playwright.sync_api import sync_playwright
WEB=Path(__file__).parent
spec=importlib.util.spec_from_file_location('fixture',WEB/'mobile-chat.test.py')
f=importlib.util.module_from_spec(spec);spec.loader.exec_module(f)
with sync_playwright() as pw:
    browser=pw.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'),args=['--disable-gpu','--no-sandbox'],headless=True)
    for size in [(1280,800),(400,480)]:
        ctx,p,errors,posts=f.start(browser,WEB,None,size,touch=False,desktop=True)
        cancels=[]
        p.route('**/api/v1/sessions/fixture/cancel',lambda req:(cancels.append(req.request.method),req.fulfill(json={})))
        box=p.locator('#prompt-input')
        box.fill('test streaming')
        p.locator('#send-btn').click()
        p.wait_for_function("typeof fixtureEvent==='function'")
        p.locator('#stop-btn').wait_for()
        p.evaluate("fixtureEvent('reasoning_delta','Thinking')")
        box.fill('/')
        p.locator('#slash-menu').wait_for()
        text=p.locator('#slash-menu').inner_text()
        assert '/context' in text and '/stop' in text and '/diff' in text
        assert '/model' not in text and '/new' not in text
        p.keyboard.press('Escape')
        assert p.locator('#slash-menu').is_hidden() and not cancels
        box.fill('/context');p.keyboard.press('Enter')
        assert p.locator('#context-panel').is_visible()
        p.keyboard.press('Escape')
        box.fill('/diff');p.keyboard.press('Enter')
        assert p.locator('#environment').is_visible()
        assert p.locator('#environment').text_content().find('Manage connections')<0
        box.fill('draft while generating');p.keyboard.press('Enter')
        assert len(posts)==1 and box.input_value()=='draft while generating'
        box.fill('/stop');p.keyboard.press('Enter')
        p.wait_for_function("document.querySelector('#status-stat').textContent==='Stopping…'")
        assert cancels==['POST'] and len(posts)==1 and not errors
        print(size,'live slash and draft checks passed')
        ctx.close()
    browser.close()
