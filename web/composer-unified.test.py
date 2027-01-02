#!/usr/bin/env python3
"""Exercise unified Desktop composer, actual per-prompt effort and toast lifecycle."""
import importlib.util,os
from pathlib import Path
from playwright.sync_api import sync_playwright
WEB=Path(__file__).parent
spec=importlib.util.spec_from_file_location('fixture',WEB/'mobile-chat.test.py')
f=importlib.util.module_from_spec(spec);spec.loader.exec_module(f)

def check(p, cond, name):
    assert cond, name
    print('ok',name,flush=True)

with sync_playwright() as pw:
    browser=pw.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'),args=['--disable-gpu','--no-sandbox'],headless=True)
    ctx,p,errors,posts=f.start(browser,WEB,None,(1280,800),touch=False,desktop=True,plan=True)
    p.locator('#details').click()
    plan=p.locator('#chatgpt-plan-status')
    check(p,plan.is_visible() and plan.evaluate("e=>!!e.closest('#environment')"),'plan status lives in right inspector')
    check(p,p.locator('#chatgpt-plan-status a').get_attribute('href')=='accordcode://connections/chatgpt/usage','usage native action preserved')
    composer=p.locator('#composer').bounding_box()
    for id in ['#prompt-input','#add-open','#voice-input','#mode-open','#model-open','#reasoning-open','#send-btn']:
        box=p.locator(id).bounding_box()
        check(p,box and box['x']>=composer['x']-1 and box['y']>=composer['y']-1 and box['x']+box['width']<=composer['x']+composer['width']+1 and box['y']+box['height']<=composer['y']+composer['height']+1,id+' inside unified composer')
    effort=p.locator('#reasoning-select');check(p,effort.input_value()=='medium','server preference displayed')
    trigger=p.locator('#reasoning-open'); menu=p.locator('#reasoning-menu')
    check(p,trigger.inner_text()=='Medium' and effort.is_hidden(),'matching custom button, no native select')
    trigger.click()
    check(p,menu.is_visible() and menu.locator('[aria-pressed=true]').inner_text()=='Medium','current reasoning highlighted')
    p.keyboard.press('Escape')
    check(p,menu.is_hidden() and trigger.evaluate('e=>e===document.activeElement'),'Escape restores focus')
    trigger.click()
    p.wait_for_function("document.activeElement.textContent==='Medium'")
    p.keyboard.press('ArrowDown');p.keyboard.press('ArrowDown');p.keyboard.press('Enter')
    check(p,trigger.inner_text()=='Extra high' and effort.input_value()=='xhigh' and menu.is_hidden(),'keyboard selection updates visible chip and request state')
    if os.environ.get('SCREENSHOTS'):
        d=Path(os.environ['SCREENSHOTS']);d.mkdir(parents=True,exist_ok=True)
        p.screenshot(path=str(d/'reasoning-closed.png'))
        trigger.click();p.screenshot(path=str(d/'reasoning-open.png'));p.keyboard.press('Escape')
    p.locator('#prompt-input').fill('test original');p.locator('#send-btn').click();p.wait_for_function("typeof fixtureEvent==='function'")
    check(p,posts[-1]['reasoning_effort']=='xhigh','actual selected effort sent in POST')
    check(p,effort.is_disabled() and trigger.is_disabled(),'reasoning locked while generating')
    p.evaluate("fixtureEvent('error',{message:'Fixture provider error'})")
    p.evaluate("fixtureEvent('finished',{ok:false,interrupted:false})")
    p.locator('#retry-toast').wait_for();p.locator('#retry-toast-action').wait_for()
    check(p,p.locator('#retry-toast-message').inner_text()=='Fixture provider error','transient error retains exact message')
    check(p,p.locator('#retry-toast').bounding_box()['y'] < p.locator('#composer').bounding_box()['y'],'toast above input')
    check(p,p.locator('#feedback').inner_text()=='','no duplicate bottom retry line')
    if os.environ.get('SCREENSHOTS'):
        d=Path(os.environ['SCREENSHOTS']);d.mkdir(parents=True,exist_ok=True);p.screenshot(path=str(d/'composer-toast.png'))
    p.locator('#prompt-input').fill('unsent draft');p.locator('#retry-toast-action').click()
    check(p,len(posts)==1 and p.locator('#prompt-input').input_value()=='unsent draft','retry never overwrites existing draft')
    p.locator('#retry-toast-close').click();check(p,p.locator('#retry-toast').is_hidden(),'toast dismissible')
    p.locator('#prompt-input').fill('test timeout');p.locator('#send-btn').click();p.wait_for_function("document.querySelector('#stop-btn').hidden===false")
    p.evaluate("fixtureEvent('error',{message:'Second error'})");p.evaluate("fixtureEvent('finished',{ok:false,interrupted:false})")
    p.locator('#retry-toast').wait_for();p.mouse.move(10,10)
    p.wait_for_function("document.querySelector('#retry-toast').hidden",timeout=12000)
    check(p,p.locator('#retry-toast').is_hidden(),'toast auto-dismisses')
    check(p,not errors,'no JS errors')
    ctx.close()
    for w,h,touch,desktop,fallback in [(400,640,False,True,True),(320,640,True,False,False),(393,800,True,False,True)]:
        native=None if desktop else WEB.parent/'android/app/src/main/assets'
        ctx,p,errors,posts=f.start(browser,WEB,native,(w,h),touch=touch,desktop=desktop,fallback=fallback,plan=True)
        trigger=p.locator('#reasoning-open');trigger.click()
        menu=p.locator('#reasoning-menu');menu.locator('button',has_text='High').first.click()
        check(p,trigger.inner_text()=='High' and menu.is_hidden(),f'{w}px custom picker works (fallback={fallback})')
        form=p.locator('#composer').bounding_box()
        for sel in ['#model-open','#reasoning-open','#send-btn','#voice-input','#mode-open']:
            box=p.locator(sel).bounding_box()
            check(p,box and box['x']>=form['x']-1 and box['x']+box['width']<=form['x']+form['width']+1, f'{w}px {sel} reachable')
            if touch: check(p,box['width']>=47.9 and box['height']>=47.9,f'{w}px {sel} touch target')
        check(p,not errors,f'{w}px no JS errors')
        ctx.close()
    browser.close()
