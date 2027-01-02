#!/usr/bin/env python3
"""Real desktop notification metadata API and mock provider acceptance, isolated fixture.
Requires Linux bubblewrap >= 0.12 (temporary /usr/bin overlay), Python3.
Usage: python3 tests/platform/notification-loopback.py /absolute/path/to/accordcode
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
TOKEN = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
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
    cmd+=['--ro-bind',str(helper),'/usr/bin/secret-tool','--',binary,'serve','--storage',str(storage),'--cwd',str(work),'--port','0','--token',TOKEN,'--desktop-environment']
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


        blank={'attention':[],'completed':[]}
        endpoint='/desktop/notification-status'
        assert api('GET',endpoint)==blank
        api('GET',endpoint,token=None,want=401)
        prefs=api('GET','/desktop/preferences')['preferences']
        assert prefs['agent_notifications'] is False
        assert prefs['notification_sound'] is False and prefs['notification_volume']==70
        assert api('PUT','/desktop/preferences',{'theme':'dark'})['preferences']['notification_volume']==70
        changed=api('PUT','/desktop/preferences',{'agent_notifications':True,'notification_sound':True,'notification_volume':45})['preferences']
        assert changed['notification_volume']==45 and changed['agent_notifications'] is True
        assert api('GET','/desktop/preferences')['preferences']==changed
        for bad in (101,-1,'45',True):
            api('PUT','/desktop/preferences',{'notification_volume':bad},want=400)
        print('PASS REST persisted preferences, backwards-compatible defaults, validation, authorization')
        api('POST','/desktop/connections',{'name':'Fixture','base_url':f'http://127.0.0.1:{provider.server_port}/v1','protocol':'open_ai_chat_completions','model_ids':['fixture-model'],'api_key':KEY},want=201)
        session=new_session()
        pairing=api('POST','/devices/pairing',{},want=201)
        paired=api('POST','/devices/pair',{'name':'fixture device','code':pairing['code']},token=None,want=201)
        api('POST',f'/devices/{paired["device_id"]}/approve',{'allow_files':True})
        api('GET',endpoint,token=paired['token'],want=403)
        provider_replies.put(ask_only())
        prompt=start(session,'private fixture task')
        received();pending=wait_question(session,prompt)
        assert api('GET',endpoint)=={'attention':[prompt],'completed':[]}
        provider_replies.put({'content':'Choice confirmed'})
        api('POST',f'/sessions/{session}/questions/{pending["request_id"]}',{'prompt_id':prompt,'option_index':0})
        received();wait_done(session)
        assert api('GET',endpoint)=={'attention':[],'completed':[prompt]}
        print('PASS real agent ask_user attention then successful completion; no content in status')
        provider_replies.put(ask_only())
        cancelled=start(session,'private cancelled')
        received();wait_question(session,cancelled)
        assert api('GET',endpoint)=={'attention':[cancelled],'completed':[prompt]}
        api('POST',f'/sessions/{session}/cancel',{})
        wait_done(session)
        assert api('GET',endpoint)=={'attention':[],'completed':[prompt]}
        print('PASS cancellation never misreported as successful completion')
    finally:
        proc.terminate()
        try:proc.wait(timeout=10)
        except subprocess.TimeoutExpired:proc.kill();proc.wait()
        provider.shutdown();provider.server_close()
        err.close()
