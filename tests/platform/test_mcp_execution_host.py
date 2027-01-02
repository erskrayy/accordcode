#!/usr/bin/env python3
"""Actual execution-only host, paired device, frozen MCP approval and revocation."""
import json, os, subprocess,tempfile,threading,urllib.error,sys
from pathlib import Path
from test_web import ROOT,BIN,api
sys.path.insert(0,str(ROOT/'tests/fixtures'))
from mcp_http import start

def denied(fn):
    try:fn()
    except urllib.error.HTTPError as error:
        assert error.code in (400,401,403,404),error.code
    else:raise AssertionError('unsafe request accepted')

def main():
    with tempfile.TemporaryDirectory(prefix='mcp-execution-host-') as name:
        d=Path(name);root=d/'workspace';home=d/'home';storage=d/'storage'
        for p in (root,home,storage):p.mkdir(mode=0o700)
        fixture=start();threading.Thread(target=fixture.serve_forever,daemon=True).start()
        token='execution-host-test-admin-token'
        env={**os.environ,'HOME':str(home)}
        engine=subprocess.Popen([BIN,'serve','--execution-only','--storage',str(storage),'--cwd',str(root),'--port','0','--token',token],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,env=env)
        try:
            line=engine.stdout.readline();assert line.startswith('ACCORDCODE_SERVER_URL='),line
            base=line.strip().split('=',1)[1]
            def req(method,path,body=None,t=token):return api(base,t,method,path,body)
            req('POST','/desktop/workspace',{'trust':True})
            code=req('POST','/devices/pairing',{})['code']
            pair=req('POST','/devices/pair',{'code':code,'name':'Fixture phone'},'')
            req('POST','/devices/'+pair['device_id']+'/approve',{'allow_files':True});phone=pair['token']
            denied(lambda:req('GET','/sessions',t=phone));denied(lambda:req('GET','/connections',t=phone))
            doc=req('GET','/desktop/mcp');entry={'id':'fixture','command':'','url':f'http://127.0.0.1:{fixture.server_port}/mcp','args':[],'enabled':False}
            doc=req('PUT','/desktop/mcp',{'servers':[entry],'revision':doc['revision'],'confirmed_removals':[]})
            doc=req('PUT','/desktop/mcp',{'servers':[{**entry,'enabled':True}],'revision':doc['revision'],'confirmed_removals':[]})
            denied(lambda:req('GET','/desktop/mcp',t=phone))
            prep=lambda: req('POST','/execution/prepare',{'name':'mcp_list','input':{'server':'fixture'}},phone)
            prepared=prep();assert prepared['requires_confirmation'];assert not fixture.events
            path='/execution/'+prepared['operation_id']+'/run'
            denied(lambda:req('POST',path,{'approve':False},phone))
            assert not fixture.events
            prepared=prep();path='/execution/'+prepared['operation_id']+'/run'
            result=req('POST',path,{'approve':True},phone);assert not result['is_error'],result
            assert len(json.loads(result['output'])['tools'])==2
            denied(lambda:req('POST',path,{'approve':True},phone))
            prepared=prep();path='/execution/'+prepared['operation_id']+'/run';before=list(fixture.events)
            doc=req('PUT','/desktop/mcp',{'servers':[entry],'revision':doc['revision'],'confirmed_removals':[]})
            denied(lambda:req('POST',path,{'approve':True},phone));assert before==fixture.events
            print('EXECUTION_HOST_MCP_OK: paired same chat, explicit approval, no duplicate execution, stale config denied, provider and chat routes absent')
        finally:engine.terminate();engine.wait(timeout=10);fixture.shutdown();fixture.server_close()
if __name__=='__main__':main()
