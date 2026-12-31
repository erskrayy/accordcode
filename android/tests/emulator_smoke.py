#!/usr/bin/env python3
"""Drive the installed native APK with adb/uiautomator against a real disposable AccordCode engine.

Requires already booted Android emulator, ACCORDCODE_BIN, SDK adb. No live provider/keyring.
Uses one dummy connection profile to test actual Work creation, and device pairing/approval.
The engine prompt execution is not tested here (requires an isolated OS Secret Service).
"""
import argparse
import json
import os
import re
import subprocess
import tempfile
import time
import urllib.request
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PACKAGE = "su.accordcode.agent"
DUMMY = "android-test-token"


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--apk", type=Path, default=ROOT/"android/build/AccordCode.apk")
    p.add_argument("--adb", default=os.environ.get("ADB", "adb"))
    p.add_argument("--adb-port", default=os.environ.get("ADB_SERVER_PORT","5037"))
    p.add_argument("--serial", default="emulator-5554")
    p.add_argument("--engine", type=Path, default=os.environ.get("ACCORDCODE_BIN", ROOT/"target/debug/accordcode"))
    p.add_argument("--port", type=int, default=8787)
    p.add_argument("--screenshots", type=Path)
    p.add_argument("--skip-install",action="store_true",help="Reuse already installed test APK")
    p.add_argument("--pair-only", action="store_true", help="Exercise pairing and saved reconnect only")
    args=p.parse_args()
    base=f"http://127.0.0.1:{args.port}"
    adb=[args.adb,"-P",args.adb_port,"-s",args.serial]

    def run(*cmd, **kw):
        return subprocess.run([*adb,*map(str,cmd)],check=True,timeout=90,**kw)

    def shell(*cmd):
        return run("shell",*cmd,capture_output=True,text=True).stdout

    def api(method,path,body=None):
        req=urllib.request.Request(base+"/api/v1"+path,method=method,
            headers={"Authorization":"Bearer "+DUMMY,"Content-Type":"application/json"},
            data=None if body is None else json.dumps(body).encode())
        with urllib.request.urlopen(req,timeout=10) as reply:
            return json.load(reply)

    def nodes():
        try:
            shell("uiautomator","dump","/data/local/tmp/accord-ui.xml")
            xml=shell("cat","/data/local/tmp/accord-ui.xml").strip()
            return list(ET.fromstring(xml).iter("node"))
        except (ET.ParseError,subprocess.SubprocessError):
            return []

    def wait(predicate, seconds=120):
        until=time.monotonic()+seconds
        while time.monotonic()<until:
            found=predicate()
            if isinstance(found, ET.Element) or found:return found
            time.sleep(1)
        raise AssertionError("Android UI state did not arrive: "+repr([(n.get("text"),n.get("content-desc")) for n in nodes() if n.get("text") or n.get("content-desc")]))

    def find(text, clickable=False):
        target=text.casefold()
        return wait(lambda:next((n for n in nodes()
            if (n.get("text","").casefold()==target or n.get("content-desc","").casefold()==target)
            and (not clickable or n.get("clickable")=="true")),None))

    def tap(n):
        x1,y1,x2,y2=map(int,re.findall(r"\d+",n.get("bounds","")))
        shell("input","tap",(x1+x2)//2,(y1+y2)//2)

    def enter(n,text):
        tap(n);shell("input","text",text.replace(" ","%s"))

    def shot(name):
        if args.screenshots:
            args.screenshots.mkdir(parents=True,exist_ok=True)
            with (args.screenshots/name).open("wb") as f:run("exec-out","screencap","-p",stdout=f)

    with tempfile.TemporaryDirectory(prefix="accord-android-smoke-") as td:
        root=Path(td); storage=root/"storage"; work=root/"workspace"; storage.mkdir(mode=0o700); work.mkdir(mode=0o700)
        conn={"version":1,"connections":[{"id":"fixture","name":"Fixture","base_url":"http://127.0.0.1:9999/v1","protocol":"open_ai_chat_completions","auth":{"type":"api_key","data":"android-dummy"},"model_ids":["fixture-model"]}],"pending_cleanup":[],"selected_connection":"fixture"}
        path=storage/"connections.json";path.write_text(json.dumps(conn));path.chmod(0o600)
        with (root/"server.log").open("w+") as log:
            engine=subprocess.Popen([str(args.engine),"serve","--storage",str(storage),"--cwd",str(work),"--host","127.0.0.1","--port",str(args.port),"--token",DUMMY,"--sandbox","workspace-write"],stdout=log,stderr=log)
            forwarded=False
            try:
                for _ in range(20):
                    try: api("GET","/version");break
                    except OSError: time.sleep(.5)
                else: raise AssertionError("Engine not available")
                assert shell("getprop","sys.boot_completed").strip()=="1"
                run("reverse","--no-rebind",f"tcp:{args.port}",f"tcp:{args.port}")
                forwarded=True
                if not args.skip_install: run("install","-r",args.apk)
                shell("input","keyevent","82")
                shell("am","start","-n",PACKAGE+"/su.accordcode.work.MainActivity")
                find("This phone");shot("01-workspaces.png")
                if not args.pair_only:
                    tap(find("+ Add"));tap(find("Connect running phone engine"))
                    form=wait(lambda:(xs if len(xs:= [n for n in nodes() if n.get("class")=="android.widget.EditText"])>=3 else None))
                    tap(form[0]);shell("input","keyevent","KEYCODE_MOVE_END")
                    for _ in range(len("Phone Linux")):shell("input","keyevent","KEYCODE_DEL")
                    shell("input","text","TestProject")
                    # Existing fixed port in the form. If a different port was chosen, replace URL.
                    if args.port!=8787:
                        tap(form[1]);shell("input","keyevent","KEYCODE_MOVE_END")
                        for _ in range(len("http://127.0.0.1:8787")):shell("input","keyevent","KEYCODE_DEL")
                        shell("input","text",base)
                    # With the IME open the secret can move off-screen; get latest form.
                    secret=wait(lambda:next((n for n in nodes() if n.get("class")=="android.widget.EditText" and n.get("text")=="Server token"),None))
                    enter(secret,DUMMY);shell("input","keyevent","4")
                    tap(find("Connect",clickable=True))
                    find("Phone Linux  ·  Admin")
                    # Native toolbar and real shared frontend both loaded.
                    find("New task");shot("02-work.png")
                    tap(find("Show sidebar",clickable=True))
                    tap(find("New task",clickable=True))
                    wait(lambda:api("GET","/sessions").get("sessions"),seconds=30)
                    shot("02-task.png")
                    # Return to launcher; saved workspace token must reconnect (Keystore).
                    tap(find("Workspaces",clickable=True));find("Open TestProject");shot("03-saved.png")
                    tap(find("Open TestProject",clickable=True));find("Phone Linux  ·  Admin");find("New task")
                    tap(find("Workspaces",clickable=True));find("Pair with PC or VPS")
                code=api("POST","/devices/pairing",{}).get("code")
                assert code
                tap(find("+ Add"));tap(find("Pair with PC or VPS"))
                form=wait(lambda:(xs if len(xs:= [n for n in nodes() if n.get("class")=="android.widget.EditText"])>=3 else None))
                phone=f"PairedPhone{time.time_ns() % 1000000}"
                enter(form[0],phone)
                enter(find("https://your-engine.example"),base);shell("input","keyevent","4")
                enter(find("8-character code"),code);shell("input","keyevent","4")
                tap(find("Pair",clickable=True))
                find("Waiting for device approval");shot("04-pending.png")
                devices=api("GET","/devices")
                rows=devices.get("devices",[]) if isinstance(devices,dict) else devices
                target=next(d for d in rows if phone in d.get("name",""))
                device_id=target["id"]
                api("POST",f"/devices/{device_id}/approve",{"allow_files":False})
                find("Remote Linux  ·  Read-only");shot("05-approved-readonly.png")
                tap(find("Workspaces",clickable=True))
                tap(find("Open "+phone,clickable=True))
                find("Remote Linux  ·  Read-only")
                print("ANDROID_EMULATOR_OK pairing, read-only approval and saved reconnect")
            finally:
                engine.terminate()
                try:engine.wait(timeout=5)
                except subprocess.TimeoutExpired:engine.kill();engine.wait()
                if forwarded: run("reverse","--remove",f"tcp:{args.port}")

if __name__=="__main__": main()
