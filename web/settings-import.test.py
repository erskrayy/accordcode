#!/usr/bin/env python3
"""Synthetic import fixture using the real embedded server and Chromium.
ACCORDCODE_BIN=/path/to/accordcode CHROMIUM=/path/to/chromium python3 web/settings-import.test.py
"""
import json, os, subprocess, tempfile, urllib.request, urllib.error
from pathlib import Path
from playwright.sync_api import sync_playwright
TOKEN='accord-import-fixture-dummy-token-012345'
N=0
def check(ok,label):
    global N
    assert ok,label
    N+=1; print('ok',N,label,flush=True)
def write(root,name,text):
    p=root/name; p.parent.mkdir(parents=True,exist_ok=True,mode=0o700)
    p.write_text(json.dumps(text) if isinstance(text,dict) else text); p.chmod(0o600); return p
def fixture(home,root,storage):
    codex=write(home,'.codex/config.toml','''model="gpt-fixture-alt"
model_reasoning_effort="high"
model_context_window=160000
approval_policy="never"
sandbox_mode="danger-full-access"
[model_providers.custom]
base_url="https://hidden-fixture.invalid"
api_key="PRIVATE_FIXTURE_SECRET"
[mcp_servers.hidden]
command="SHOULD_NEVER_EXECUTE"
''')
    rules=write(home,'.codex/AGENTS.md','# Reviewed rules\nRun the test suite.\nUse <b>literal text</b> before submitting.\n')
    write(home,'.accordcode/AGENTS.md','# Existing local rules\n')
    write(home,'.claude/settings.json',{'model':'unknown-model','effortLevel':'medium','permissions':{'defaultMode':'bypassPermissions'},'env':{'API_KEY':'PRIVATE_FIXTURE_SECRET'},'hooks':{'command':'SHOULD_NEVER_EXECUTE'}})
    write(home,'.claude/CLAUDE.md','API_KEY=sk-secret123456789012345\n')
    write(home,'.gemini/antigravity-cli/settings.json',{'model':'unknown-model','colorScheme':'light','verbosity':'high','agentMode':'auto','toolPermission':'always-proceed','customModelsConfig':{'apiKey':'PRIVATE_FIXTURE_SECRET'}})
    write(root,'.claude/settings.json',{'effortLevel':'low'})
    write(root,'.claude/settings.local.json',{'effortLevel':'medium'})
    write(root,'.accordcode/config.local.json',{'deny_tools':['bash']})
    write(storage,'connections.json',{'version':1,'selected_connection':'fixture','connections':[{'id':'fixture','name':'Fixture API','base_url':'https://provider.invalid/v1','protocol':'open_ai_responses','auth':{'type':'api_key','data':'fixture-reference'},'model_ids':['gpt-fixture-base','gpt-fixture-alt']}]})
    return {p:p.read_bytes() for p in (codex,rules,home/'.claude/settings.json',home/'.gemini/antigravity-cli/settings.json')}
