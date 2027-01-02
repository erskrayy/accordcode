#!/usr/bin/env python3
"""Operate one AccordCode execution-only workspace on Linux.

The phone owns providers and conversation state. This helper never takes an
API-provider key, exposes the raw server on a network, or trusts/approves an
unreviewed workspace automatically. All token operations stay on loopback.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import stat
import sys
import urllib.error
import urllib.request

class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None

def fail(message):
    raise SystemExit(message)

def private_token(path, create):
    if not path.exists():
        if not create:
            fail("Start this workspace first.")
        try:
            fd = os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
        except FileExistsError:
            pass
        else:
            with os.fdopen(fd, "w") as f:
                f.write(secrets.token_urlsafe(32)+"\n")
                f.flush()
                os.fsync(f.fileno())
    meta = path.lstat()
    if not stat.S_ISREG(meta.st_mode) or meta.st_uid != os.getuid() or meta.st_mode & 0o077:
        fail("Unsafe workspace token file; refusing to read.")
    if meta.st_size>1024:
        fail("Invalid token file.")
    fd=os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    with os.fdopen(fd, "r") as f:
        token=f.read(1025).strip()
    if not re.fullmatch(r"[A-Za-z0-9_-]{32,100}",token):
        fail("Invalid workspace token file.")
    return token

def request(port, route, token=None, method="GET", body=None):
    if not route.startswith("/") or "\r" in route or "\n" in route:
        fail("Invalid API path.")
    url=f"http://127.0.0.1:{port}/api/v1{route}"
    headers={"Accept":"application/json"}
    if token: headers["Authorization"]="Bearer "+token
    data=None
    if body is not None:
        headers["Content-Type"]="application/json"
        data=json.dumps(body).encode()
    opener=urllib.request.build_opener(urllib.request.ProxyHandler({}),NoRedirect())
    try:
        with opener.open(urllib.request.Request(url,data=data,headers=headers,method=method),timeout=10) as res:
            raw=res.read(1024*1024+1)
            if len(raw)>1024*1024: fail("Unexpectedly large response.")
            return json.loads(raw)
    except urllib.error.HTTPError as ex:
        fail(f"Workspace rejected the request (HTTP {ex.code}). No automatic retry.")
    except (OSError,ValueError):
        fail("Cannot contact the selected local workspace. Start it and verify its port.")

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action",choices=("start","pair","devices","approve","revoke","trust","status"))
    parser.add_argument("workspace",type=Path,help="Exact project directory; not the home or system root.")
    parser.add_argument("device",nargs="?",help="Exact device identifier for approve/revoke.")
    parser.add_argument("--port",type=int,default=8790)
    parser.add_argument("--allow-files",action="store_true",help="Explicitly consent to paired device file/tool access.")
    parser.add_argument("--no-network",action="store_true",help="Also disable configured MCP network/stdio tools; shell is always network-isolated.")
    parser.add_argument("--binary",type=Path,default=Path(__file__).resolve().with_name("accordcode"))
    args=parser.parse_args()
    if os.getuid()==0: fail("Use a regular, non-root Linux account.")
    if not 1024<=args.port<=65535: fail("Specify a non-privileged TCP port.")
    try: root=args.workspace.expanduser().resolve(strict=True)
    except OSError: fail("Workspace directory not found.")
    if not root.is_dir() or root in (Path("/"),Path.home().resolve()):
        fail("Select a specific project directory.")
    state_root=Path(os.environ.get("XDG_DATA_HOME",Path.home()/".local/share"))/"accordcode-execution"
    state_root.mkdir(mode=0o700,parents=True,exist_ok=True)
    if state_root.is_symlink() or state_root.stat().st_uid!=os.getuid() or state_root.stat().st_mode&0o077:
        fail("Workspace private state folder must be owned by this user and mode 0700.")
    state=state_root/hashlib.sha256(os.fsencode(root)).hexdigest()[:32]
    state.mkdir(mode=0o700,exist_ok=True)
    if state.is_symlink() or state.stat().st_uid!=os.getuid() or state.stat().st_mode&0o077:
        fail("Unsafe workspace state folder.")
    tokenfile=state/"admin-token"
    token=private_token(tokenfile,args.action=="start")
    if args.action=="start":
        binary=args.binary.expanduser().resolve()
        if not binary.is_file() or not os.access(binary,os.X_OK):
            fail("Workspace executor binary missing. Extract the complete QA package.")
        print(f"Execution-only workspace: {root}",flush=True)
        print(f"Loopback endpoint: http://127.0.0.1:{args.port}; use your authorized HTTPS proxy/tunnel for Android.",flush=True)
        os.execv(str(binary),[str(binary),"serve","--execution-only","--storage",str(state/"state"),"--cwd",str(root),"--host","127.0.0.1","--port",str(args.port),"--token-file",str(tokenfile),"--sandbox","workspace-write"]+(["--no-network"] if args.no_network else []))
    version=request(args.port,"/version")
    health=request(args.port,"/health")
    if version.get("name")!="accordcode" or health.get("execution_only") is not True:
        fail("Port is not the selected execution-only AccordCode server.")
    status=request(args.port,"/execution/capabilities",token)
    # This is the actual server workspace, never an arbitrary client path.
    if status.get("workspace")!=str(root):
        fail("The server belongs to a different workspace.")
    if args.action=="status":
        print(json.dumps(status,ensure_ascii=False,indent=2)); return
    if args.action=="trust":
        print(f"Trust only this project: {root}")
        if input("Type TRUST to authorize it: ")!="TRUST": fail("Cancelled.")
        request(args.port,"/desktop/workspace",token,"POST",{"trust":True})
        print("Workspace trust saved."); return
    if args.action=="pair":
        result=request(args.port,"/devices/pairing",token,"POST",{})
        print("Pairing code:",result.get("code",""))
        print("Expires:",result.get("expires_at","")); return
    if args.action=="devices":
        result=request(args.port,"/devices",token)
        for device in result.get("devices",[]):
            print(str(device.get("id","")),str(device.get("name","")),str(device.get("status","")),f"files={device.get('file_access',False)}")
        return
    if not args.device or not re.fullmatch(r"dev-[0-9a-f]{12,64}",args.device):
        fail("Use the exact device ID printed by devices.")
    if args.action=="approve":
        result=request(args.port,f"/devices/{args.device}/approve",token,"POST",{"allow_files":args.allow_files})
    else:
        result=request(args.port,f"/devices/{args.device}",token,"DELETE")
    print(json.dumps(result,ensure_ascii=False))

if __name__=="__main__":
    main()
