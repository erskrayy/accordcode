#!/usr/bin/env python3
"""Actual AccordCode HTTP server and Chromium provider-deletion QA.
ACCORDCODE_BIN=/path/to/accordcode CHROMIUM=/path/to/chromium python3 web/connection-delete.test.py
Synthetic metadata only; no real user accounts, provider network, or keyring.
"""
import json,os,subprocess,tempfile,urllib.error,urllib.parse,urllib.request
from pathlib import Path
from playwright.sync_api import sync_playwright
TOKEN='accord-provider-removal-qa-token-1234567890'
A='a'*32; B='b'*32; PLAN='c'*32
N=0
def check(ok,label):
    global N
    assert ok,label
    N+=1; print('ok',N,label,flush=True)
def write(path,text):
    path.parent.mkdir(parents=True,exist_ok=True,mode=0o700)
    path.write_text(text);path.chmod(0o600)
def request(origin,method,path,body=None,token=TOKEN):
    h={'Content-Type':'application/json'}
    if token:h['Authorization']='Bearer '+token
    req=urllib.request.Request(origin+'/api/v1'+path,data=None if body is None else json.dumps(body).encode(),headers=h,method=method)
    try:
        with urllib.request.urlopen(req,timeout=10) as res:return res.status,json.load(res)
    except urllib.error.HTTPError as e:return e.code,json.load(e)
def fixture(storage,root):
    a={'id':A,'name':'Fixture API Alpha','base_url':'https://alpha.invalid/v1','protocol':'open_ai_responses','auth':{'type':'api_key','data':'fixture-ref-alpha'},'model_ids':['alpha-model']}
    b={'id':B,'name':'Fixture API Beta','base_url':'https://beta.invalid/v1','protocol':'open_ai_chat_completions','auth':{'type':'api_key','data':'fixture-ref-beta'},'model_ids':['beta-model']}
    plan={'id':PLAN,'name':'Fixture ChatGPT','base_url':'https://api.openai.com/v1','protocol':'open_ai_responses','auth':{'type':'chat_gpt_plan','data':'siwc-out-fixture-plan'},'model_ids':[]}
    write(storage/'connections.json',json.dumps({'version':1,'connections':[a,b,plan],'selected_connection':A}))
    history=storage/'sessions/provider-history.jsonl'
    write(history,json.dumps({'type':'session_start','data':{'cwd':str(root),'connection_id':A,'model':'alpha-model','timestamp':1}})+'\n')
    return history,history.read_bytes(),a,b,plan
def delete_body(profile,**overrides):return dict({'confirm':True,'id':profile['id'],'name':profile['name'],'base_url':profile['base_url']},**overrides)
def open_settings(page):
    if page.locator('#settings-fallback').is_visible(): page.locator('#settings-fallback').click()
    elif page.locator('#settings-direct').count() and page.locator('#settings-direct').is_visible():page.locator('#settings-direct').click()
    else:
        page.locator('#profile').click()
        if page.locator('#account-menu').is_visible(): page.locator('#settings-open').click()
    page.locator('#settings-nav [data-page="connections"]').click()
