#!/usr/bin/env python3
"""Real desktop server + real model tool loop acceptance, isolated fixture.
Requires Linux bubblewrap >= 0.12 (temporary /usr/bin overlay), Python3.
Usage: python3 qa/ask-user-loopback.py /absolute/path/to/accordcode
No external provider, no real keyring; only loopback model and dummy credential.
"""
import json
import os
import pathlib
import queue
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

binary = str(pathlib.Path(sys.argv[1]).resolve())
assert pathlib.Path(binary).is_file()
TOKEN = 'question-test-owner-token-1234567890'
KEY = 'dummy-question-fixture-key'
provider_replies = queue.Queue()
provider_requests = queue.Queue()

class Provider(BaseHTTPRequestHandler):
    def log_message(self, *_): pass
    def do_POST(self):
        try:
            request = json.loads(self.rfile.read(int(self.headers['content-length'])))
            assert self.path.endswith('/chat/completions'), self.path
            assert self.headers.get('authorization') == 'Bearer ' + KEY
            provider_requests.put(request)
            delta = provider_replies.get(timeout=15)
            finish = 'tool_calls' if 'tool_calls' in delta else 'stop'
            event = {'choices':[{'index':0,'delta':delta,'finish_reason':finish}]}
            self.send_response(200)
            self.send_header('Content-Type','text/event-stream')
            self.send_header('Connection','close')
            self.end_headers()
            self.wfile.write(('data: '+json.dumps(event,ensure_ascii=False)+'\n\ndata: [DONE]\n\n').encode())
        except Exception as e:
            provider_requests.put(e)
            self.send_error(500)

def call(index, name, args):
    return {'id':f'call-{name}-{index}','index':index,'type':'function','function':{'name':name,'arguments':json.dumps(args,ensure_ascii=False)}}
question = {'question':'Выбери вариант <img src=x onerror=alert(1)>',
            'options':[{'label':'Первый','description':'Тестовый выбор'},{'label':'Второй'}]}
def ask_only(): return {'tool_calls':[call(0,'ask_user',question)]}
def tools(req):
    return [t['function']['name'] for t in req.get('tools',[])]
def received():
    value=provider_requests.get(timeout=15)
    if isinstance(value,Exception): raise value
    return value

