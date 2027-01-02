#!/usr/bin/env python3
"""Exercise the actual embedded question frontend against a scoped mock SSE session."""
import os,importlib.util
from pathlib import Path
from playwright.sync_api import sync_playwright
WEB=Path(__file__).parent
spec=importlib.util.spec_from_file_location('fixture',WEB/'transcript-compact.test.py')
f=importlib.util.module_from_spec(spec);spec.loader.exec_module(f)
with sync_playwright() as pw:
    browser=pw.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'),args=['--disable-gpu','--no-sandbox'],headless=True)
    for size in [(1280,800),(400,480)]:
        ctx,p,errors=f.start(browser,*size,native=True)
        p.add_style_tag(path=WEB/'question.css')
        answered=[]; pending={}
        def detail(req):
            req.fulfill(json={'running':{'prompt_id':'turn-qa','pending_question':pending.copy() if pending else None}})
        def reply(req):
            answered.append(req.request.post_data_json);pending.clear();req.fulfill(json={'ok':True})
        p.route('**/api/v1/sessions/fixture',detail)
        p.route('**/api/v1/sessions/fixture/questions/*',reply)
        def ask(id, screenshot=False):
            pending.update({'session_id':'fixture','prompt_id':'turn-qa','request_id':id,'question':('Как поступить с изменениями?' if screenshot else 'Which <script>window.injected=1</script>?'),
                            'options':([{'label':'Оставить в текущей ветке','description':'Продолжить работу без новой ветки'},{'label':'Создать отдельную ветку','description':'Изолировать правки'}] if screenshot else [{'label':'Use existing','description':'Stay compatible'},{'label':'New flow','description':'Separate'}])})
            p.evaluate('body=>fixtureEvent("question_request",body)',pending.copy())
            q=p.locator('.accord-question');q.wait_for();return q
        q=ask('question-one')
        assert q.locator('.accord-question-prompt').inner_text()=='Which <script>window.injected=1</script>?'
        assert p.evaluate('window.injected===undefined')
        assert q.locator('button[type=submit]').is_disabled()
        q.locator('input[value="0"]').check()
        assert not answered
        q.locator('button[type=submit]').click()
        q.wait_for(state='detached')
        assert answered==[{'prompt_id':'turn-qa','option_index':0}]
        want=bool(os.environ.get('SCREENSHOTS') and size[0]==1280)
        if want:p.evaluate("window.setLanguage('ru')")
        q=ask('question-two',want)
        if want:p.screenshot(path=str(Path(os.environ['SCREENSHOTS'])/'question.png'))
        q.locator('textarea').fill('My answer')
        q.locator('button[type=submit]').click()
        q.wait_for(state='detached')
        assert answered[-1]=={'prompt_id':'turn-qa','text':'My answer'}
        assert not errors
        print(size,'question UI explicit choice, custom text, literal markup and resolved cleanup passed')
        ctx.close()
    browser.close()
