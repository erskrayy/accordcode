#!/usr/bin/env python3
"""A persisted conversation must never continue on a different ChatGPT account."""
import json
import os
from pathlib import Path
import tempfile
import urllib.error
import urllib.request
from test_remote import start_server

def main():
    with tempfile.TemporaryDirectory() as name:
        work=Path(name)/'work';store=Path(name)/'store'
        work.mkdir(mode=0o700);store.mkdir(mode=0o700)
        token="f1"*32
        def account(k):
            return dict(id=k,name=k,base_url="https://api.openai.com/v1",protocol="open_ai_responses",
                         auth=dict(type="chat_gpt_plan",data="siwc-in-"+k),model_ids=["same-slug"])
        data=dict(version=1,selected_connection="B",connections=[account("A"),account("B")])
        file=store/'connections.json'
        file.write_text(json.dumps(data));os.chmod(file,0o600)
        p,base=start_server(store,work,token)
        def api(s,body=None):
            data=json.dumps(body).encode() if body is not None else None
            req=urllib.request.Request(base+'/api/v1/'+s,data=data,headers={'Authorization':'Bearer '+token,'Content-Type':'application/json'})
            try:
                with urllib.request.urlopen(req,timeout=4) as r:return r.status,json.load(r)
            except urllib.error.HTTPError as e:return e.code,json.load(e)
        try:
            code,created=api('sessions',{'connection_id':'A','model':'same-slug'})
            assert code==201,created
            sid=created['id']
            for state in ('signed_out','missing'):
                if state=='signed_out':
                    data['connections'][0].update(auth=dict(type="chat_gpt_plan",data="siwc-out-A"),model_ids=[])
                else: data['connections'].pop(0)
                file.write_text(json.dumps(data))
                code,result=api('sessions/'+sid+'/messages',{'text':'LOCAL FIXTURE ONLY','mode':'plan'})
                assert code==400,(code,result)
                code,saved=api('sessions/'+sid)
                assert code==200 and saved['connection_id']=='A' and saved['model']=='same-slug'
                assert not saved['messages']
            print("PASS: existing conversation with A remains pinned and rejects a turn after A is signed out or removed, even with B active and the identical model slug")
        finally:
            p.terminate();p.wait(timeout=8)
if __name__=='__main__':main()
