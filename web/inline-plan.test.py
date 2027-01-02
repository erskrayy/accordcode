#!/usr/bin/env python3
"""Live SSE and saved-transcript acceptance test of the actual web UI.
CHROMIUM=/path/to/chrome-headless-shell python3 web/inline-plan.test.py
Optional ACCORDCODE_BIN tests the real embedded server's persisted transcript.
"""
import json,os,subprocess,tempfile,urllib.parse,urllib.request
from pathlib import Path
from playwright.sync_api import sync_playwright
WEB=Path(os.environ.get('ACCORDCODE_WEB',Path(__file__).resolve().parent))
OVERRIDE=Path(os.environ['ACCORDCODE_WEB_OVERRIDE']) if 'ACCORDCODE_WEB_OVERRIDE' in os.environ else WEB
ORIGIN='http://accordcode.test'; W='/fixture';SID='fixture';PROMPT='plan-prompt'
PREFS={'theme':'dark','language':'en','send_enter':True,'show_environment':False,'default_mode':'write','transcript':'normal'}
META={'id':SID,'cwd':W,'model':'fixture','connection_id':'c','first_message':'Plan fixture'}
N=0
def check(ok,label):
    global N
    assert ok,label
    N+=1;print('ok',N,label,flush=True)
def todos(*rows):return {'todos':[{'content':text,'status':status} for text,status in rows]}
def output(payload):
    return 'Todo list updated:\n'+'\n'.join('[%s%s] %s'%({'pending':' ','in_progress':'~','completed':'x'}[item['status']],item['status'],item['content'].strip()) for item in payload['todos']) if payload['todos'] else 'Todo list cleared.'
P1=todos(('Inspect sources','pending'),('Patch code','in_progress'),('Run tests','pending'),('Run tests','pending'))
P2=todos(('Run tests','completed'),('Inspect sources','completed'),('Patch code','in_progress'),('Run tests','pending'),('<img src=x onerror=alert(1)>\nReview literal text','pending'))
P3=todos(('Run tests','completed'),('Inspect sources','completed'),('Patch code','completed'),('Run tests','completed'))
BAD=todos(('Do not replace plan','pending'))
EMPTY=todos()
def assets(name):
    variant=OVERRIDE/name
    return (variant if variant.exists() else WEB/name).read_text()
def saved_pair(turn,ident,payload,error=False,name='todo_write',result=None):
    return [{'role':'assistant','turn':turn,'content':'','tool_calls':[{'id':ident,'name':name,'input':payload}]},
            {'role':'tool','turn':turn,'id':ident,'name':name,'content':result if result is not None else output(payload),'is_error':error}]
