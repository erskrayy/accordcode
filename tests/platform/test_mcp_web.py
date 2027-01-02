#!/usr/bin/env python3
"""No credentials or real servers. Start the production Rust engine and real Chromium."""
import json, os, socket, subprocess, tempfile, threading, urllib.error, sys, time
from pathlib import Path
from test_web import ROOT, BIN, CHROME, api
sys.path.insert(0,str(ROOT / 'tests/fixtures'))
from mcp_http import start

def main():
    with tempfile.TemporaryDirectory(prefix='accordcode-mcp-ui-') as name:
        temp=Path(name); storage=temp/'storage'; work=temp/'work'; home=temp/'home'
        for p in (storage,work,home): p.mkdir(mode=0o700)
        fixture=start();threading.Thread(target=fixture.serve_forever,daemon=True).start()
        endpoint=f'http://127.0.0.1:{fixture.server_port}/mcp'
        connections={'version':1,'connections':[{'id':'mock','name':'Mock','base_url':'http://127.0.0.1:9/v1','protocol':'open_ai_chat_completions','auth':{'type':'api_key','data':'unused-fixture'},'model_ids':['mock-model']}],'pending_cleanup':[],'selected_connection':'mock'}
        file=storage/'connections.json';file.write_text(json.dumps(connections));file.chmod(0o600)
        token='private-mcp-test-fixture-token'
        server=subprocess.Popen([BIN,'serve','--storage',str(storage),'--cwd',str(work),'--port','0','--token',token,'--sandbox','workspace-write'],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,env={**os.environ,'HOME':str(home)})
        browser=None
        try:
            line=server.stdout.readline();assert line.startswith('ACCORDCODE_SERVER_URL='),server.stderr.read();base=line.strip().split('=',1)[1]
            api(base,token,'POST','/sessions',{'name':'MCP fixture'})
            doc=api(base,token,'GET','/desktop/mcp');assert not doc['available'] and not doc['servers']
            configured={'id':'fixture','command':'','url':endpoint,'args':[],'enabled':False}
            # Untrusted test, unknown saved identity, and unauthenticated preview denied.
            for path,body,credential in [('/desktop/mcp/test',{'id':configured['id'],'confirm':configured['id'],'revision':doc['revision'],'request_id':'blocked'},token),('/desktop/mcp/import-preview',{'format':'claude','text':'{}'},'')]:
                try:api(base,credential,'POST',path,body);raise AssertionError('unsafe request accepted')
                except urllib.error.HTTPError as e: assert e.code in (400,401,403),e.code
            assert not fixture.events
            if not CHROME: raise RuntimeError('Chromium unavailable')
            with socket.socket() as sock:sock.bind(('127.0.0.1',0));port=sock.getsockname()[1]
            browser=subprocess.Popen([CHROME,'--headless','--no-sandbox','--disable-gpu','--disable-dev-shm-usage',f'--user-data-dir={temp/"browser"}',f'--remote-debugging-port={port}','about:blank'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            subprocess.run(['node',str(ROOT/'tests/platform/web_cdp.mjs'),base,token,str(port),'--mcp-only',endpoint,str(work)],check=True,timeout=100)
            doc=api(base,token,'GET','/desktop/mcp');assert doc['servers']==[configured],doc
            assert (storage/'mcp-servers.json').stat().st_mode & 0o077 == 0
            # New config cannot be directly enabled; stale revision cannot overwrite.
            for payload in [{'servers':[{**configured,'id':'new','enabled':True}],'revision':doc['revision'],'confirmed_removals':[]},{'servers':[],'revision':'stale','confirmed_removals':['fixture']}]:
                try:api(base,token,'PUT','/desktop/mcp',payload);raise AssertionError('unsafe write accepted')
                except urllib.error.HTTPError as e:assert e.code==400,e.code
            assert len([e for e in fixture.events if e[0]=='initialize'])==3,fixture.events
            assert len([e for e in fixture.events if e[0]=='tools/list'])==3,fixture.events
            assert any(e[0]=='notifications/cancelled' for e in fixture.events)
            assert not any(e[0]=='tools/call' for e in fixture.events)
            print('MCP_WEB_OK: actual Rust API, Chromium, private storage, trust/authorization, stale revision, no tool execution during import')
        finally:
            for p in (browser,server):
                if p:
                    p.terminate()
                    try:p.wait(timeout=5)
                    except subprocess.TimeoutExpired:p.kill();p.wait()
            fixture.shutdown();fixture.server_close()
if __name__=='__main__':main()
