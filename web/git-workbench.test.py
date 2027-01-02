#!/usr/bin/env python3
"""Integrated Git inspector (actual workbench plus fixture status/diff endpoints)."""
import os,importlib.util
from pathlib import Path
from playwright.sync_api import sync_playwright
WEB=Path(__file__).parent
spec=importlib.util.spec_from_file_location('fixture',WEB/'mobile-chat.test.py')
f=importlib.util.module_from_spec(spec);spec.loader.exec_module(f)
with sync_playwright() as pw:
    browser=pw.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'),args=['--disable-gpu','--no-sandbox'],headless=True)
    ctx,p,errors,posts=f.start(browser,WEB,None,(1280,800),touch=False,desktop=True)
    p.add_style_tag(path=WEB/'git.css')
    file={'path':'src/main.rs','index':' ','worktree':'M','additions':4,'deletions':2,'diff_available':True,'untracked':False}
    status={'repository':True,'branch':'feature/fixture','dirty':True,'file_count':1,'additions':4,'deletions':2,'counts_complete':True,'files':[file]}
    requests=[]
    p.route('**/api/v1/desktop/git/status',lambda r:r.fulfill(json=status))
    def diff(r):
        requests.append(r.request.post_data_json)
        r.fulfill(json={'lines':[{'kind':'hunk','text':'@@ -1 +1 @@'},{'kind':'del','old':1,'text':'-old'},{'kind':'add','new':1,'text':'+<script>window.injected=1</script>'}],'offset':0,'next_offset':None,'total_lines':3})
    p.route('**/api/v1/desktop/git/diff',diff)
    p.locator('#details').click()
    p.locator('.inspector-git-open').click()
    dialog=p.locator('.git-review-dialog');dialog.wait_for()
    dialog.locator('.git-diff-line.add').wait_for()
    assert dialog.locator('.git-diff-line.add code').inner_text()=='+<script>window.injected=1</script>'
    assert p.evaluate('window.injected===undefined')
    assert len(requests)==1 and requests[0]['path']=='src/main.rs'
    assert requests[0]['scope']=='working'
    dialog.locator('.git-close').click()
    assert dialog.is_hidden() and not errors
    print('Integrated Git workbench read-only review and markup escaping PASS')
    ctx.close();browser.close()
