#!/usr/bin/env python3
"""Real shared web app plus the packaged Android JS/CSS, no provider or network."""
import importlib.util
import os
from pathlib import Path
from playwright.sync_api import sync_playwright
here = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('fixture',here/'mobile-chat.test.py')
fixture = importlib.util.module_from_spec(spec);spec.loader.exec_module(fixture)
native = here.parent/'android/app/src/main/assets'
count = 0

def check(ok, label):
    global count
    assert ok, label
    count += 1
    print('ok',count,label,flush=True)

def back(page, dismiss=True):
    return page.evaluate('(dismiss) => window.__accordAndroidBack(dismiss)',dismiss)

with sync_playwright() as pw:
    path=os.environ.get('CHROMIUM')
    browser=pw.chromium.launch(executable_path=path,headless=True,args=['--no-sandbox','--disable-gpu'])
    for size, fallback in [((320,640),False),((393,800),False),((650,410),False),((393,800),True)]:
        ctx,p,errors,posts=fixture.start(browser,here,native,size,fallback=fallback,
                       context_detail={'used_tokens':12345,'limit_tokens':128000})
        context=p.locator('#context-open')
        exact=p.locator('#android-context-counts')
        check(' '.join(exact.locator('span').all_text_contents())=='12,345 / 128,000',f'{size} exact raw counts')
        check('12,345 / 128,000' in context.get_attribute('aria-label'),'spoken exact counts')
        check(exact.is_visible() == (size[0]<420),'narrow exact counts vs wide native display')
        if size[0]<420:
            check(context.bounding_box()['width']>=47.9 and context.bounding_box()['height']>=47.9,'48px context hit target')
        p.locator('#context-open').click()
        check(p.locator('#context-panel').is_visible(),'context opened')
        check(back(p)=='handled' and not p.locator('#context-panel').is_visible(),'Back closes context only')
        p.locator('#add-open').click()
        check(back(p)=='handled' and not p.locator('#add-menu').is_visible(),'Back closes Add')
        p.locator('#model-open').click()
        check(back(p)=='handled' and not p.locator('#model-menu').is_visible(),'Back closes model picker')
        p.locator('#mode-open').click()
        check(back(p)=='handled' and not p.locator('#mode-menu').is_visible(),'Back closes mode')
        p.locator('#open-sidebar').click()
        check(back(p)=='handled' and not p.locator('#sidebar').is_visible(),'Back dismisses project drawer')
        p.locator('#details').click()
        check(back(p)=='handled' and not p.locator('#app-shell').evaluate("(e)=>e.classList.contains('inspecting')"),'Back dismisses details')
        p.evaluate("document.getElementById('rename-task').showModal()")
        check(back(p)=='handled' and not p.locator('#rename-task').is_visible(),'Back cancels rename dialog')
        p.locator('#prompt-input').fill('/mo')
        check(p.locator('#slash-menu').is_visible(),'slash command visible')
        check(back(p)=='handled' and not p.locator('#slash-menu').is_visible(),'Back dismisses slash without running command')
        check(p.locator('#prompt-input').input_value()=='/mo','slash draft retained')
        p.locator('#prompt-input').fill('Незавершённое сообщение')
        check(back(p)=='draft' and back(p,False)=='draft','system and explicit navigation request draft confirmation')
        check(p.locator('#prompt-input').input_value()=='Незавершённое сообщение','draft remains untouched')
        p.locator('#prompt-input').fill('')
        p.evaluate("const b=document.createElement('span');b.className='draft-badge';document.querySelector('#sidebar').append(b)")
        check(back(p)=='draft','inactive session draft also protected')
        p.evaluate("document.querySelector('#sidebar > .draft-badge').remove()")
        check(back(p)=='leave','no transient UI or draft allows returning')
        check(not posts,'back handling never submits or stops tasks')
        check(not errors,f'no JS errors ({size}, fallback={fallback})')
        ctx.close()
    ctx,p,errors,posts=fixture.start(browser,here,native,(393,800),context_detail={'used_tokens':512,'limit_tokens':128000,'estimated':True})
    check(' '.join(p.locator('#android-context-counts span').all_text_contents())=='— / 128,000','estimated used tokens never shown as exact')
    check('— / 128,000' in p.locator('#context-open').get_attribute('aria-label'),'unknown count and exact limit accessible')
    ctx.close()
    ctx,p,errors,posts=fixture.start(browser,here,native,(393,800))
    p.locator('#prompt-input').fill('run a mock task')
    p.locator('#send-btn').click()
    p.locator('#stop-btn').wait_for(state='visible')
    p.locator('#add-open').click()
    check(back(p)=='handled','Back during streaming dismisses menu')
    check(p.locator('#stop-btn').is_visible(),'Back does not stop streaming')
    check(len(posts)==1,'only explicit send registered')
    ctx.close()
    browser.close()
print(f'{count} Android navigation and exact-context checks passed')