def mock_page(browser,width,height):
    ctx=browser.new_context(viewport={'width':width,'height':height},reduced_motion='reduce',service_workers='block')
    p=ctx.new_page();p.set_default_timeout(6000);errors=[];p.on('pageerror',lambda e: errors.append(str(e)))
    data={'messages':[{'role':'user','content':'Previous fixture','turn':0}]}
    def route(r):
        path=urllib.parse.urlsplit(r.request.url).path
        if not r.request.url.startswith(ORIGIN+'/'):errors.append('external '+r.request.url);return r.abort()
        if path=='/app.js':return r.fulfill(content_type='application/javascript',body='\n;'.join(assets(n) for n in ('language.js','settings.js','git.js','question.js','app.js')))
        if path in ('/','/index.html','/styles.css','/language.js','/settings.js'):return r.fulfill(body=assets('index.html' if path=='/' else path[1:]),content_type='text/css' if path.endswith('.css') else 'application/javascript' if path.endswith('.js') else 'text/html')
        values={'/devices/me':{'role':'admin'},'/desktop/preferences':{'username':'QA','preferences':PREFS},'/desktop/workspace':{'workspace':W,'full_access':False,'git':{'branch':'main'}},'/models':{'connections':[{'id':'c','name':'Fixture','active':True,'model_ids':['fixture']}]},'/sessions':{'sessions':[META]},'/sessions/fixture':{'id':SID,'session':META,'model':'fixture','connection_id':'c','cwd':W,'messages':data['messages']},'/sessions/fixture/messages':{'prompt_id':PROMPT}}
        key=path.removeprefix('/api/v1')
        if key not in values:errors.append('unexpected '+path);return r.fulfill(status=404,body='{}')
        r.fulfill(json=values[key])
    p.route('**/*',route)
    p.add_init_script("""(()=>{const orig=window.fetch;window.fetch=function(url,options){
       if(typeof url==='string'&&url.startsWith('/api/v1/sessions/fixture/events?')){
         let n=0;return Promise.resolve(new Response(new ReadableStream({start(c){window.fixtureEvent=(type,body={})=>c.enqueue(new TextEncoder().encode('id: '+(++n)+'\\nevent: '+type+'\\ndata: '+JSON.stringify({type,prompt_id:'plan-prompt',...body})+'\\n\\n'));window.fixtureClose=()=>c.close();}}),{headers:{'Content-Type':'text/event-stream'}}));
       }return orig.call(this,url,options);
    }})()""")
    p.goto(ORIGIN+'/#token=local-fixture&desktop=1')
    p.wait_for_selector('#app-shell.active-chat')
    return ctx,p,errors,data

