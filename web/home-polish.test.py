#!/usr/bin/env python3
"""Real embedded UI with many tasks; check desktop home, themes and safe controls."""
from pathlib import Path
import importlib.util,os
from playwright.sync_api import sync_playwright
WEB = Path(__file__).resolve().parent
spec=importlib.util.spec_from_file_location('fixture',WEB/'studio-workspace.test.py')
f=importlib.util.module_from_spec(spec);spec.loader.exec_module(f)
titles=f.TITLES+['Task '+str(i) for i in range(3,14)]
def check(ok,label):
    assert ok,label
    print('ok',label,flush=True)
def box(p,sel): return p.locator(sel).bounding_box()
def inside(p,child,parent):
    a,b=box(p,child),box(p,parent)
    return a and b and a['x']>=b['x']-1 and a['y']>=b['y']-1 and a['x']+a['width']<=b['x']+b['width']+1 and a['y']+a['height']<=b['y']+b['height']+1
with sync_playwright() as pw:
    browser=pw.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'),args=['--disable-gpu','--no-sandbox'],headless=True)
    for theme in ['oled','glass','dark','light','midnight']:
        ctx,p,errors=f.boot(browser,theme=theme,titles=titles)
        p.wait_for_function("document.querySelectorAll('.session-item').length===14")
        b=box(p,'.intro-body .work-mascot'); c=box(p,'.conversation')
        check(c['y']+c['height']*.20 < b['y'] < c['y']+c['height']*.63,theme+' mascot centered above input')
        check(p.locator('.home-greeting').is_visible(),theme+' greeting visible')
        check(p.locator('#resume-list button').count()==3,theme+' real recent shortcuts')
        check(p.locator('.session-item:visible').count()==(6 if theme in ['oled','glass'] else 14),theme+' compact task listing only in modern themes')
        if theme in ['oled','glass']:
            check(p.locator('.session-more').is_visible(),theme+' actual reveal')
            p.locator('.session-more').click()
            check(p.locator('.session-item:visible').count()==14,theme+' show more recovers all tasks')
            p.locator('.session-more').click()
            p.locator('#search').fill('Task 13')
            check(p.locator('.session-item:visible').count()==1 and p.locator('.session-item:visible').inner_text()=='Task 13',theme+' search includes hidden history')
            p.locator('#search').clear()
            check(p.locator('.session-item:visible').count()==6,theme+' search clear restores compact list')
            check(inside(p,'#composer-project','#composer') and box(p,'#composer-project')['y']+box(p,'#composer-project')['height']<=box(p,'#prompt-input')['y'],theme+' folder selector sits above input')
            check(box(p,'#model-open')['x']< box(p,'#mode-open')['x'],theme+' model left, mode right')
        for sel in ['#prompt-input','#add-open','#model-open','#mode-open','#voice-input','#send-btn','#context-open']:
            check(inside(p,sel,'#composer'), theme+' '+sel+' reachable')
        p.locator('#prompt-input').fill('unsent draft')
        check(p.locator('#send-btn').is_enabled(),theme+' actual send available for typed draft')
        p.locator('#prompt-input').clear()
        if os.environ.get('SCREENSHOTS'):
            d=Path(os.environ['SCREENSHOTS']);d.mkdir(parents=True,exist_ok=True)
            p.screenshot(path=str(d/(theme+'-home.png')),animations='disabled')
        p.locator('#resume-list button').first.click(); p.locator('.turn-answer').wait_for()
        check(p.locator('.home-greeting').is_hidden(),theme+' active conversation has no home greeting')
        check(p.locator('#messages').is_visible(),theme+' transcript remains available')
        if theme in ['oled','glass']:
            check(box(p,'#composer-project')['y']>=box(p,'#prompt-input')['y']+box(p,'#prompt-input')['height']-1,theme+' active chat project uses existing toolbar')
        p.set_viewport_size({'width':390,'height':650})
        check(not p.evaluate("document.documentElement.scrollWidth>innerWidth"),theme+' narrow desktop no horizontal overflow')
        for sel in ['#prompt-input','#add-open','#model-open','#mode-open','#voice-input','#send-btn','#context-open']:
            check(inside(p,sel,'#composer'),theme+' narrow '+sel+' reachable')
        check(not errors,theme+' no script errors')
        ctx.close()
    ctx,p,errors=f.boot(browser,theme='oled',lang='ru')
    check(p.locator('.home-greeting').inner_text()=='Что будем делать?','localized greeting')
    check(not errors,'Russian locale no errors')
    browser.close()
