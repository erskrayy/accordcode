#!/usr/bin/env python3
"""Actual rendered and streaming code copy, secure clipboard and native fallback."""
import importlib.util,os
from pathlib import Path
from playwright.sync_api import sync_playwright
WEB=Path(__file__).parent
spec=importlib.util.spec_from_file_location('fixture',WEB/'mobile-chat.test.py')
f=importlib.util.module_from_spec(spec);spec.loader.exec_module(f)
with sync_playwright() as pw:
    browser=pw.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'),args=['--disable-gpu','--no-sandbox','--unsafely-treat-insecure-origin-as-secure=http://accordcode.test'],headless=True)
    ctx,p,errors,posts=f.start(browser,WEB,None,(1030,720),touch=False,desktop=True,plan=True)
    ctx.grant_permissions(['clipboard-read','clipboard-write'],origin='http://accordcode.test')
    prompt=p.locator('#prompt-input')
    prompt.fill('copy literal code');p.locator('#send-btn').click();p.wait_for_function("typeof fixtureEvent==='function'")
    code='python3 guess.py\n  printf \'<>& Привет\''
    markdown='Run this:\n\x60\x60\x60bash\n'+code+'\n\x60\x60\x60'
    p.evaluate("s=>fixtureEvent('text_delta',s)",markdown)
    p.evaluate("()=>fixtureEvent('finished',{ok:true,interrupted:false})")
    button=p.locator('.code-copy').last
    button.wait_for()
    assert button.get_attribute('aria-label')=='Copy code'
    block=p.locator('.code-block').last
    assert block.locator('code').text_content()==code
    b=button.bounding_box();a=block.bounding_box()
    assert b['x']>a['x']+a['width']/2 and b['x']+b['width']<=a['x']+a['width']+1
    prompt.fill('unsent draft')
    p.evaluate("document.addEventListener('copy',()=>{window.copiedSelection=document.activeElement.value;})")
    button.click()
    p.wait_for_function("document.querySelector('.code-copy')?.dataset.copyState==='copied'")
    if p.evaluate("!!navigator.clipboard?.readText"):
        assert p.evaluate("navigator.clipboard.readText()")==code
    else:
        assert p.evaluate("window.copiedSelection")==code
        # The real gesture-bound browser copy event receives the literal
        # selected text; headless shell does not expose Clipboard.readText.
        print("headless shell: real copy event verified (OS clipboard read API unavailable)")
    assert prompt.input_value()=='unsent draft' and len(posts)==1
    p.wait_for_function("!document.querySelector('.code-copy')?.dataset.copyState",timeout=3500)
    # Force the legacy selection path and observe exact text without a clipboard permission.
    p.evaluate("""()=>{Object.defineProperty(navigator,'clipboard',{value:undefined,configurable:true});
      document.execCommand=(command)=>{window.legacyCopy=document.activeElement.value;return command==='copy';};}""")
    button.click()
    assert p.evaluate("window.legacyCopy")==code
    assert button.get_attribute('data-copy-state')=='copied'
    assert not errors,errors
    if os.environ.get('SCREENSHOTS'):
        d=Path(os.environ['SCREENSHOTS']);d.mkdir(parents=True,exist_ok=True);p.screenshot(path=str(d/'code-copy.png'))
    print('Code copy: actual rendered syntax, exact clipboard text, header location, fallback, draft unchanged, no tool execution')
    ctx.close();browser.close()