def run(origin,browser,home,root,storage,unchanged):
    def request(path,body,token=TOKEN):
        h={'Content-Type':'application/json'}
        if token:h['Authorization']='Bearer '+token
        req=urllib.request.Request(origin+'/api/v1/desktop/'+path,data=json.dumps(body).encode(),headers=h)
        try:
            with urllib.request.urlopen(req,timeout=10) as res:return res.status,json.load(res)
        except urllib.error.HTTPError as e:return e.code,json.load(e)
    def preview(source='codex',scope='user',rules=False):
        q={'source':source,'scope':scope,'include_instructions':rules}
        status,p=request('settings-import/preview',q)
        check(status==200,'authenticated preview '+source+' '+scope)
        return q,p,{i['id']:i for i in p['items']}
    q,p,items=preview()
    check(set(items)=={'model','reasoning_effort','context_window'},'allowlisted scalar settings only')
    check('PRIVATE_FIXTURE_SECRET' not in json.dumps(p) and 'hidden-fixture.invalid' not in json.dumps(p) and 'SHOULD_NEVER_EXECUTE' not in json.dumps(p),'no secret/provider/command leakage')
    check(request('settings-import/preview',q,'')[0]==401,'unauthenticated import rejected')
    check(request('settings-import/apply',dict(q,revision=p['revision'],selected=['context_window'],confirm=False))[0]==400,'explicit confirmation required')
    f=home/'.codex/config.toml'; old=f.read_text();f.write_text(old.replace('160000','180000'))
    check(request('settings-import/apply',dict(q,revision=p['revision'],selected=['context_window'],confirm=True))[0]==400,'stale preview rejected')
    f.write_text(old)
    _,p,items=preview('claude',rules=True)
    check(items['model']['available']==False and items['default_mode']['available']==False,'unknown model and bypass mode rejected')
    check(any(i['id'].startswith('instruction_') and not i['available'] and i['value'] is None for i in p['items']),'credential-like instruction blocked')
    _,_,items=preview('claude','workspace')
    check(items['reasoning_effort']['value']=='medium' and items['reasoning_effort']['available']==False,'local precedence and no automatic trust')
    page=browser.new_page(viewport={'width':1280,'height':800},locale='en-US'); errors=[];page.on('pageerror',lambda e:errors.append(str(e)))
    page.goto(origin+'/#desktop=1&token='+TOKEN)
    page.wait_for_timeout(800)
    if page.locator('#settings-fallback').is_visible():page.locator('#settings-fallback').click()
    elif page.locator('#settings-direct').count() and page.locator('#settings-direct').is_visible():page.locator('#settings-direct').click()
    else:
        page.locator('#profile').click()
        if page.locator('#account-menu').is_visible(): page.locator('#settings-open').click()
    page.locator('#settings-nav [data-page="import"]').click()
    page.get_by_role('button',name='Preview import').click()
    page.get_by_role('button',name='Apply selected').wait_for()
    check(page.get_by_role('button',name='Apply selected').is_disabled(),'nothing selected by default')
    if out:=os.environ.get('SCREENSHOTS'):
        Path(out).mkdir(parents=True,exist_ok=True)
        page.locator('#settings-body').evaluate('e=>e.scrollTop=0')
        page.screenshot(path=str(Path(out)/'settings-import-top.png'),animations='disabled')
    page.get_by_role('checkbox',name='Include standalone instructions for review').check()
    page.get_by_role('button',name='Preview import').click()
    for name in ['Default model · ~/.codex/config.toml','Reasoning effort · ~/.codex/config.toml','Context limit · ~/.codex/config.toml','Instructions (review required) · ~/.codex/AGENTS.md']:
        page.get_by_role('checkbox',name=name,exact=True).check()
    check(page.locator('#settings-body pre').filter(has_text='<b>literal text</b>').count()==1,'instruction literal markup')
    check(page.locator('#settings-body pre b').count()==0,'no HTML injection')
    if out:=os.environ.get('SCREENSHOTS'):
        Path(out).mkdir(parents=True,exist_ok=True);page.screenshot(path=str(Path(out)/'settings-import.png'),animations='disabled')
    page.get_by_role('button',name='Apply selected').click();page.get_by_role('button',name='Confirm',exact=True).wait_for()
    check(not (storage/'config.json').exists() or json.loads((storage/'config.json').read_text()).get('context_window')!=160000,'second confirmation precedes persistence')
    with page.expect_response(lambda r:'/settings-import/apply' in r.url) as reply:page.get_by_role('button',name='Confirm',exact=True).click()
    result=reply.value.json()
    check(set(result['applied'])=={'model','reasoning_effort','context_window','instruction_1'} and not result['failed'],'exact UI selection applied')
    cfg=json.loads((storage/'config.json').read_text());check(cfg['reasoning_effort']=='high' and cfg['context_window']==160000,'global defaults persist')
    connection=json.loads((storage/'connections.json').read_text())['connections'][0]
    check(connection['model_ids'][0]=='gpt-fixture-alt' and connection['auth']['data']=='fixture-reference','model reorder preserves reference')
    check('Existing local rules' in (home/'.accordcode/AGENTS.md').read_text() and 'Reviewed rules' in (home/'.accordcode/AGENTS.md').read_text(),'append preserves existing rules')
    q,p,items=preview('antigravity');check(items['default_mode']['available']==False,'Antigravity auto mode rejected')
    status,result=request('settings-import/apply',dict(q,revision=p['revision'],selected=['theme','transcript'],confirm=True));check(status==200 and set(result['applied'])=={'theme','transcript'},'theme and transcript map')
    status,_=request('workspace',{'trust':True});check(status==200,'independent workspace trust')
    q,p,items=preview('claude','workspace');status,result=request('settings-import/apply',dict(q,revision=p['revision'],selected=['reasoning_effort'],confirm=True));check(status==200 and result['applied']==['reasoning_effort'],'project reasoning applied')
    pc=json.loads((root/'.accordcode/config.local.json').read_text());check(pc['deny_tools']==['bash'] and pc['reasoning_effort']=='medium','existing project tool denial preserved')
    check(json.loads((storage/'config.json').read_text())['reasoning_effort']=='high','project defaults do not replace global')
    check(all(p.read_bytes()==old for p,old in unchanged.items()),'source files unchanged')
    check(not errors,'no unhandled UI errors');page.close()
if __name__=='__main__':
    with tempfile.TemporaryDirectory(prefix='accord-import-') as work:
        home,root,storage=(Path(work)/name for name in ('home','project','storage'))
        for p in (home,root,storage):p.mkdir(mode=0o700)
        unchanged=fixture(home,root,storage)
        env=dict(os.environ,HOME=str(home),XDG_CONFIG_HOME=str(home/'.config'),XDG_DATA_HOME=str(home/'.local/share'))
        server=subprocess.Popen([os.environ['ACCORDCODE_BIN'],'serve','--storage',str(storage),'--cwd',str(root),'--port','0','--token',TOKEN],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        try:
            origin=None
            for line in server.stdout:
                if line.startswith('ACCORDCODE_SERVER_URL='):origin=line.strip().split('=',1)[1];break
            assert origin,'server did not print local URL'
            with sync_playwright() as pw:
                browser=pw.chromium.launch(headless=True,executable_path=os.environ.get('CHROMIUM'),args=['--disable-gpu'])
                try:run(origin,browser,home,root,storage,unchanged)
                finally:browser.close()
        finally:
            server.terminate()
            try:server.wait(timeout=5)
            except subprocess.TimeoutExpired:server.kill();server.wait()
    print(f'{N} settings-import checks passed')