def run(origin,browser,storage,root,fixture_data):
    history,unchanged,a,b,plan=fixture_data
    api=lambda method,path,body=None,token=TOKEN:request(origin,method,path,body,token)
    conn='/desktop/connections'; target=conn+'/'+A
    status,data=api('GET',conn);check(status==200 and len(data['connections'])==3,'real admin connection metadata')
    check('fixture-ref-alpha' not in json.dumps(data) and 'fixture-ref-beta' not in json.dumps(data),'secret references never returned')
    check(api('DELETE',target,delete_body(a),None)[0]==401,'no unauthenticated deletion')
    check(api('DELETE',target,delete_body(a,confirm=False))[0]==400,'explicit confirmation required')
    check(api('DELETE',target,delete_body(a,id=B))[0]==400,'exact URL and body IDs must match')
    check(api('DELETE',target,delete_body(a,name='Stale'))[0]==400,'stale name refused')
    check(api('DELETE',target,delete_body(a,base_url='https://wrong.invalid/v1'))[0]==400,'stale destination refused')
    check(api('DELETE',conn+'/'+PLAN,delete_body(plan))[0]==400,'registered ChatGPT identity retained after signout')
    status,pairing=api('POST','/devices/pairing',{});check(status==201,'pairing fixture created')
    status,device=api('POST','/devices/pair',{'name':'QA device','code':pairing['code']},None);check(status==201,'paired fixture created')
    status,_=api('POST','/devices/'+device['device_id']+'/approve',{'allow_files':True});check(status==200,'paired device approved')
    check(api('DELETE',target,delete_body(a),device['token'])[0]==403,'approved paired device cannot remove provider')
    check(api('GET',conn,token=device['token'])[0]==403,'destination metadata not available to paired device')
    _,models=api('GET','/models',token=device['token']);check(not any('base_url' in p for p in models['connections']),'paired model catalog omits destination')
    check(len(api('GET',conn)[1]['connections'])==3,'rejected operations did not mutate')
    page=browser.new_page(viewport={'width':1280,'height':800},locale='en-US');errors=[];page.on('pageerror',lambda e:errors.append(str(e)))
    page.goto(origin+'/#desktop=1&token='+TOKEN+'&workspace='+urllib.parse.quote(str(root)))
    page.wait_for_function("JSON.parse(document.querySelector('#model-select').value).connection_id==="+json.dumps(A))
    open_settings(page)
    trash=page.get_by_role('button',name='Delete connection: Fixture API Alpha',exact=True)
    trash.wait_for()
    check(trash.inner_text()=='' and trash.locator('svg').count()==1 and bool(trash.get_attribute('title')),'icon-only accessible trash button')
    check(page.get_by_role('button',name='Delete connection: Fixture ChatGPT',exact=True).count()==0,'no unsupported ChatGPT deletion button')
    if out:=os.environ.get('SCREENSHOTS'):
        Path(out).mkdir(parents=True,exist_ok=True);page.screenshot(path=str(Path(out)/'providers-trash.png'),animations='disabled')
    trash.click(); prompt=page.locator('.settings-confirm')
    prompt.wait_for(); text=prompt.inner_text()
    check(a['name'] in text and a['base_url'] in text and 'history' in text.lower(),'confirmation shows exact destination and history preservation')
    check(len(api('GET',conn)[1]['connections'])==3,'preview does not remove provider')
    prompt.get_by_role('button',name='Cancel',exact=True).click()
    check(len(api('GET',conn)[1]['connections'])==3,'cancel leaves provider unchanged')
    trash.click();prompt.wait_for()
    if out:=os.environ.get('SCREENSHOTS'):page.screenshot(path=str(Path(out)/'providers-delete-confirm.png'),animations='disabled')
    with page.expect_response(lambda r:r.request.method=='DELETE' and r.url.endswith('/connections/'+A)) as result:prompt.get_by_role('button',name='Confirm',exact=True).click()
    response=result.value;data=response.json()
    check(response.status==200 and data['deleted'] and data['id']==A and data['active_connection'] is None,'confirmed API profile removed; no default selected')
    page.get_by_role('button',name='Delete connection: Fixture API Beta',exact=True).wait_for()
    check(page.get_by_role('button',name='Delete connection: Fixture API Alpha',exact=True).count()==0,'catalog updated after delete')
    status,list_=api('GET',conn)
    check(status==200 and set(p['id'] for p in list_['connections'])=={B,PLAN} and list_['active_connection'] is None,'unrelated API and ChatGPT remain intact')
    check(data['cleanup_pending']==list_['cleanup_pending'],'cleanup state accurately reported')
    if data['cleanup_pending']:check('cleanup is pending' in page.locator('#settings-body').inner_text(),'pending secure-store cleanup visible')
    check(history.read_bytes()==unchanged and api('GET','/sessions/provider-history')[0]==200,'existing history remains byte-identical and accessible')
    page.locator('#settings-close').click()
    check(page.locator('#model-select').input_value()=='','deleted account did not silently switch to another model')
    page.reload();page.wait_for_function("document.querySelector('#model-select').options.length>1")
    check(page.locator('#model-select').input_value()=='','fresh UI cannot silently select another account either')
    check(api('POST','/sessions',{})[0]!=201,'backend refuses fallback when no active provider')
    check(not errors,'no unhandled UI errors')
    page.close()
if __name__=='__main__':
    with tempfile.TemporaryDirectory(prefix='accord-delete-qa-') as work:
        home,root,storage=(Path(work)/name for name in ('home','project','storage'))
        for p in (home,root,storage):p.mkdir(mode=0o700)
        fixture_data=fixture(storage,root)
        env=dict(os.environ,HOME=str(home),XDG_CONFIG_HOME=str(home/'.config'),XDG_DATA_HOME=str(home/'.local/share'),DBUS_SESSION_BUS_ADDRESS='unix:path='+str(home/'no-keyring.sock'))
        server=subprocess.Popen([os.environ['ACCORDCODE_BIN'],'serve','--storage',str(storage),'--cwd',str(root),'--port','0','--token',TOKEN,'--sandbox','workspace-write'],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        try:
            origin=None
            for line in server.stdout:
                if line.startswith('ACCORDCODE_SERVER_URL='):origin=line.strip().split('=',1)[1];break
            assert origin,'server did not print local URL: '+server.stderr.read()
            with sync_playwright() as pw:
                browser=pw.chromium.launch(headless=True,executable_path=os.environ.get('CHROMIUM'),args=['--disable-gpu'])
                try:run(origin,browser,storage,root,fixture_data)
                finally:browser.close()
        finally:
            server.terminate()
            try:server.wait(timeout=5)
            except subprocess.TimeoutExpired:server.kill();server.wait()
    print(f'{N} provider-deletion checks passed')
