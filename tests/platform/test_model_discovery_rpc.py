#!/usr/bin/env python3
"""Native model preview never exports draft keys, follows redirects or saves profiles."""
import json
from pathlib import Path
import sys
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0,str(Path(__file__).resolve().parents[2]/"desktop"))
from native_rpc import discover_connection_models

TOKEN="a"*64
KEY="fixture-only-api-key"
FORM={"name":"Provider","base_url":"https://provider.invalid/custom/v1",
      "protocol":"open_ai_responses","api_key":KEY}

class Tests(unittest.TestCase):
    def setUp(self):
        self.requests=[]
        outer=self
        class Handler(BaseHTTPRequestHandler):
            def log_message(self,*_):pass
            def do_POST(self):
                assert self.path=="/api/v1/desktop/connections/discover"
                assert self.headers["Authorization"]=="Bearer "+TOKEN
                assert self.headers["X-AccordCode-Native"]=="model-discovery"
                assert not self.headers.get("Origin")
                outer.requests.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
                self.send_response(outer.status)
                if outer.status==302:self.send_header("Location","http://127.0.0.1:9/stolen")
                self.end_headers();self.wfile.write(json.dumps(outer.result).encode())
        self.status=200
        self.result={"ok":True,"models":[{"id":"model-one"},{"id":"model-two","display_name":"Model Two"},{"id":"model-one"}]}
        self.server=ThreadingHTTPServer(("127.0.0.1",0),Handler)
        self.thread=threading.Thread(target=self.server.serve_forever,daemon=True); self.thread.start()
        self.origin=f"http://127.0.0.1:{self.server.server_port}"
    def tearDown(self):
        self.server.shutdown();self.server.server_close();self.thread.join()
    def call(self,form=FORM,origin=None,token=TOKEN):
        return discover_connection_models(origin or self.origin,token,form)

    def test_explicit_preview_and_existing_profile(self):
        self.assertEqual(self.call(),{"ok":True,"models":[{"id":"model-one","display_name":None},{"id":"model-two","display_name":"Model Two"}]})
        self.assertEqual(self.requests,[FORM])
        saved=FORM.copy();saved.pop("api_key");saved["profile_id"]="saved"
        self.call(saved)
        self.assertEqual(self.requests[1],saved)
        self.assertNotIn("api_key",self.requests[1])

    def test_invalid_destinations_and_forms(self):
        for origin in ["https://127.0.0.1:85",self.origin+"/",self.origin.replace("127.0.0.1","localhost")]:
            with self.assertRaises(ValueError):self.call(origin=origin)
        for override in [{"base_url":"http://outside.invalid/v1"},{"base_url":"https://provider.invalid/?key=abc"},
                         {"base_url":"https://secret@provider.invalid/v1"},{"protocol":"plan"},
                         {"api_key":"contains spaces"},{"api_key":""},{"api_key":"x"*4097},{"unwanted":"field"}]:
            with self.subTest(override=override),self.assertRaises(ValueError):self.call(FORM|override)
        self.assertEqual(self.requests,[])

    def test_untrusted_or_credential_echo_response(self):
        for result in [{"ok":True,"models":[{"id":KEY}]},{"ok":True,"models":[{"id":"bad\u202e"}]},
                       {"ok":True,"models":[{"id":TOKEN}]},{"ok":True,"models":[]},
                       {"ok":True,"models":[{"id":"model","api_key":KEY}]},
                       {"ok":False,"code":KEY},{"ok":False,"code":"provider_error","detail":KEY},
                       {"ok":True,"models":[{"id":str(i)} for i in range(1025)]}]:
            self.result=result
            with self.assertRaises(ValueError) as raised:self.call()
            self.assertNotIn(KEY,str(raised.exception));self.assertNotIn(TOKEN,str(raised.exception))
        self.result={"ok":True,"models":[{"id":"model","display_name":KEY}]}
        self.assertEqual(self.call()["models"],[{"id":"model","display_name":None}])
        self.result={"ok":False,"code":"models_unsupported"}
        self.assertEqual(self.call(),self.result)
        self.status=302
        with self.assertRaises(ValueError):self.call()

if __name__=="__main__":unittest.main()
