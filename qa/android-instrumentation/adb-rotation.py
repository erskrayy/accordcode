#!/usr/bin/env python3
"""No-sign external rotation smoke: requires ONLY the already-installed final QA app.
Never changes package data. Refuses hardware and restores the orientation settings."""
import os, re, subprocess, sys, time, xml.etree.ElementTree as ET
S=os.environ.get("ANDROID_SERIAL","")
def adb(*args):
    return subprocess.check_output(["adb","-s",S,*args],text=True,timeout=30,stderr=subprocess.STDOUT).replace("\r","")
def sh(*args): return adb("shell",*args).strip()
def need(b,msg):
    if not b: raise RuntimeError(msg)
def dump():
    raw=sh("uiautomator","dump","/dev/tty")
    start=raw.index("<?xml");end=raw.index("</hierarchy>",start)+len("</hierarchy>")
    return ET.fromstring(raw[start:end])
def check(root,rotation):
    need(root.get("rotation")==str(rotation),"OS did not report requested rotation")
    nodes=[n for n in root.iter("node") if n.get("package")==PKG]
    for title in ("+ Add","Settings","This phone"):
        good=[]
        for n in nodes:
            if title not in (n.get("text"),n.get("content-desc")): continue
            xy=[int(s) for s in re.findall(r"-?\d+",n.get("bounds",""))]
            if len(xy)==4 and min(xy)>=0 and xy[2]>xy[0] and xy[3]>xy[1] and n.get("enabled")=="true":good.append(n)
        need(good,"missing, clipped, or disabled control: "+title)
def await_orientation(rot):
    end=time.monotonic()+26;why=""
    while time.monotonic()<end:
        try: check(dump(),rot);return
        except (ValueError,RuntimeError,ET.ParseError,subprocess.SubprocessError) as e:why=str(e);time.sleep(.35)
    raise RuntimeError("no verified UI at rotation "+str(rot)+": "+why)
PKG="su.accordcode.agent.harnessqa"
def main():
    need(S and os.environ.get("QA_DISPOSABLE")=="YES","Explicit disposable AVD and ANDROID_SERIAL required")
    need(any(sh("getprop",p)=="1" for p in ("ro.kernel.qemu","ro.boot.qemu")),"refusing non-emulator")
    need(sh("getprop","sys.boot_completed")=="1","Android has not booted")
    target_code=os.environ.get("QA_TARGET_VERSION_CODE","10018")
    need(target_code in ("10016","10017","10018"),"unsupported QA_TARGET_VERSION_CODE")
    need(re.search(r"^\s*versionCode="+target_code+r"(?:\D|$)",sh("dumpsys","package",PKG),re.M),"intended QA package "+target_code+" not installed")
    keys=("accelerometer_rotation","user_rotation")
    saved={k:sh("settings","get","system",k) for k in keys}
    sh("am","start","-W","-n",PKG+"/su.accordcode.work.MainActivity")
    try:
        sh("settings","put","system",keys[0],"0")
        for r in (0,1,0):
            sh("settings","put","system",keys[1],str(r));await_orientation(r)
    finally:
        for k in keys[::-1]:
            if saved[k]=="null":sh("settings","delete","system",k)
            else:sh("settings","put","system",k,saved[k])
    print("PASS external ADB rotation 0/1/0 with three enabled nonempty controls in the actual target; no test APK used")
if __name__=="__main__":main()