with tempfile.TemporaryDirectory(prefix='accord-question-') as td:
    root=pathlib.Path(td)
    os.chmod(root,0o700)
    work=root/'work';work.mkdir()
    storage=root/'storage'
    helper=root/'secret-tool'
    helper.write_text('#!/bin/sh\ncase "$1" in\nlookup) printf %s '+KEY+';;\nstore) cat >/dev/null;;\nclear) :;;\n*) exit 2;;\nesac\n')
    helper.chmod(0o700)
    provider=ThreadingHTTPServer(('127.0.0.1',0),Provider)
    threading.Thread(target=provider.serve_forever,daemon=True).start()
    env={**os.environ,'HOME':str(root),'ACCORDCODE_QUESTION_TIMEOUT_SECS':'8','NO_PROXY':'127.0.0.1,localhost','no_proxy':'127.0.0.1,localhost'}
    cmd=['bwrap','--ro-bind','/','/','--dev','/dev','--proc','/proc','--bind',td,td]
    if not pathlib.Path('/usr/bin/secret-tool').exists():
        cmd+=['--overlay-src','/usr/bin','--tmp-overlay','/usr/bin']
    cmd+=['--ro-bind',str(helper),'/usr/bin/secret-tool','--',binary,'serve','--storage',str(storage),'--cwd',str(work),'--port','0','--token',TOKEN]
    # Avoid reading or using the real host keyring; only dummy helper mounted
    # inside this process namespace. Standard output contains server URL only.
    err=(root/'server.stderr').open('w+')
    proc=subprocess.Popen(cmd,stdout=subprocess.PIPE,stderr=err,text=True,env=env)
    try:
        ring=queue.Queue()
        def lines():
            for line in proc.stdout:
                if line.startswith('ACCORDCODE_SERVER_URL='):
                    ring.put(line.strip().split('=',1)[1])
        threading.Thread(target=lines,daemon=True).start()
        try: base=ring.get(timeout=20)
        except queue.Empty:
            err.seek(0)
            raise AssertionError('server did not start: '+err.read())
        url=base+'/api/v1'
        def api(method,path,body=None,token=TOKEN,want=200):
            data=None if body is None else json.dumps(body,ensure_ascii=False).encode()
            headers={'content-type':'application/json'}
            if token: headers['authorization']='Bearer '+token
            req=urllib.request.Request(url+path,data=data,headers=headers,method=method)
            try:
                with urllib.request.urlopen(req,timeout=10) as response:
                    code=response.status; raw=response.read()
            except urllib.error.HTTPError as error:
                code=error.code;raw=error.read()
            if code!=want: raise AssertionError((method,path,want,code,raw.decode(errors='replace')[:600]))
            return json.loads(raw) if raw else {}
        def new_session():
            return api('POST','/sessions',{},want=201)['id']
        def start(sid, text, capability=True):
            body={'text':text,'mode':'auto','question_ui':capability}
            return api('POST',f'/sessions/{sid}/messages',body,want=202)['prompt_id']
        def wait_question(sid,prompt):
            until=time.monotonic()+15
            while time.monotonic()<until:
                detail=api('GET',f'/sessions/{sid}')
                running=detail.get('running') or {}
                pending=running.get('pending_question')
                if pending:
                    assert running['prompt_id']==prompt
                    assert pending['session_id']==sid
                    return pending
                time.sleep(.025)
            raise AssertionError('question did not arrive')
        def wait_done(sid):
            until=time.monotonic()+15
            while time.monotonic()<until:
                detail=api('GET',f'/sessions/{sid}')
                if not detail.get('running'):return detail
                time.sleep(.025)
            raise AssertionError('prompt did not finish')
        def replay(sid,request_id,event_name):
            req=urllib.request.Request(url+f'/sessions/{sid}/events',headers={'authorization':'Bearer '+TOKEN})
            with urllib.request.urlopen(req,timeout=4) as response:
                for raw in response:
                    line=raw.decode()
                    if not line.startswith('data: '):continue
                    value=json.loads(line[6:])
                    if value.get('request_id')==request_id and value.get('type')==event_name:return value
            raise AssertionError('SSE event missing')

        api('POST','/desktop/connections',{'name':'Fixture','base_url':f'http://127.0.0.1:{provider.server_port}/v1','protocol':'open_ai_chat_completions','model_ids':['fixture-model'],'api_key':KEY},want=201)
        session=new_session()
        other=new_session()
        # Pair a device only to prove it cannot answer, even with access consent.
        pairing=api('POST','/devices/pairing',{},want=201)
        paired=api('POST','/devices/pair',{'name':'fixture device','code':pairing['code']},token=None,want=201)
        api('POST',f'/devices/{paired["device_id"]}/approve',{'allow_files':True})

        provider_replies.put({'tool_calls':[call(0,'write_file',{'path':'must-not-write.txt','content':'no'}),call(1,'ask_user',question)]})
        prompt=start(session,'Please clarify one decision')
        initial=received()
        assert 'ask_user' in tools(initial), tools(initial)
        pending=wait_question(session,prompt)
        rid=pending['request_id']
        assert pending['question']==question['question']
        assert replay(session,rid,'question_request')['options'][1]['label']=='Второй'
        assert provider_requests.empty(), 'model resumed without answer'
        assert not (work/'must-not-write.txt').exists(), 'mixed batch wrote a file'
        endpoint=f'/sessions/{session}/questions/{rid}'
        wrong_answer={'prompt_id':prompt,'option_index':1}
        api('POST',endpoint,wrong_answer,token=None,want=401)
        api('POST',endpoint,wrong_answer,token=paired['token'],want=403)
        assert not (api('GET',f'/sessions/{session}',token=paired['token']).get('running') or {}).get('pending_question')
        api('POST',f'/sessions/{other}/questions/{rid}',wrong_answer,want=404)
        api('POST',endpoint,{'prompt_id':'wrong','option_index':1},want=404)
        api('POST',endpoint,{'prompt_id':prompt,'option_index':5},want=400)
        api('POST',endpoint,{'prompt_id':prompt,'option_index':0,'text':'both'},want=400)
        api('POST',f'/sessions/{session}/permissions/{rid}',{'decision':'allow'},want=404)
        assert wait_question(session,prompt)['request_id']==rid
        provider_replies.put({'content':'Choice confirmed'})
        api('POST',endpoint,wrong_answer)
        follow=received()
        serialized=json.dumps(follow['messages'],ensure_ascii=False)
        assert 'Второй' in serialized and 'authorization' in serialized and 'must be called alone' in serialized
        assert replay(session,rid,'question_resolved')['status']=='answered'
        wait_done(session)
        assert not (work/'must-not-write.txt').exists()
        api('POST',endpoint,wrong_answer,want=404)
        print('PASS choice, exact run/session, auth, invalid/duplicate answers, no mixed-batch effects, SSE')

        provider_replies.put(ask_only())
        prompt=start(session,'Custom answer')
        received();pending=wait_question(session,prompt);rid=pending['request_id']
        provider_replies.put({'content':'Custom confirmed'})
        api('POST',f'/sessions/{session}/questions/{rid}',{'prompt_id':prompt,'text':'Свой ответ'})
        follow=received()
        assert 'Свой ответ' in json.dumps(follow['messages'],ensure_ascii=False)
        wait_done(session)
        print('PASS explicit free text answer reaches next real agent turn')

        provider_replies.put(ask_only())
        prompt=start(session,'Cancel')
        received();pending=wait_question(session,prompt);rid=pending['request_id']
        api('POST',f'/sessions/{session}/cancel',{})
        api('POST',f'/sessions/{session}/questions/{rid}',{'prompt_id':prompt,'option_index':0},want=404)
        wait_done(session)
        assert provider_requests.empty(), 'model resumed after stop'
        assert replay(session,rid,'question_resolved')['status']=='cancelled'
        print('PASS Stop closes question and prevents continuation')

        provider_replies.put(ask_only())
        prompt=start(session,'Expire')
        received();pending=wait_question(session,prompt);rid=pending['request_id']
        wait_done(session)
        assert provider_requests.empty(), 'model resumed after expiry'
        api('POST',f'/sessions/{session}/questions/{rid}',{'prompt_id':prompt,'option_index':0},want=404)
        assert replay(session,rid,'question_resolved')['status']=='expired'
        print('PASS expiry closes ticket and stops run without making a choice')

        provider_replies.put({'content':'Legacy client'})
        start(session,'Old client',False)
        req=received()
        assert 'ask_user' not in tools(req)
        wait_done(session)
        print('PASS old/unsupported clients receive no ask_user schema')
        print('PASS all desktop loopback scenarios')
        if '--ui' in sys.argv[2:]:
            from playwright.sync_api import sync_playwright
            from urllib.parse import urlencode
            with sync_playwright() as pw:
                browser=pw.chromium.launch(executable_path=os.environ.get('CHROMIUM','/usr/bin/chromium'), args=['--no-sandbox','--disable-gpu'],headless=True)
                page=browser.new_page(viewport={'width':1280,'height':800})
                errors=[]
                page.on('pageerror',lambda e: errors.append(str(e)))
                page.goto(base+'/#'+urlencode({'token':TOKEN,'workspace':str(work.resolve()),'resume':session,'desktop':'1'}))
                page.locator('#app-shell').wait_for(state='visible',timeout=20000)
                for other_answer in (False,True):
                    provider_replies.put(ask_only())
                    page.locator('#prompt-input').fill('Browser custom choice' if other_answer else 'Browser option choice')
                    page.locator('#send-btn').click()
                    initial=received()
                    assert 'ask_user' in tools(initial), 'desktop failed capability negotiation'
                    card=page.locator('.accord-question')
                    card.wait_for(state='visible',timeout=10000)
                    assert card.locator('.accord-question-prompt').inner_text()==question['question']
                    assert card.locator('img').count()==0
                    assert card.locator('button[type=submit]').is_disabled()
                    if other_answer: card.locator('textarea').fill('Ответ из браузера')
                    else: card.locator('input[value="1"]').check()
                    assert provider_requests.empty(), 'radio/typing submitted without explicit Reply'
                    provider_replies.put({'content':'Browser choice complete'})
                    card.locator('button[type=submit]').click()
                    card.wait_for(state='detached',timeout=10000)
                    follow=received()
                    expected='Ответ из браузера' if other_answer else 'Второй'
                    assert expected in json.dumps(follow['messages'],ensure_ascii=False)
                    wait_done(session)
                    page.locator('#send-btn').wait_for(state='visible',timeout=10000)
                assert not errors, errors
                browser.close()
            print('PASS actual served desktop Web UI → real model question → explicit radio/custom reply → real next request')
    finally:
        proc.terminate()
        try:proc.wait(timeout=10)
        except subprocess.TimeoutExpired:proc.kill();proc.wait(timeout=5)
        provider.shutdown()
        err.close()
