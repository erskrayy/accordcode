#!/usr/bin/env python3
"""Real native->Rust RPC, cancellation and callback rejection, with networking on localhost only."""
import concurrent.futures
import json
import os
import pathlib
import tempfile
import urllib.error
import urllib.parse
import urllib.request
from test_remote import start_server

def run(root):
    storage, work = root/'storage', root/'work'
    storage.mkdir(mode=0o700); work.mkdir(mode=0o700)
    token='e3'*32
    p, base=start_server(storage, work, token)
    def post(op, payload, headers=None, auth=token, native=True):
        h={'Authorization':'Bearer '+auth, 'Content-Type':'application/json'}
        if native:h['X-AccordCode-Native']='chatgpt-oauth'
        h.update(headers or {})
        req=urllib.request.Request(base+'/api/v1/desktop/oauth/chatgpt/'+op,data=json.dumps(payload).encode(),headers=h)
        try:
            with urllib.request.urlopen(req,timeout=10) as r: return r.status,json.load(r)
        except urllib.error.HTTPError as e:return e.code,json.load(e)
    try:
        assert post('start',{},auth='not-the-native-admin-token')[0]==401
        assert post('start',{},native=False)[0]==403
        assert post('start',{},headers={'Origin':base})[0]==403
        assert post('start',{},headers={'Sec-Fetch-Site':'same-origin'})[0]==403
        code, first=post('start',{'profile_id':None})
        assert code==200 and first['expires_in']==180 and len(first['flow_id'])==64
        params=urllib.parse.parse_qs(urllib.parse.urlsplit(first['authorization_url']).query)
        assert params['client_id']==['dynamic_agent_client'] and params['code_challenge_method']==['S256']
        assert 'code_verifier' not in params
        assert post('start',{})[0]==400
        key={'flow_id':first['flow_id']}
        assert post('cancel',key)==(200,{'cancelled':True,'ok':True})
        assert post('finish',key)[0]==400
        code, second=post('start',{});assert code==200
        qs=urllib.parse.parse_qs(urllib.parse.urlsplit(second['authorization_url']).query)
        assert params['ext_agent_host_id']==qs['ext_agent_host_id'] and params['nonce']!=qs['nonce'] and params['state']!=qs['state']
        with concurrent.futures.ThreadPoolExecutor(1) as pool:
            result=pool.submit(post,'finish',{'flow_id':second['flow_id']})
            wrong=qs['redirect_uri'][0]+'?code=LOCAL-MOCK&state=WRONG&client_id=fixture_a'
            try: urllib.request.urlopen(wrong,timeout=4)
            except urllib.error.HTTPError as e: assert e.code==400
            else: raise AssertionError('unbound callback accepted')
            status, body=result.result(8)
            assert status>=400 and 'LOCAL-MOCK' not in str(body) and 'WRONG' not in str(body)
        assert post('finish',{'flow_id':second['flow_id']})[0]==400
        assert not (storage/'connections.json').exists()
    finally:
        p.terminate();p.wait(timeout=8)
    print("PASS: native-only localhost sign-in start, duplicate prevention, cancellation, binding, wrong-state rejection, replay, and zero active-account mutation; no provider contacted")

if __name__=='__main__':
    with tempfile.TemporaryDirectory() as t:run(pathlib.Path(t))
