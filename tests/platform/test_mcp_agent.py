#!/usr/bin/env python3
"""Full real Rust agent → approved MCP call → real local fixture. No paid API.

Run under an isolated Secret Service containing only the dummy fixture key,
or with tests/platform/mcp_fixture_keyring.sh (private mount namespace).
"""
import json, os, subprocess, tempfile, threading, urllib.request, urllib.error, sys
from pathlib import Path
from http.server import ThreadingHTTPServer
from test_web import ROOT, BIN, api
from mock_provider import Handler, flatten
sys.path.insert(0,str(ROOT/'tests/fixtures'))
from mcp_http import start

class Provider(Handler):
    def do_POST(self):
        body=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        assert self.headers['Authorization']=='Bearer dummy-mcp-provider-key'
        assert 'dummy-mcp-fixture-bearer' not in json.dumps(body),'MCP credential leaked to model provider'
        messages=body['messages']; latest=max(i for i,m in enumerate(messages) if m['role']=='user')
        prompt=flatten(messages[latest]['content']); results=[m for m in messages[latest+1:] if m['role']=='tool']
        self.server.requests.append((prompt,len(results)))
        tools={t['function']['name'] for t in body.get('tools',[])}
        if 'PLAN' in prompt:
            assert 'mcp_list' not in tools and 'mcp_call' not in tools
        elif len(results)<2:
            assert {'mcp_list','mcp_call'}<=tools
            if len(results)==0: name,args='mcp_list',{'server':'fixture'}
            else:name,args='mcp_call',{'server':'fixture','tool':'echo','arguments':{'message':'approved fixture text'}}
            self.send_sse([{'choices':[{'index':0,'delta':{'role':'assistant','tool_calls':[{'index':0,'id':f'call-{len(results)}','type':'function','function':{'name':name,'arguments':json.dumps(args)}}]},'finish_reason':None}]},{'choices':[{'index':0,'delta':{},'finish_reason':'tool_calls'}]},'[DONE]'])
            return
        self.send_sse([{'choices':[{'index':0,'delta':{'content':'fixture finished'},'finish_reason':None}]},{'choices':[{'index':0,'delta':{},'finish_reason':'stop'}]},'[DONE]'])

