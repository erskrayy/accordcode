"""Pure native-browser security boundary tests; no display, credentials, or external mutations."""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import threading
import time
import unittest
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[2]/"desktop"))
import browser_support as browser


class BrowserPolicy(unittest.TestCase):
    def test_https_public_only(self):
        self.assertEqual(browser.public_url("https://Example.COM"),"https://example.com/")
        for url in [
            "accordcode://settings","file:///etc/passwd","data:text/html,test",
            "http://example.com","http://127.0.0.1:8080/","https://127.0.0.1/",
            "https://localhost/","https://example.local/","https://foo.internal/",
            "https://user:pass@example.com/","https://example.com:8443/",
            "https://[::1]/","https://0x7f.0x0.0x0.0x1/",
            "https://example.com\\@127.0.0.1/","https://example.com/\n",
            "https://2130706433/","https://example.com./",
        ]:
            with self.subTest(url=url),self.assertRaises(ValueError):
                browser.public_url(url)
        for url in ["https://example.com/login","https://example.com/%6cogin",
                    "https://example.com/?token=whatever","https://example.com/#code",
                    "https://accounts.example.com/"]:
            with self.subTest(url=url),self.assertRaises(ValueError):
                browser.public_url(url,agent=True)

    def test_read_redacts_secrets(self):
        data=browser.redact_text("https://example.com/page?access_token=secret\nAPI key: abc\n"+ "a"*48+"\nPublic information")
        self.assertNotIn("secret",data)
        self.assertNotIn("abc",data)
        self.assertNotIn("a"*48,data)
        self.assertIn("Public information",data)
        self.assertEqual(browser.safe_display_url("https://example.com/path?secret=abc#token"),"https://example.com/path")

    def test_request_schema(self):
        browser.parse_request({"action":"click","snapshot":"a"*32,"id":1})
        browser.parse_request({"action":"navigate","url":"https://example.com"})
        for value in [
            {"action":"execute_js","script":"document.cookie"},{"action":"read","selector":"input"},
            {"action":"click","snapshot":"a"*32,"id":True},
            {"action":"click","snapshot":"a"*32,"id":121},
            {"action":"navigate","url":"https://127.0.0.1/"},
            {"action":"scroll","direction":"left"}
        ]:
            with self.subTest(value=value),self.assertRaises(ValueError):
                browser.parse_request(value)

    def test_public_dns_uses_pinned_resolution(self):
        records=[(socket.AF_INET,socket.SOCK_STREAM,socket.IPPROTO_TCP,"",("8.8.8.8",443)),
                 (socket.AF_INET,socket.SOCK_STREAM,socket.IPPROTO_TCP,"",("10.0.0.1",443))]
        with patch.object(socket,"getaddrinfo",return_value=records), patch.object(socket,"socket") as sock:
            with self.assertRaises(ValueError):
                browser.connect_public("example.com")
            sock.assert_not_called()
        for ip in ["127.0.0.1","169.254.169.254","10.0.0.1","192.168.1.1","::1","::ffff:127.0.0.1","224.0.0.1","ff02::1"]:
            self.assertFalse(browser.global_address(ip),ip)

    def test_connect_proxy_denies_non_https_and_private(self):
        proxy=browser.PublicProxy()
        self.addCleanup(proxy.stop)
        addr=proxy.server_address
        for line in ["CONNECT 127.0.0.1:443 HTTP/1.1","GET http://example.com/ HTTP/1.1",
                     "CONNECT example.com:8080 HTTP/1.1"]:
            with socket.create_connection(addr,timeout=3) as c:
                c.sendall((line+"\r\n\r\n").encode())
                self.assertIn(b"403 Forbidden",c.recv(1024))

    def test_ipc_exact_peer_pid_and_cancellation(self):
        seen=[]
        def dispatch(req):
            seen.append(req)
            if req.value["action"]=="read":
                req.finish({"ok":True,"text":"fixture"})
            return False
        try:
            endpoint=browser.BrowserEndpoint(dispatch,lambda f,*a:f(*a))
        except PermissionError:
            self.skipTest("Host sandbox blocks AF_UNIX; run on Linux desktop")
        endpoint.pid=os.getpid()
        self.addCleanup(endpoint.stop)
        self.assertEqual(os.stat(endpoint.path).st_mode & 0o777,0o600)
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as c:
            c.settimeout(3)
            c.connect(endpoint.path)
            c.sendall(b'{"action":"read"}\n')
            self.assertEqual(json.loads(c.recv(1024))["text"],"fixture")
        child=subprocess.run([sys.executable,"-c",
                 "import socket,sys;s=socket.socket(socket.AF_UNIX);s.settimeout(2);s.connect(sys.argv[1]);\ntry: s.sendall(b'{\\\"action\\\":\\\"read\\\"}\\n'); print(s.recv(1024))\nexcept OSError: print('denied')",
                 endpoint.path],capture_output=True,text=True,timeout=5)
        self.assertIn(child.stdout.strip(),("b''","denied"))
        self.assertEqual(len(seen),1)
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as c:
            c.connect(endpoint.path)
            c.sendall(b'{"action":"navigate","url":"https://example.com/"}\n')
            for _ in range(20):
                if len(seen)==2: break
                time.sleep(.025)
        for _ in range(20):
            if len(seen)==2 and seen[-1].cancelled.is_set():break
            time.sleep(.05)
        self.assertEqual(len(seen),2)
        self.assertTrue(seen[-1].cancelled.is_set())
        self.assertFalse(seen[-1].alive())

if __name__=="__main__":
    unittest.main()
