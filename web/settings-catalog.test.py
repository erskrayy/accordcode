#!/usr/bin/env python3
"""Actual settings UI in Chromium: provider icon routes, independent skills and commands."""
import importlib.util,os
from pathlib import Path
from playwright.sync_api import sync_playwright
WEB=Path(__file__).parent
spec=importlib.util.spec_from_file_location('fixture',WEB/'studio-workspace.test.py')
f=importlib.util.module_from_spec(spec);spec.loader.exec_module(f)
with sync_playwright() as pw:
    browser=pw.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'),args=['--disable-gpu','--no-sandbox'],headless=True)
    ctx,p,errors=f.boot(browser)
    p.route("**/api/v1/desktop/connections",lambda r:r.fulfill(json={"connections":[{"id":"c","name":"DeepSeek","base_url":"https://provider.invalid/v1","protocol":"open_ai_chat_completions","default_model":"deepseek-flash","model_ids":["deepseek-flash"],"active":True,"editable":True,"auth_kind":"api_key"},{"id":"local","name":"Local","base_url":"http://127.0.0.1:9/v1","protocol":"open_ai_chat_completions","default_model":"qwen-coder","model_ids":["qwen-coder"],"active":False,"editable":True,"auth_kind":"api_key"}],"active_connection":"c","cleanup_pending":False}))
    p.route("**/api/v1/desktop/extensions",lambda r:r.fulfill(json={"plugins":[],"commands":[{"name":"/skills","kind":"built_in","description":"List skills"},{"name":"/my-command","kind":"custom","description":"User command"}],"skills":[{"name":"my-skill","description":"User skill"}],"agent":{"read_only":False}}))
    p.route("**/api/v1/desktop/extensions/editor",lambda r:r.fulfill(json={"items":[{"id":"local/command.md","name":"my-command-file","kind":"command","origin":"local"},{"id":"local/skill.md","name":"my-skill-file","kind":"skill","origin":"local"}]}))
    p.locator('#profile').click()
    p.locator('#settings-nav [data-page=connections]').click()
    p.locator('.connection-delete').first.wait_for()
    icons=p.locator('.provider-icon')
    assert icons.count()==9
    assert icons.evaluate_all("a=>a.every(e=>e.querySelector('svg')&&e.getAttribute('aria-label')===e.title&&e.textContent.trim()==='')")
    assert icons.evaluate_all("a=>a.map(e=>e.getAttribute('href'))")==[
      "accordcode://connections/chatgpt","accordcode://clients/claude","accordcode://connections/new/gemini",
      "accordcode://connections/oauth","accordcode://connections/new/anthropic","accordcode://connections/new/openai",
      "accordcode://connections/new/deepseek","accordcode://clients","accordcode://connections/new"]
    if os.environ.get("SCREENSHOTS"):
      d=Path(os.environ["SCREENSHOTS"]);d.mkdir(parents=True,exist_ok=True);p.screenshot(path=str(d/"provider-icons.png"))
    p.set_viewport_size({"width":390,"height":720})
    assert p.locator('#settings-body').evaluate("e=>e.scrollWidth<=e.clientWidth+1")
    p.set_viewport_size({"width":1360,"height":840})
    p.locator('#settings-nav [data-page=skills]').click()
    p.locator('.skill-library').get_by_text('my-skill-file',exact=True).wait_for()
    assert "my-command-file" not in p.locator('#settings-body').inner_text() and "/skills" not in p.locator('#settings-body').inner_text()
    p.locator('#settings-nav [data-page=commands]').click()
    p.locator('.skill-library').get_by_text('my-command-file',exact=True).wait_for()
    assert "my-skill-file" not in p.locator('#settings-body').inner_text()
    assert not p.locator('.builtin-command-reference').evaluate("e=>e.open")
    p.locator('.builtin-command-reference summary').click()
    assert p.locator('.builtin-command-reference').get_by_text('/skills',exact=True).is_visible()
    assert not errors,errors
    print("Provider icons, compact mobile layout, actual skill isolation, custom command editor and collapsed reference passed")
    ctx.close();browser.close()
