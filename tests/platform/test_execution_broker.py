#!/usr/bin/env python3
"""Real loopback execution-only daemon, no provider, no conversation data."""
import json, os, subprocess, tempfile, threading, time, urllib.error, urllib.request, sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parents[1]/"fixtures"))
from mcp_http import start
TOKEN="execution-fixture-admin-token-012345"
N=0
def check(ok,label):
    global N
    assert ok,label
    N+=1;print("ok",N,label,flush=True)
def main():
    with tempfile.TemporaryDirectory(prefix="execution-broker-") as dirname:
        home,storage,root=[Path(dirname)/n for n in ("home","storage","workspace")]
        for d in (home,storage,root):d.mkdir(mode=0o700)
        (root/"sample.txt").write_text("one\ntwo\n")
        (root/".env").write_text("PRIVATE_FIXTURE_SECRET")
        (root/"link.txt").symlink_to(home/"outside.txt")
        (home/"outside.txt").write_text("OUTSIDE_FIXTURE_SECRET")
        os.link(home/"outside.txt",root/"hardlink.txt")
        subprocess.run(["git","init","-q",str(root)],check=True)
        env=dict(os.environ,HOME=str(home),XDG_CONFIG_HOME=str(home/".config"),XDG_DATA_HOME=str(home/".local/share"))
        command=[os.environ["ACCORDCODE_BIN"],"serve","--execution-only","--storage",str(storage),"--cwd",str(root),"--port","0","--token",TOKEN]
        fixture=start();threading.Thread(target=fixture.serve_forever,daemon=True).start()
        server=subprocess.Popen(command,env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        try:
            for line in server.stdout:
                if line.startswith("ACCORDCODE_SERVER_URL="):origin=line.strip().split("=",1)[1];break
            else:raise RuntimeError(server.stderr.read())
            def req(path,body=None,token=TOKEN,method=None):
                headers={"Content-Type":"application/json"}
                if token:headers["Authorization"]="Bearer "+token
                request=urllib.request.Request(origin+"/api/v1"+path,data=None if body is None else json.dumps(body).encode(),headers=headers,method=method)
                try:
                    with urllib.request.urlopen(request,timeout=140) as response:return response.status,json.load(response)
                except urllib.error.HTTPError as error:return error.code,json.load(error)
            def prep(name,input,token=TOKEN):
                return req("/execution/prepare",{"name":name,"input":input},token)
            def run(op,token=TOKEN):
                return req("/execution/"+op["operation_id"]+"/run",{"approve":True},token)
            def call(name,input):
                status,op=prep(name,input);assert status==200,op
                status,result=run(op);assert status==200,result
                return result
            check(req("/health")[1]["execution_only"],"execution-only daemon health")
            check(req("/models")[0]==404 and req("/sessions")[0]==404,"no model/session routes")
            check(req("/execution/capabilities",token="")[0]==401,"authorization required")
            caps=req("/execution/capabilities")[1]
            check(not caps["available"] and not caps["tools"],"untrusted folder blocked")
            check(req("/desktop/workspace",{"trust":True})[0]==200,"explicit owner trust")
            caps=req("/execution/capabilities")[1];names={t["name"] for t in caps["tools"]}
            check(caps["available"] and {"read_file","write_file","git_inspect","bash"}<=names and not {"ssh_remote","web_fetch","browser","mcp_call","scout"}&names,"real restricted tool capabilities")
            status,op=prep("read_file",{"path":"sample.txt"})
            check(status==200 and not op["requires_confirmation"],"read operation auto-dispatch eligible")
            result=run(op)[1];check("one" in result["output"] and not result["is_error"],"real file read")
            check(run(op)[0]==400,"operation cannot be replayed")
            for path in (str(home/"outside.txt"),"../home/outside.txt",".env","link.txt","hardlink.txt"):
                check(prep("read_file",{"path":path})[0]==400,"protected path rejected: "+path)
            status,op=prep("write_file",{"path":"created.txt","content":"new text"})
            check(status==200 and op["requires_confirmation"] and "new text" in op["description"] and not (root/"created.txt").exists(),"write is frozen; no effect at prepare")
            check(req("/execution/"+op["operation_id"]+"/run",{"approve":False})[0]==400 and not (root/"created.txt").exists(),"false approval does not execute")
            check(run(op)[0]==200 and (root/"created.txt").read_text()=="new text","exact write dispatched once")
            check(run(op)[0]==400,"mutation replay rejected")
            status,op=prep("write_file",{"path":"cancelled.txt","content":"never"})
            check(req("/execution/"+op["operation_id"]+"/cancel",{})[0]==200 and run(op)[0]==400 and not (root/"cancelled.txt").exists(),"cancelled draft cannot run")
            status,op=prep("edit_file",{"path":"created.txt","old_string":"new text","new_string":"updated"})
            (root/"created.txt").write_text("changed outside approval")
            check(run(op)[0]==400 and (root/"created.txt").read_text()=="changed outside approval","stale mutation target rejected")
            check(not call("edit_file",{"path":"created.txt","old_string":"changed outside approval","new_string":"updated"})["is_error"],"real edit")
            check(not call("apply_patch",{"edits":[{"path":"created.txt","old_string":"updated","new_string":"patched"}]})["is_error"],"real exact patch")
            check(not call("move_file",{"from":"created.txt","to":"moved.txt"})["is_error"] and (root/"moved.txt").read_text()=="patched","real file move")
            check(not call("delete_file",{"path":"moved.txt"})["is_error"] and not (root/"moved.txt").exists(),"real file delete")
            check("sample.txt" in call("list",{})["output"],"real directory list")
            check("sample.txt" in call("glob",{"pattern":"*.txt"})["output"],"real glob")
            check("sample.txt" in call("grep",{"pattern":"two"})["output"],"real grep")
            check("PRIVATE_FIXTURE_SECRET" not in call("grep",{"pattern":"PRIVATE_FIXTURE_SECRET"})["output"],"search does not read hidden credentials")
            check("OUTSIDE_FIXTURE_SECRET" not in call("grep",{"pattern":"OUTSIDE_FIXTURE_SECRET"})["output"],"search does not read external hardlink")
            check(not call("file_stat",{"path":"sample.txt","sha256":True})["is_error"],"real file metadata/hash")
            git_result=call("git_inspect",{"action":"status"})
            sandbox_unavailable=git_result["is_error"] and "bwrap:" in git_result["output"] and "Operation not permitted" in git_result["output"]
            if sandbox_unavailable:print("SKIP actual Git: host cannot create the required sandbox namespace",flush=True)
            else:check(not git_result["is_error"],"real sandboxed Git inspection: "+git_result["output"])
            for payload in ({"command":"sudo id"},{"command":"true","background":True},{"command":"true","timeout_ms":120001}):
                check(prep("bash",payload)[0]==400,"unsafe terminal form rejected")
            status,op=prep("bash",{"command":"printf 'broker-shell' > command.txt; cat command.txt","timeout_ms":2000})
            check(status==200 and op["requires_confirmation"] and not (root/"command.txt").exists(),"actual command requires confirmation")
            status,result=run(op)
            if sandbox_unavailable:
                check(status==200 and result["is_error"] and not (root/"command.txt").exists(),"shell fails closed without usable host sandbox")
                print("SKIP actual shell execution: host sandbox unavailable",flush=True)
            else:check(status==200 and not result["is_error"] and "broker-shell" in result["output"] and (root/"command.txt").read_text()=="broker-shell","real sandboxed command writes project file")
            # Real MCP HTTP route, exact saved server and one-time approvals.
            url=f"http://127.0.0.1:{fixture.server_port}/mcp"
            doc=req("/desktop/mcp")[1]
            mcp={"id":"fixture","command":"","url":url,"args":[],"enabled":False}
            status,doc=req("/desktop/mcp",{"servers":[mcp],"revision":doc["revision"],"confirmed_removals":[]},method="PUT")
            check(status==200 and not fixture.events,"MCP configuration saved disabled, no auto-run")
            mcp["enabled"]=True
            status,doc=req("/desktop/mcp",{"servers":[mcp],"revision":doc["revision"],"confirmed_removals":[]},method="PUT")
            check(status==200 and {"mcp_list","mcp_call"}<={d["name"] for d in req("/execution/capabilities")[1]["tools"]},"enabled configured MCP capabilities")
            status,op=prep("mcp_list",{"server":"fixture"})
            check(status==200 and op["requires_confirmation"] and url in op["description"] and not fixture.events,"MCP discovery exact approval, no pre-dispatch")
            status,result=run(op);check(status==200 and not result["is_error"] and "fixture://note" in result["output"],"real MCP list via local fixture")
            status,op=prep("mcp_call",{"server":"fixture","tool":"echo","arguments":{"message":"broker MCP fixture"}})
            check(status==200 and op["requires_confirmation"],"MCP call requires separate confirmation")
            status,result=run(op);check(status==200 and "broker MCP fixture" in result["output"] and not result["is_error"],"real MCP tool call")
            status,op=prep("mcp_call",{"server":"fixture","tool":"echo","arguments":{"message":"never"}})
            before=len(fixture.events);mcp["enabled"]=False
            status,doc=req("/desktop/mcp",{"servers":[mcp],"revision":doc["revision"],"confirmed_removals":[]},method="PUT")
            check(status==200 and run(op)[0]==400 and len(fixture.events)==before,"changed MCP target invalidates pending approval")
            # Bind operations to approved device and revoke before dispatch.
            code=req("/devices/pairing",{})[1]["code"]
            device=req("/devices/pair",{"code":code,"name":"Fixture phone"},token="")[1]
            dt=device["token"];did=device["device_id"]
            check(req("/execution/capabilities",token=dt)[0]==403,"pending device denied")
            req("/devices/"+did+"/approve",{"allow_files":False})
            check(not req("/execution/capabilities",token=dt)[1]["available"] and prep("read_file",{"path":"sample.txt"},dt)[0]==403,"no file consent cannot execute")
            req("/devices/"+did+"/approve",{"allow_files":True})
            status,op=prep("read_file",{"path":"sample.txt"},dt)
            check(status==200 and run(op)[0]==400 and run(op,dt)[0]==200,"approved device operation bound to exact caller")
            status,op=prep("write_file",{"path":"revoked.txt","content":"never"},dt)
            check(req("/devices/"+did,method="DELETE")[0]==200 and run(op,dt)[0]==401 and not (root/"revoked.txt").exists(),"revoked device cannot run")
            status,op=prep("read_file",{"path":"sample.txt"})
            permissions=req("/desktop/permissions")[1]
            check(req("/desktop/permissions",{"action":"add","list":"deny","rule":"read_file:sample.txt","revision":permissions["revision"],"confirm":True})[0]==200,"owner adds deny rule")
            check(run(op)[0]==400 and prep("read_file",{"path":"sample.txt"})[0]==400,"stale policy and direct deny rejected")
            check(prep("read_files",{"files":[{"path":"sample.txt"}]})[0]==400 and prep("bash",{"command":"cat sample.txt"})[0]==400,"deny cannot be bypassed via batch or shell")
            check(not any((storage/"sessions").glob("*.json*")) if (storage/"sessions").exists() else True,"no conversation written")
        finally:server.terminate();server.wait(timeout=10);fixture.shutdown();fixture.server_close()
if __name__=="__main__":main()