def main():
    with tempfile.TemporaryDirectory(prefix='accordcode-mcp-agent-') as name:
        temp=Path(name);storage=temp/'storage';work=temp/'work';home=temp/'home'
        for p in (storage,work,home):p.mkdir(mode=0o700)
        fixture=start();provider=ThreadingHTTPServer(('127.0.0.1',0),Provider);provider.requests=[]
        for s in (fixture,provider):threading.Thread(target=s.serve_forever,daemon=True).start()
        endpoint=f'http://127.0.0.1:{fixture.server_port}/mcp'
        file=storage/'connections.json';file.write_text(json.dumps({'version':1,'connections':[{'id':'mock','name':'Mock','base_url':f'http://127.0.0.1:{provider.server_port}/v1','protocol':'open_ai_chat_completions','auth':{'type':'api_key','data':'mcp-fixture-only'},'model_ids':['mock-model']}],'pending_cleanup':[],'selected_connection':'mock'}));file.chmod(0o600)
        token='private-mcp-agent-fixture-token'
        server=subprocess.Popen([BIN,'serve','--storage',str(storage),'--cwd',str(work),'--port','0','--token',token,'--sandbox','workspace-write'],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,env={**os.environ,'HOME':str(home)})
        try:
            line=server.stdout.readline();assert line.startswith('ACCORDCODE_SERVER_URL='),server.stderr.read();base=line.strip().split('=',1)[1]
            api(base,token,'POST','/desktop/workspace',{'trust':True})
            doc=api(base,token,'GET','/desktop/mcp');assert doc['available'],doc
            saved={'id':'fixture','command':'','url':endpoint,'args':[],'enabled':False}
            doc=api(base,token,'PUT','/desktop/mcp',{'servers':[saved],'revision':doc['revision'],'confirmed_removals':[]})
            doc=api(base,token,'PUT','/desktop/mcp',{'servers':[{**saved,'enabled':True}],'revision':doc['revision'],'confirmed_removals':[]})
            sid=api(base,token,'POST','/sessions',{'name':'Agent MCP fixture'})['id'];path='/sessions/'+sid
            def run(prompt,mode,decisions):
                before=len(fixture.events);api(base,token,'POST',path+'/messages',{'text':prompt,'mode':mode});ev=[];requests=[]
                stream=urllib.request.Request(base+'/api/v1'+path+'/events',headers={'Authorization':'Bearer '+token,'Accept':'text/event-stream'})
                with urllib.request.urlopen(stream,timeout=25) as response:
                    for line in response:
                        if not line.startswith(b'data:'):continue
                        e=json.loads(line[5:]);ev.append(e)
                        if e['type']=='permission_request':
                            # Event stream may replay previous turn, filter by active pending permission.
                            pending=api(base,token,'GET',path)['running']
                            if not pending or e['request_id'] not in pending['pending_permissions']:continue
                            assert e['one_time'],e
                            requests.append(e)
                            if len(requests)==1: assert len(fixture.events)==before,'executed before approval'
                            api(base,token,'POST',path+'/permissions/'+e['request_id'],{'decision':decisions[len(requests)-1]})
                        if e['type']=='finished' and api(base,token,'GET',path)['running'] is None:break
                assert len(requests)==len(decisions),(prompt,requests,ev[-10:]);assert ev[-1]['type']=='finished' and ev[-1]['ok'],ev[-10:]
                return ev,fixture.events[before:]
            ev,calls=run('DENY BOTH','write',['deny','deny']);assert not calls,calls
            # New session for each turn prevents replay of unrelated historical events.
            sid=api(base,token,'POST','/sessions',{'name':'Approved MCP fixture'})['id'];path='/sessions/'+sid
            ev,calls=run('APPROVE BOTH','write',['allow','allow']);assert sum(e[0]=='tools/call' for e in calls)==1,calls
            assert any(e[0]=='tools/call' and e[2]['arguments']['message']=='approved fixture text' for e in calls)
            assert any(e['type']=='tool_result' and 'approved fixture text' in e.get('output','') and not e.get('is_error') for e in ev),ev[-12:]
            sid=api(base,token,'POST','/sessions',{'name':'Plan MCP fixture'})['id'];path='/sessions/'+sid
            ev,calls=run('PLAN','plan',[]);assert not calls
            # Real HTTP authorization through the native-only stdin keyring boundary.
            doc=api(base,token,'GET','/desktop/mcp')
            auth={'id':'authenticated','command':'','url':endpoint.replace('/mcp','/auth'),'args':[],'enabled':False}
            echo={**auth,'id':'echo-auth','url':endpoint.replace('/mcp','/auth-echo')}
            doc=api(base,token,'PUT','/desktop/mcp',{'servers':doc['servers']+[auth,echo],'revision':doc['revision'],'confirmed_removals':[]})
            def native(id,rev,action,payload=b''):
                result=subprocess.run([BIN,'mcp-auth',action,str(storage),str(work),id,rev],input=payload,capture_output=True,check=True)
                data=json.loads(result.stdout);assert b'dummy-mcp-fixture-bearer' not in result.stdout;return data
            native(auth['id'],doc['revision'],'bearer',b'dummy-mcp-fixture-bearer')
            doc=api(base,token,'GET','/desktop/mcp');auth=next(s for s in doc['servers'] if s['id']=='authenticated')
            doc=api(base,token,'PUT','/desktop/mcp',{'servers':[{**v,'enabled':True} if v['id']=='authenticated' else v for v in doc['servers']],'revision':doc['revision'],'confirmed_removals':[]});result=api(base,token,'POST','/desktop/mcp/test',{'id':'authenticated','confirm':'authenticated','revision':doc['revision'],'request_id':'auth-test'});assert len(result['tools'])==2
            native(echo['id'],doc['revision'],'bearer',b'dummy-mcp-fixture-bearer')
            doc=api(base,token,'GET','/desktop/mcp');echo=next(s for s in doc['servers'] if s['id']=='echo-auth')
            doc=api(base,token,'PUT','/desktop/mcp',{'servers':[{**v,'enabled':True} if v['id']=='echo-auth' else v for v in doc['servers']],'revision':doc['revision'],'confirmed_removals':[]})
            try:api(base,token,'POST','/desktop/mcp/test',{'id':'echo-auth','confirm':'echo-auth','revision':doc['revision'],'request_id':'echo-credential'});raise AssertionError('credential echo not withheld')
            except urllib.error.HTTPError as e:
                error=e.read().decode();assert 'credential material' in error and 'dummy-mcp-fixture-bearer' not in error,error
            assert 'dummy-mcp-fixture-bearer' not in (storage/'mcp-servers.json').read_text()
            # Agent path also withholds credential echo before model/session exposure.
            doc=api(base,token,'GET','/desktop/mcp');rebound={**saved,'url':endpoint.replace('/mcp','/auth-echo'),'enabled':False}
            doc=api(base,token,'PUT','/desktop/mcp',{'servers':[rebound if v['id']=='fixture' else v for v in doc['servers']],'revision':doc['revision'],'confirmed_removals':[]})
            native('fixture',doc['revision'],'bearer',b'dummy-mcp-fixture-bearer')
            doc=api(base,token,'GET','/desktop/mcp');doc=api(base,token,'PUT','/desktop/mcp',{'servers':[{**v,'enabled':True} if v['id']=='fixture' else v for v in doc['servers']],'revision':doc['revision'],'confirmed_removals':[]})
            sid=api(base,token,'POST','/sessions',{'name':'Credential echo fixture'})['id'];path='/sessions/'+sid
            ev,calls=run('AUTH ECHO','write',['allow','allow']);assert any(e['type']=='tool_result' and 'credential material' in e.get('output','') and e.get('is_error') for e in ev)
            assert 'dummy-mcp-fixture-bearer' not in json.dumps(api(base,token,'GET',path))
            print('MCP_AGENT_OK: two separately approved live operations, deny both no execution, plan mode no MCP, exact mock tool result returned')
            print('MCP_AUTH_OK: keyring reference, real bearer header, credential echo withheld, no credential stored')
        finally:
            server.terminate()
            try:server.wait(timeout=5)
            except subprocess.TimeoutExpired:server.kill();server.wait()
            for s in (fixture,provider):s.shutdown();s.server_close()
if __name__=='__main__':main()
