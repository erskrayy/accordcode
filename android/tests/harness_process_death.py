#!/usr/bin/env python3
"""POSIX/JDK fixture; real SIGKILL of production Android Java send/journal in a child JVM.
Guest is a separate process and survives each host death; no emulator or real downloads."""
import http.server
import json
import multiprocessing as mp
import os
from pathlib import Path
import signal
import subprocess as sp
import sys
import tempfile
import threading
import time

A, B = "a"*64, "b"*64
HERE = Path(__file__).resolve().parent
SRC = HERE.parent/"app/src/main/java/su/accordcode/work"


def guest(port, token, action, restarting, log, pipe):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_): pass

        def log(self, name):
            with open(log, "a") as out:
                print(name, file=out, flush=True)

        def reply(self, body, code=200):
            blob = json.dumps(body).encode()
            self.send_response(code)
            self.send_header("Content-Length", str(len(blob)))
            self.end_headers()
            self.wfile.write(blob)

        def authorized(self):
            return self.headers.get("Authorization") == "Bearer "+token

        def do_GET(self):
            if self.path == "/api/v1/version":
                self.reply({"name": "accordcode", "api_version": "v1"})
            elif not self.authorized():
                self.reply({}, 403)
            elif self.path == "/api/v1/devices/me":
                self.reply({"role":"admin","status":"approved"})
            elif self.path == "/api/v1/harnesses":
                self.log("status")
                state = "managed" if restarting or action == "update" else "not_installed"
                self.reply({"harnesses":[{"client":"codex","state":state}]})
            else:
                self.log("unexpected GET"); self.reply({}, 404)

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if not self.authorized() or self.path!="/api/v1/harnesses/install" or body != {
                "client":"codex", "action":("update" if restarting else action), "confirm":True
            }:
                self.log("unexpected POST"); self.reply({}, 400); return
            self.log("executed")
            if not restarting: # Simulate accepted operation, no response delivered to host
                threading.Event().wait(45)
            else:
                self.reply({"id":"2"*32})

    s=http.server.ThreadingHTTPServer(("127.0.0.1",port),Handler)
    pipe.send(s.server_port);pipe.close();s.serve_forever()


def start(port, *args):
    recv, send=mp.Pipe(False);proc=mp.Process(target=guest,args=(port,*args,send))
    proc.start();send.close()
    assert recv.poll(8),"mock did not bind";port=recv.recv();recv.close()
    return proc,port


def case(cp, root, action):
    root.mkdir();store=root/"journal";store.mkdir();log=root/"requests";log.touch()
    marker=root/"existing-user-data";marker.write_text("untouched")
    g,port=start(0,A,action,False,log)
    def driver(token,op,verb=action,wait=True,check=True):
        cmd=["java","-cp",cp,"su.accordcode.work.HarnessDeathDriver",str(store),
             f"http://127.0.0.1:{port}",op,verb]
        opts=dict(env={**os.environ,"QA_GUEST_TOKEN":token},stdout=sp.PIPE,stderr=sp.PIPE,text=True)
        return sp.run(cmd,check=check,timeout=12,**opts) if wait else sp.Popen(cmd,**opts)
    def count(): return log.read_text().splitlines().count("executed")
    child=None
    try:
        child=driver(A,"submit",wait=False)
        end=time.monotonic()+7
        while count()!=1 and time.monotonic()<end:time.sleep(.02)
        assert count()==1 and child.poll() is None
        os.kill(child.pid,signal.SIGKILL);child.communicate(timeout=4)
        assert child.returncode==-signal.SIGKILL and g.is_alive()
        record=(store/"harness-installs-v1").read_text()
        assert A not in record and B not in record and "Bearer" not in record and "codex "+action in record
        assert driver(B,"ack",check=False).returncode!=0,"unverified session allowed"
        assert driver(A,"submit").stdout.strip()=="blocked"
        assert "prior=false closed=false" in driver(A,"ack").stdout
        assert driver(A,"submit").stdout.strip()=="blocked" and count()==1
        g.terminate();g.join(5);assert not g.is_alive()
        assert driver(A,"stopped").stdout.strip()=="stopped" and count()==1
        assert (store/"harness-installs-v1").read_text()==record
        g,port=start(port,B,action,True,log)
        assert driver(A,"review",check=False).returncode!=0,"stale session allowed"
        assert driver(B,"submit","update").stdout.strip()=="blocked"
        assert "managed prior=true closed=false" in driver(B,"review").stdout
        assert driver(B,"submit","update").stdout.strip()=="blocked" and count()==1
        assert "managed prior=true closed=true\nclear" in driver(B,"ack").stdout
        assert count()==1,"reconciliation itself sent a POST"
        assert driver(B,"submit","update").stdout.strip()=="known" and count()==2
        assert driver(B,"submit","update").stdout.strip()=="known" and count()==2
        assert marker.read_text()=="untouched" and "unexpected" not in log.read_text()
        print(f"PASS {action}: killed host after first execution; surviving guest POST=1; "
              "restart/review/ack POST=1; separately requested update POST=2; repeated submission blocked")
    finally:
        if child and child.poll() is None:child.kill();child.wait()
        if g.is_alive():g.terminate()
        g.join(5)


def main():
    jar=os.environ.get("JSON_JAR")
    if not jar or not Path(jar).is_file():sys.exit("Set JSON_JAR to an org.json JVM JAR")
    with tempfile.TemporaryDirectory(prefix="accord-harness-death-") as tmp:
        cp=os.pathsep.join([tmp,str(Path(jar).resolve())])
        files=["Endpoint","ApiClient","HarnessApi","HarnessPolicy","HarnessJobs"]
        sp.run(["javac","--release","8","-cp",cp,"-d",tmp,*[str(SRC/(f+".java")) for f in files],
                str(HERE/"HarnessJobsTest.java"),str(HERE/"HarnessDeathDriver.java")],check=True)
        for action in ("install","update"):case(cp,Path(tmp)/action,action)
if __name__=="__main__":main()
