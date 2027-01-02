#!/usr/bin/env python3
"""Actual AccordCode app DOM, SSE approval event, responsive CSS and mock decisions.
Run CHROMIUM=/path/to/chromium SCREENSHOTS=/path python web/approval-polish.test.py.
The fixture is loopback-only; no real provider or command execution."""
import importlib.util
import os
from pathlib import Path
from playwright.sync_api import sync_playwright

WEB = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('fixture', WEB / 'mobile-chat.test.py')
f = importlib.util.module_from_spec(spec); spec.loader.exec_module(f)
check = f.check
CMD = "printf '%s\\n' 'approval fixture'\n" + "\n".join(
    "echo 'line %02d %s'" % (i, "long-path/" * 24) for i in range(24)
)

def capture(p, name):
    if (out := os.environ.get("SCREENSHOTS")):
        path = Path(out); path.mkdir(parents=True, exist_ok=True)
        p.screenshot(path=str(path / (name + ".png")))

def inside(p, selector, size):
    r = p.locator(selector).bounding_box()
    return r and r['x'] >= -1 and r['y'] >= -1 and r['x']+r['width'] <= size[0]+1 and r['y']+r['height'] <= size[1]+1

def run(browser, theme, size, touch=False, contrast=False):
    f.PREFS['theme'] = theme
    f.PREFS['high_contrast'] = contrast
    ctx,p,errors,posts = f.start(browser,WEB,None,size,touch=touch,desktop=not touch)
    label = "%s-%sx%s%s" % (theme,*size,"-contrast" if contrast else "")
    trigger=p.locator('#mode-open'); trigger.focus(); p.keyboard.press('Enter')
    menu=p.locator('#mode-menu'); menu.wait_for()
    check(inside(p,'#mode-menu',size),label+' mode picker inside viewport')
    check(menu.locator('[aria-pressed=true]').count()==1,label+' actual selected mode')
    if not touch:
        r=menu.locator('button').first.bounding_box()
        check(r['height']<=34,label+' compact desktop rows')
    check(menu.locator(':focus').count()==1,label+' keyboard focus in real picker')
    capture(p,label+'-picker')
    p.keyboard.press('Escape');menu.wait_for(state='hidden')
    check(inside(p,'#composer',size),label+' composer fits')
    capture(p,label+'-composer')
    # Supply the current pending approval to the real application's authenticated
    # detail check; the request/decision is intercepted, not executed.
    p.route('**/api/v1/sessions/fixture',lambda r:r.fulfill(json={
        'id':'fixture','session':f.SESSION,'model':f.MODEL,'connection_id':'c',
        'cwd':'/fixture','messages':f.HISTORY,
        'running':{'prompt_id':'turn-qa','pending_permissions':['polish-approval']},'context':{}
    }))
    decisions=[]
    p.route('**/api/v1/sessions/fixture/permissions/polish-approval',lambda r:(
        decisions.append(r.request.post_data_json),r.fulfill(json={})
    ))
    p.locator('#prompt-input').fill('Review exact fixture command')
    p.locator('#send-btn').click();p.wait_for_function("typeof fixtureEvent === 'function'")
    p.evaluate(r"""command=>{
      fixtureEvent('tool_start',{id:'polish-call',name:'bash',input:{command}});
      fixtureEvent('permission_request',{call_id:'polish-call',request_id:'polish-approval',tool:'bash',description:'Review the exact command:\n'+command});
    }""", CMD)
    dialog=p.locator('.permission-box[open]');dialog.wait_for()
    check(inside(p,'.permission-box[open]',size),label+' approval inside viewport')
    check(dialog.locator('.code-text code').text_content()==CMD,label+' exact reviewed command retained')
    code=dialog.locator('.code-text')
    check(code.evaluate('e=>e.scrollWidth>e.clientWidth&&e.scrollHeight>e.clientHeight'),label+' long command scrolls both axes')
    check(dialog.locator('button[data-decision]').count()>=2,label+' actual decisions visible')
    check(dialog.locator('[data-decision=deny]').evaluate('e=>e===document.activeElement'),label+' safe deny receives initial focus')
    # Buttons must remain reachable even with long command content.
    for button in dialog.locator('button[data-decision]').all():
        rect=button.bounding_box()
        check(rect['x']>=-1 and rect['y']>=-1 and rect['x']+rect['width']<=size[0]+1 and rect['y']+rect['height']<=size[1]+1,
              label+' '+button.get_attribute('data-decision')+' reachable')
        if touch:check(rect['height']>=48,label+' touch target')
    capture(p,label+'-approval')
    p.keyboard.press('Tab')
    focused=dialog.locator(':focus')
    check(focused.count()==1 and focused.evaluate("e=>getComputedStyle(e).outlineStyle!=='none'"),label+' visible keyboard focus')
    dialog.locator('[data-decision=deny]').click()
    dialog.wait_for(state='hidden')
    check(decisions==[{'decision':'deny'}],label+' exact denial submitted once')
    check(not errors,label+' no unexpected requests or JS errors')
    ctx.close()

if __name__=='__main__':
    with sync_playwright() as pw:
        browser=pw.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'),
                                   headless=True,args=['--disable-gpu','--no-sandbox'])
        try:
            print('Chromium',browser.version)
            for args in [('glass',(1280,800)),('oled',(1280,800)),('glass',(320,390)),
                         ('glass',(393,800),True),('oled',(600,580),False,True)]:
                run(browser,*args)
        finally:browser.close()
    print(f'{f.count} approval polish checks passed')