def live(browser):
    ctx,p,errors,data=mock_page(browser,1280,800)
    emit=lambda typ,body: p.evaluate('([t,b])=>fixtureEvent(t,b)',[typ,body])
    p.locator('#prompt-input').fill('Implement task');p.locator('#send-btn').click();p.wait_for_function("typeof fixtureEvent === 'function'")
    def begin(i,ident,payload,name='todo_write'):
        emit('message_complete',{'response_index':i,'text':'','tool_calls':[{'id':ident,'name':name,'input':payload}]})
        emit('tool_start',{'response_index':i,'id':ident,'name':name,'input':payload})
    def end(i,ident,payload,name='todo_write',error=False,result=None):
        emit('tool_result',{'response_index':i,'id':ident,'name':name,'output':result if result is not None else output(payload),'is_error':error})
    begin(0,'first',P1)
    p.locator('[data-tool-id="first"]').wait_for(state='attached')
    check(p.locator('.turn-plan').count()==0,'no inferred checklist before confirmed tool result')
    end(0,'first',P1)
    plan=p.locator('.turn-plan');plan.wait_for()
    check(plan.locator('.turn-plan-list li').count()==4,'four real todos rendered')
    check(plan.locator('li').evaluate_all('rows=>rows.map(r=>r.dataset.status)')==['pending','in_progress','pending','pending'],'exact pending/running/completed state semantics')
    check(p.locator('[data-tool-id="first"]').count()==0,'successful plan hides generic tool JSON card')
    check(plan.locator('[role=img]').all_text_contents()==['','','',''],'icons only; accessible statuses')
    check(plan.locator('[role=img]').evaluate_all('rows=>rows.map(r=>r.getAttribute("aria-label"))')==['Pending','In progress','Pending','Pending'],'accessible icon labels')
    plan.locator('.turn-plan-item').filter(has_text='Inspect sources').evaluate('e=>e.dataset.fixtureMarker="kept"')
    begin(1,'other',{'path':'src/main.rs'},'read_file');end(1,'other',{},'read_file',result='actual read')
    begin(2,'second',P2);end(2,'second',P2)
    plan.locator('.turn-plan-task').filter(has_text='Review literal text').wait_for()
    check(plan.count()==1,'one plan card per turn across updates')
    check(plan.locator('li').evaluate_all('rows=>rows.map(r=>r.dataset.status)')==['completed','completed','in_progress','pending','pending'],'replace updates and duplicate rows preserve exact order/status')
    check(plan.locator('.turn-plan-item').filter(has_text='Inspect sources').get_attribute('data-fixture-marker')=='kept','same task row survives status and ordering change')
    check(plan.locator('img').count()==0 and '<img src=x' in plan.inner_text(),'malicious looking markup rendered literally')
    check(p.locator('[data-tool-id="other"]').count()==1,'non-plan tool survives unchanged')
    end(0,'first',P1)
    p.wait_for_timeout(100)
    check(plan.locator('li').count()==5 and plan.locator('.turn-plan-count').inner_text()=='2 of 5 completed','old replay does not regress checklist')
    begin(3,'bad',BAD);end(3,'bad',BAD,error=True,result='Invalid todo status')
    p.locator('[data-tool-id="bad"][data-status="error"]').wait_for(state='attached')
    check(plan.locator('li').count()==5 and p.locator('[data-tool-id="bad"]').count()==1,'failed update stays honest and cannot overwrite plan')
    begin(4,'unmatched',BAD);end(4,'unmatched',BAD,result='Unrecognized legacy output')
    p.locator('[data-tool-id="unmatched"][data-status="done"]').wait_for(state='attached')
    check(plan.locator('li').count()==5,'mismatched success is not inferred as plan')
    if out:=os.environ.get('SCREENSHOTS'):
        Path(out).mkdir(parents=True,exist_ok=True);p.screenshot(path=str(Path(out)/'inline-plan-live.png'),animations='disabled')
    p.set_viewport_size({'width':393,'height':800})
    check(p.evaluate('document.documentElement.scrollWidth<=innerWidth') and plan.bounding_box()['width']<=393,'compact viewport no horizontal overflow')
    p.set_viewport_size({'width':1280,'height':800})
    begin(5,'last',P3);end(5,'last',P3)
    p.wait_for_function("document.querySelector('.turn-plan-count')?.textContent==='4 of 4 completed'")
    emit('message_complete',{'response_index':6,'text':'Final answer','tool_calls':[]});emit('finished',{'ok':True,'interrupted':False});p.evaluate('fixtureClose()')
    p.wait_for_function("document.querySelector('.turn-answer .content')?.textContent.trim()==='Final answer'")
    check(plan.locator('li[data-status=completed]').count()==4,'user sees all four confirmed completions')
    # The next opened session is reconstructed from the API transcript, not DOM.
    data['messages']=[{'role':'user','turn':1,'content':'Implement task'}]+saved_pair(1,'first',P1)+saved_pair(1,'other',{'path':'src/main.rs'},name='read_file',result='actual read')+saved_pair(1,'second',P2)+saved_pair(1,'bad',BAD,True,result='Invalid todo status')+saved_pair(1,'unmatched',BAD,result='Unrecognized legacy output')+saved_pair(1,'last',P3)+[{'role':'assistant','turn':1,'content':'Final answer','tool_calls':[]},{'role':'user','turn':2,'content':'Clear plan'}]+saved_pair(2,'new',P1)+saved_pair(2,'clear',EMPTY)
    p.reload();p.locator('.turn-plan').nth(1).wait_for()
    check(p.locator('.turn-plan').count()==2,'reopen rebuilds one confirmed plan per turn')
    check(p.locator('.turn-plan').first.locator('li[data-status=completed]').count()==4,'saved transcript reconstructs final state')
    cleared=p.locator('.turn-plan').nth(1)
    check(cleared.locator('li').count()==0 and cleared.locator('.turn-plan-empty').inner_text()=='Plan cleared','confirmed clear replaces only current turn list')
    check(p.locator('[data-tool-id="first"],[data-tool-id="second"],[data-tool-id="last"],[data-tool-id="clear"]').count()==0,'no successful JSON clutter on reopen')
    check(p.locator('[data-tool-id="bad"][data-status="error"]').count()==1,'error stays visible in replay')
    check(not errors,errors);ctx.close()

