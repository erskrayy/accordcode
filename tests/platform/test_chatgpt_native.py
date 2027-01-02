#!/usr/bin/env python3
"""Credential-free native ChatGPT sign-in transport and URL regression tests."""
import json
from pathlib import Path
import sys
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlencode

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "desktop"))
from native_rpc import parse_chatgpt_begin, chatgpt_request

TOKEN = "a"*64
FLOW = "b"*64
PROFILE = "c"*32
BASE = "https://auth.openai.com/api/accounts/authorize?"
QUERY = {"client_id": "dynamic_agent_client", "agent_name_hint": "AccordCode",
         "ext_agent_host_id": "urn:uuid:12345678-1234-1234-1234-123456789abc",
         "response_type": "code", "redirect_uri": "http://127.0.0.1:12345/auth/callback",
         "scope": "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
         "resource": "https://api.openai.com/v1", "state": "s"*43, "nonce": "n"*43,
         "code_challenge_method": "S256", "code_challenge": "p"*43}
URL = BASE + urlencode(QUERY)


class Tests(unittest.TestCase):
    def test_strict_new_registration_url(self):
        valid = {"flow_id": FLOW, "authorization_url": URL, "expires_in": 180}
        self.assertEqual(parse_chatgpt_begin(valid), (FLOW, URL, 180))
        invalid_queries = [
            {"scope": "openid"}, {"state": "n"*43}, {"code_challenge_method": "plain"},
            {"code_verifier": "secret"}, {"access_token": "secret"}, {"refresh_token": "secret"},
            {"resource": "https://example.invalid"}, {"agent_name_hint": "Other"},
            {"redirect_uri": "http://localhost:12345/auth/callback"},
            {"redirect_uri": "http://127.0.0.1:65536/auth/callback"},
            {"redirect_uri": "http://127.0.0.1:12345/other"},
            {"id_token_hint": "x.y.z"}, {"response_type":"token"},
        ]
        for q in invalid_queries:
            with self.subTest(q=q), self.assertRaises(ValueError):
                parse_chatgpt_begin(valid | {"authorization_url": BASE + urlencode(QUERY | q)})
        for bad in [URL.replace("auth.openai.com", "auth.openai.com@evil.invalid"),
                    URL.replace("auth.openai.com", "auth.openai.com:443"),
                    URL.replace("https:", "http:"), URL + "#fragment",
                    URL + "&state=duplicate", "\n" + URL]:
            with self.assertRaises(ValueError):
                parse_chatgpt_begin(valid | {"authorization_url": bad})
        for expiry in [True, 181, 0]:
            with self.assertRaises(ValueError):
                parse_chatgpt_begin(valid | {"expires_in": expiry})

    def test_reauthorization(self):
        q = QUERY.copy()
        q.pop("agent_name_hint")
        q["client_id"] = "oaiapp_fixture"
        q["id_token_hint"] = "test.jwt.signature"
        q["login_hint"] = "user@example.invalid"
        response = dict(flow_id=FLOW, expires_in=180, authorization_url=BASE + urlencode(q))
        self.assertEqual(parse_chatgpt_begin(response, True)[0], FLOW)
        with self.assertRaises(ValueError):
            parse_chatgpt_begin(response)
        for override in [{"client_id": "dynamic_agent_client"},
                         {"agent_name_hint":"AccordCode"}, {"id_token_hint":"https://other.invalid"}]:
            with self.assertRaises(ValueError):
                parse_chatgpt_begin(response | {"authorization_url": BASE + urlencode(q | override)}, True)

    def test_fixed_native_rpc_and_rejected_inputs(self):
        requests = []
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass
            def do_POST(self):
                assert self.headers["Authorization"] == "Bearer " + TOKEN
                assert self.headers["X-AccordCode-Native"] == "chatgpt-oauth"
                data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                requests.append((self.path, data))
                action = self.path.rsplit("/", 1)[-1]
                result = {"start": {"flow_id": FLOW, "authorization_url": URL, "expires_in": 180},
                          "finish": {"ok": True, "profile_id": PROFILE, "catalog_ready": True},
                          "cancel": {"ok": True},
                          "signout": {"ok": True, "revocation_confirmed": False}}[action]
                self.send_response(200)
                self.end_headers()
                self.wfile.write(json.dumps(result).encode())
        server = ThreadingHTTPServer(("127.0.0.1",0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        origin = f"http://127.0.0.1:{server.server_port}"
        try:
            for dest, action, payload in [
                ("https://evil.invalid", "start", {"profile_id": None}),
                (origin, "../anything", {}),
                (origin, "start", {"profile_id": None, "url":"https://evil.invalid"}),
                (origin, "finish", {"flow_id": "../path"}),
                (origin, "cancel", {"flow_id": PROFILE}),
                (origin, "signout", {"profile_id": None}),
            ]:
                with self.assertRaises(ValueError):
                    chatgpt_request(dest, TOKEN, action, payload)
            self.assertEqual(requests, [])
            self.assertEqual(parse_chatgpt_begin(chatgpt_request(origin,TOKEN,"start",{"profile_id":None}))[0], FLOW)
            self.assertEqual(chatgpt_request(origin,TOKEN,"finish",{"flow_id":FLOW}), {"ok":True,"profile_id":PROFILE,"catalog_ready":True})
            self.assertTrue(chatgpt_request(origin,TOKEN,"cancel",{"flow_id":FLOW})["ok"])
            self.assertFalse(chatgpt_request(origin,TOKEN,"signout",{"profile_id":PROFILE})["revocation_confirmed"])
            self.assertEqual([path for path,_ in requests], ["/api/v1/desktop/oauth/chatgpt/"+k
                for k in ("start","finish","cancel","signout")])
        finally:
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    unittest.main()
