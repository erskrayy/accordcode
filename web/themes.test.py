#!/usr/bin/env python3
"""Real settings appearance variants; preserve original Dark, Light and Dim."""
import importlib.util,os
from pathlib import Path
from playwright.sync_api import sync_playwright
WEB=Path(__file__).parent
spec=importlib.util.spec_from_file_location('fixture',WEB/'studio-workspace.test.py')
f=importlib.util.module_from_spec(spec);spec.loader.exec_module(f)
colors={'dark':'rgb(17, 19, 21)','dim':'rgb(34, 38, 43)','light':'rgb(246, 248, 250)','glass':'rgb(9, 10, 13)','midnight':'rgb(11, 17, 28)','oled':'rgb(0, 0, 0)'}
with sync_playwright() as pw:
    browser=pw.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'),args=['--disable-gpu','--no-sandbox'],headless=True)
    for name,color in colors.items():
        ctx,p,errors=f.boot(browser,theme=name)
        f.open_first(p)
        assert p.locator('html').get_attribute('data-theme')==name
        assert p.locator('body').evaluate('e=>getComputedStyle(e).backgroundColor')==color
        assert p.locator('#profile').get_attribute('aria-label')=='Settings'
        assert p.locator('#initial').is_hidden()
        p.locator('#profile').click()
        p.locator('#settings').wait_for()
        assert p.locator('#account-menu').is_hidden()
        assert p.locator('.settings-nav-heading').count()>=3
        assert p.locator('#settings-body .setting-description').first.is_visible()
        p.locator('#settings-nav [data-page=appearance]').click()
        assert p.locator('[name=theme]').input_value()==name
        assert set(p.locator('[name=theme] option').evaluate_all('a=>a.map(e=>e.value)'))=={'dark','dim','light','glass','midnight','oled','system'}
        if os.environ.get('SCREENSHOTS'):
            d=Path(os.environ['SCREENSHOTS']);d.mkdir(parents=True,exist_ok=True)
            p.screenshot(path=str(d/(name+'-settings.png')))
        p.locator('#settings-close').click()
        if os.environ.get('SCREENSHOTS'):p.screenshot(path=str(d/(name+'-chat.png')))
        p.set_viewport_size({'width':390,'height':650})
        p.locator('#open-sidebar').click();p.locator('#profile').click()
        assert p.locator('#settings').is_visible()
        assert p.locator('#settings-body').evaluate('e=>e.scrollWidth<=e.clientWidth+1')
        p.locator('#settings-close').click()
        assert not errors,errors
        print(name,'passed')
        ctx.close()
    browser.close()