def actual_replay(browser,binary):
    with tempfile.TemporaryDirectory(prefix='accord-plan-') as tmp:
        home,root,storage=(Path(tmp)/name for name in ('home','project','storage'))
        for p in (home,root,storage):p.mkdir(mode=0o700)
        sessiondir=storage/'sessions';sessiondir.mkdir(mode=0o700)
        profile={'id':'c','name':'Fixture','base_url':'https://provider.invalid/v1','protocol':'open_ai_responses','auth':{'type':'api_key','data':'fixture-ref'},'model_ids':['fixture']}
        p=storage/'connections.json';p.write_text(json.dumps({'version':1,'connections':[profile],'selected_connection':'c'}));p.chmod(0o600)
        def event(typ,**body):return {'type':typ,'data':body}
        events=[event('session_start',cwd=str(root),connection_id='c',model='fixture',timestamp=1),event('user_message',turn=1,text='Implement task',timestamp=2)]
        for ident,payload,error in [('first',P1,False),('second',P2,False),('bad',BAD,True),('last',P3,False)]:
            events += [event('assistant_message',turn=1,message={'role':'assistant','content':[{'type':'tool_use','id':ident,'name':'todo_write','input':payload}]},reasoning=None,interrupted=False),event('tool_call',turn=1,id=ident,name='todo_write',input=payload),event('tool_result',turn=1,id=ident,name='todo_write',output='Invalid todo status' if error else output(payload),is_error=error,diff=None)]
            if not error:events.append(event('todo',turn=1,todos=payload['todos']))
        events.append(event('assistant_message',turn=1,message={'role':'assistant','content':[{'type':'text','text':'Final answer'}]},reasoning=None,interrupted=False))
        log=sessiondir/'fixture.jsonl';log.write_text('\n'.join(json.dumps(e) for e in events)+'\n');log.chmod(0o600)
        token='accord-plan-fixture-token-1234567890'
        env=dict(os.environ,HOME=str(home),XDG_CONFIG_HOME=str(home/'.config'),XDG_DATA_HOME=str(home/'.local/share'),DBUS_SESSION_BUS_ADDRESS='unix:path='+str(home/'no-keyring.sock'))
        proc=subprocess.Popen([binary,'serve','--storage',str(storage),'--cwd',str(root),'--port','0','--token',token],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        try:
            origin=None
            for line in proc.stdout:
                if line.startswith('ACCORDCODE_SERVER_URL='):origin=line.strip().split('=',1)[1];break
            assert origin,'server startup failed'
            request=urllib.request.Request(origin+'/api/v1/sessions/fixture',headers={'Authorization':'Bearer '+token})
            with urllib.request.urlopen(request,timeout=10) as res:detail=json.load(res)
            check(detail['todos']==P3['todos'],'real server replays persisted typed Todo state')
            check(len([m for m in detail['messages'] if m.get('name')=='todo_write' and not m.get('is_error')])==3,'real transcript has genuine successful todo outputs')
            p=browser.new_page(viewport={'width':1280,'height':800});errors=[];p.on('pageerror',lambda e:errors.append(str(e)))
            p.goto(origin+'/#desktop=1&token='+token+'&workspace='+urllib.parse.quote(str(root))+'&resume=fixture')
            p.locator('.turn-plan').wait_for();check(p.locator('.turn-plan').count()==1 and p.locator('.turn-plan-item[data-status=completed]').count()==4,'actual embedded server/UI restores the verified plan')
            check(p.locator('[data-tool-id="bad"][data-status="error"]').count()==1,'actual replay preserves failed write')
            check(not errors,errors);p.close()
        finally:
            proc.terminate()
            try:proc.wait(timeout=5)
            except subprocess.TimeoutExpired:proc.kill();proc.wait()
if __name__=='__main__':
    with sync_playwright() as pw:
        browser=pw.chromium.launch(headless=True,executable_path=os.environ.get('CHROMIUM'),args=['--disable-gpu'])
        try:
            live(browser)
            if binary:=os.environ.get('ACCORDCODE_BIN'):actual_replay(browser,binary)
        finally:browser.close()
    print(f'{N} inline-plan checks passed')
