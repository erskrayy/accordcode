#!/usr/bin/env python3
"""Host-only, no-KVM production Debian ARM64 bootstrap QA.
Real pinned Debian qcow2, exact Java seed + VM argument builders and production
provision/bootstrap/engine. The only transport substitutions are host-side
FIFO for the unavailable AF_UNIX chardev and loopback QMP; NAT restrict=on.
Fixture credentials are generated in memory and never written to logs.
"""
import argparse,hashlib,json,os,pathlib,secrets,select,socket,subprocess,tempfile,time,urllib.request,urllib.error,shutil,struct
P=pathlib.Path
parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument("--repo",type=P,default=P(__file__).resolve().parents[2])
parser.add_argument("--image",type=P,required=True)
parser.add_argument("--packages",type=P,required=True,help="Directory of exact pinned Debian .deb files")
parser.add_argument("--engine",type=P,required=True,help="Fresh AArch64 accordcode engine from matching source")
parser.add_argument("--qemu",default="qemu-system-aarch64")
parser.add_argument("--qemu-img",default="qemu-img")
parser.add_argument("--firmware",type=P,required=True)
parser.add_argument("--qemu-data",type=P,required=True)
parser.add_argument("--output-dir",type=P,required=True,help="Creates a fresh fixture directory below this path")
parser.add_argument("--execution-broker",action="store_true",help="Verify execution-only API and actual networkless tools")
parser.add_argument("--initial-assets",type=P,help="Use exact previous APK's support scripts on first boot of an upgrade")
parser.add_argument("--debugfs",help="Read-only debugfs for offline byte comparison of legacy session/connection metadata")
parser.add_argument("--wait-upgrade-engine",action="store_true",help="Wait up to 2 minutes for an atomically published fixture engine after old boot")
parser.add_argument("--upgrade-engine",type=P,help="After first boot, rebuild only the read-only seed with this new engine, retain the same disk/session/keyring")
parser.add_argument("--repair-helper",action="store_true",help="Recreate seed on same disk/instance with harmless modified bootstrap before reboot")
parser.add_argument("--fastboot-check",action="store_true",help="Require persistent fast launcher and no cloud-init on second (and repair) boot")
parser.add_argument("--prepared-image",type=P,help="Optional locally built verified clean fast template")
parser.add_argument("--prepared-sha512",help="Required SHA512 for prepared image")
parser.add_argument("--java",default="java")
parser.add_argument("--javac",default="javac")
args=parser.parse_args()
if args.upgrade_engine and args.repair_helper: parser.error("Choose either engine upgrade or helper-only repair")
if args.execution_broker and args.upgrade_engine and (not args.initial_assets or not args.debugfs):
 parser.error("Execution-only migration requires exact old scripts and read-only debugfs")
repo=args.repo.resolve(strict=True); engine=args.engine.resolve(strict=True)
packages=args.packages.resolve(strict=True); image=args.image.resolve(strict=True)
fw=args.firmware.resolve(strict=True); data=args.qemu_data.resolve(strict=True)
args.output_dir.mkdir(parents=True,exist_ok=True)
work=P(tempfile.mkdtemp(prefix="accord-production-",dir=args.output_dir.resolve()))
os.chmod(work,0o700)
print("Fixture:",work,flush=True)
java=args.java; javac=args.javac; qemu=args.qemu; qi=args.qemu_img
env=dict(os.environ)
def run(argv): subprocess.run(list(map(str,argv)),env=env,check=True)
manifest=json.loads((repo/"android-linux/guest/runtime-manifest.json").read_text())
assert image.stat().st_size==manifest["image"]["size"]
assert hashlib.file_digest(image.open("rb"),"sha512").hexdigest()==manifest["image"]["sha512"]
for p in manifest["packages"]:
    f=packages/p["filename"]
    assert f.stat().st_size==p["size"] and hashlib.file_digest(f.open("rb"),"sha256").hexdigest()==p["sha256"]
assets=repo/"android/app/src/main/assets/embedded-guest"
initial_assets=args.initial_assets.resolve(strict=True) if args.initial_assets else assets
meta=work/"meta-data"
meta.write_text("instance-id: accordcode-production-fixture-1\nlocal-hostname: accordcode\n")
digest=hashlib.file_digest(engine.open("rb"),"sha256").hexdigest()
engine_hash=work/"engine.sha256"; engine_hash.write_text(digest+"  accordcode-linux-aarch64\n")
sources=repo/"android/app/src/main/java/su/accordcode/work"
helper=work/"ProductionSeed.java"
helper.write_text("""package su.accordcode.work;
import java.io.*;
import java.util.*;
public class ProductionSeed {
 public static void main(String[] a)throws Exception {
   if(a[0].equals("seed")){
     File assets=new File(a[1]), tar=new File(a[2]), pkgs=new File(a[3]);
     LinkedHashMap<String,File> packages=new LinkedHashMap<>();
     for(int i=9;i<a.length;i++) packages.put(a[i],new File(pkgs,a[i]));
     PackageTar.create(tar,packages,(x,y)->{});
     LinkedHashMap<String,File> inputs=new LinkedHashMap<>();
     for(String n:new String[]{"user-data","provision.sh","accordcode-embedded.service","bootstrap.py","harness.py","harness_pty.py","harness.sha256","network-config"})
       inputs.put(n,new File(assets,n));
     HarnessSeed.verify(inputs);
     inputs.put("meta-data",new File(a[4]));
     inputs.put("engine.sha256",new File(a[5]));
     inputs.put("accordcode-linux-aarch64",new File(a[6]));
     inputs.put("debian-packages.json",new File(a[7]));
     inputs.put("debian-packages.tar",tar);
     Cidata.create(new File(a[8]),inputs);
   }else{
     for(String v:VmBootConfig.args(new File(a[1]),new File(a[2]),new File(a[3]),new File(a[4]),new File(a[5]),2048,false)){
       System.out.print(v);System.out.print((char)0);
     }
   }
 }
}
""")
classes=work/"classes"; classes.mkdir(exist_ok=True)
run([javac,"-d",classes,*[sources/n for n in ("RuntimeFiles.java","Cidata.java","PackageTar.java","VmBootConfig.java","HarnessSeed.java")],helper])
seed=work/"seed.img"; disk=work/"disk.qcow2"
if disk.exists(): raise SystemExit("Fixture disk already exists; refuse overwriting it")
def create_seed(asset_dir, destination):
 run([java,"-cp",classes,"su.accordcode.work.ProductionSeed","seed",asset_dir,work/"debian-packages.tar",packages,meta,engine_hash,engine,asset_dir/"runtime-manifest.json",destination,*[p["filename"] for p in manifest["packages"]]])
create_seed(initial_assets,seed)
expected_bootstrap=hashlib.file_digest((initial_assets/"bootstrap.py").open("rb"),"sha256").hexdigest()
backing=image
if args.prepared_image:
 backing=args.prepared_image.resolve(strict=True)
 assert args.prepared_sha512 and hashlib.file_digest(backing.open("rb"),"sha512").hexdigest()==args.prepared_sha512
run([qi,"create","-f","qcow2","-F","qcow2","-b",backing,disk])
run([qi,"resize",disk,"8G"])
print("Pinned image and 106 packages; full Java seed generated. AArch64 engine SHA256:",digest,flush=True)
def choose_port():
 with socket.socket() as s:
  s.bind(("127.0.0.1",0));return s.getsockname()[1]
token=secrets.token_hex(32); keyring=secrets.token_hex(32)
session_req=json.dumps({"version":1,"token":token,"keyring":keyring,"project":"qa-production"},separators=(",",":")).encode()+b"\n"
session_id=None
connection_id=None
def legacy_metadata():
 # Read only a disposable fixture overlay, never any user disk or keyring.
 # Snapshot the exact two legacy data files without exposing their contents.
 assert session_id and args.debugfs
 assert all(c.isalnum() or c in '-_' for c in session_id)
 with tempfile.TemporaryDirectory(prefix="legacy-meta-",dir=work) as temp:
  d=P(temp); raw=d/"disk.raw"; fs=d/"root.ext4"
  run([qi,"convert","-f","qcow2","-O","raw",disk,raw])
  with raw.open("rb") as f,fs.open("wb") as out:
   f.seek(512);h=f.read(512);assert h[:8]==b"EFI PART"
   table,count,size=struct.unpack_from("<QII",h,72);f.seek(table*512)
   entries=[f.read(size) for _ in range(count)]
   matches=[b for b in entries if b[:16]==bytes.fromhex("45b021b9f01dc341af444c6f280d3fae")]
   assert len(matches)==1
   start,end=struct.unpack_from("<QQ",matches[0],32);offset=start*512;remaining=(end-start+1)*512
   f.seek(offset+1080);assert f.read(2)==b"\x53\xef";f.seek(offset)
   while remaining:
    data=f.read(min(1024*1024,remaining));assert data
    if data.count(0)==len(data):out.seek(len(data),os.SEEK_CUR)
    else:out.write(data)
    remaining-=len(data)
   out.truncate((end-start+1)*512)
  prefix="/home/accord/.local/share/accordcode/connections/"
  result=[]
  for n,file in enumerate([f"sessions/{session_id}.jsonl","connections.json"]):
   destination=d/f"record-{n}"
   subprocess.run([args.debugfs,"-R",f"dump {prefix}{file} {destination}",fs],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,check=True)
   assert destination.is_file() and destination.stat().st_size>0
   raw_data=destination.read_bytes()
   assert (connection_id or "").encode() in raw_data
   result.append(hashlib.sha256(raw_data).hexdigest())
  return result

def boot(number):
 global session_id, connection_id
 folder=work/f"boot-{number}";folder.mkdir()
 fifo=folder/"bootstrap";rx=tx=None;vm=None
 hp,qp=choose_port(),choose_port()
 raw=subprocess.check_output([java,"-cp",str(classes),"su.accordcode.work.ProductionSeed","args",str(data),str(disk),str(seed),str(folder/"unused.sock"),str(folder/"unused-qmp.sock")],env=env)
 argv=raw.rstrip(b"\0").decode().split("\0")
 def option(flag,v): argv[argv.index(flag)+1]=v
 option("-bios",str(fw))
 # Keep original slirp guest address and host forwarding, deny external traffic.
 option("-netdev",f"user,id=n0,restrict=on,hostfwd=tcp:127.0.0.1:{hp}-:8788")
 option("-qmp",f"tcp:127.0.0.1:{qp},server=on,wait=off")
 for suff in (".in",".out"):os.mkfifo(str(fifo)+suff,0o600)
 rx=os.open(str(fifo)+".out",os.O_RDWR|os.O_NONBLOCK)
 tx=os.open(str(fifo)+".in",os.O_RDWR|os.O_NONBLOCK)
 option("-chardev",f"pipe,id=bootstrap,path={fifo}")
 (folder/"qemu-args.json").write_text(json.dumps(argv,indent=2))
 def api(method,path,data=None,auth=True):
    req=urllib.request.Request(f"http://127.0.0.1:{hp}/api/v1"+path,data=None if data is None else json.dumps(data).encode(),method=method,
    headers={"Content-Type":"application/json",**({"Authorization":"Bearer "+token} if auth else {})})
    with urllib.request.urlopen(req,timeout=30) as res:return json.load(res)
 sent=done=False;started=time.monotonic(); buf=b""; phase=None; helper_verified=False
 try:
  with (folder/"console.log").open("wb") as console:
   vm=subprocess.Popen([qemu,*argv],env=env,stdout=console,stderr=subprocess.STDOUT,stdin=subprocess.DEVNULL)
   with (folder/"guest-status.log").open("w") as log:
    while time.monotonic()-started<900:
     if vm.poll() is not None:raise RuntimeError(f"VM exited {vm.returncode}")
     if select.select([rx],[],[],1)[0]:
      buf+=os.read(rx,65536)
      while b"\n" in buf:
       line,buf=buf.split(b"\n",1)
       try:m=json.loads(line)
       except ValueError:continue
       st=m.get("status");phase=m.get("phase")
       if st not in ("progress","ready","accepted","running","failed"):continue
       safe={k:v for k,v in m.items() if k in ("version","status","phase","code","done","total","engine_sha256","bootstrap_sha256")}
       text=f"boot{number} {time.monotonic()-started:.1f}s {json.dumps(safe)}"
       print(text,flush=True);log.write(text+"\n");log.flush()
       if st=="progress" and phase=="engine-upgrade-ready":
        helper_verified=(m.get("bootstrap_sha256")==expected_bootstrap and m.get("engine_sha256")==digest)
       if st=="ready" and not sent:
        # Match Android's RepairAttestation gate: an old service may
        # announce ready before the worker replaces the helper. Never
        # send credentials to that service; wait for expected hashes.
        if not helper_verified:
         print(f"boot{number}: ignored stale ready before repaired bootstrap attestation",flush=True)
         continue
        os.write(tx,session_req);sent=True
       if st=="failed":raise RuntimeError(f"Guest startup failed with {m.get('code')}")
       if st=="running":done=True
     if done:break
    if not done:raise RuntimeError(f"Guest didn't report running; last phase {phase}")
   health=api("GET","/health")
   me=api("GET","/devices/me");assert me["role"]=="admin"
   ver=api("GET","/version");assert ver.get("version")=="0.0.1"
   try:api("GET","/devices/me",auth=False)
   except urllib.error.HTTPError as e:assert e.code==401
   else:raise RuntimeError("Unauthenticated admin endpoint accessible")
   broker=args.execution_broker and not (number==1 and args.upgrade_engine)
   if broker:
    def denied(method,path,body=None,auth=True):
     try:api(method,path,body,auth)
     except urllib.error.HTTPError as error:return error.code
     raise AssertionError(f"Unexpectedly permitted {path}")
    assert denied("GET","/execution/capabilities",auth=False)==401
    for route in ("/sessions","/models","/desktop/connections"):
     assert denied("GET",route)==404
    caps=api("GET","/execution/capabilities")
    assert caps["workspace"]=="/home/accord/Projects/qa-production"
    if number==1 or args.upgrade_engine:
     assert not caps["available"] and not caps["tools"],"Fresh project must not be trusted automatically"
     assert denied("POST","/execution/prepare",{"name":"list","input":{}})==400
     api("POST","/desktop/workspace",{"trust":True})
    caps=api("GET","/execution/capabilities")
    names={x["name"] for x in caps["tools"]}
    assert caps["available"] and {"read_file","write_file","bash","git_inspect"}.issubset(names)
    def prepare(name,input):
     return api("POST","/execution/prepare",{"name":name,"input":input})
    def execute(name,input,confirm):
     request=prepare(name,input)
     assert request["requires_confirmation"]==confirm
     identifier=request["operation_id"]
     result=api("POST",f"/execution/{identifier}/run",{"approve":True})
     assert not result["is_error"], f"{name} failed: {result['output'][:200]}"
     assert denied("POST",f"/execution/{identifier}/run",{"approve":True})==400
     return result["output"]
    marker="qa-broker-marker.txt"
    if number==1 or args.upgrade_engine:
     request=prepare("write_file",{"path":marker,"content":"ACCORD_BROKER_FIXTURE"})
     assert request["requires_confirmation"] and marker in request["description"]
     identifier=request["operation_id"]
     assert denied("POST",f"/execution/{identifier}/run",{"approve":False})==400
     api("POST",f"/execution/{identifier}/cancel",{})
     assert denied("POST",f"/execution/{identifier}/run",{"approve":True})==400
     assert denied("POST","/execution/prepare",{"name":"read_file","input":{"path":"../outside"}})==400
     execute("write_file",{"path":marker,"content":"ACCORD_BROKER_FIXTURE"},True)
     execute("bash",{"command":"git init --quiet","timeout_ms":15000},True)
    assert "ACCORD_BROKER_FIXTURE" in execute("read_file",{"path":marker},False)
    assert "ACCORD_BROKER_FIXTURE" in execute("bash",{"command":"cat qa-broker-marker.txt","timeout_ms":15000},True)
    assert marker in execute("git_inspect",{"action":"status"},False)
    # Owner-configured local stdio fixture: Python receives a fixed tiny script
    # directly, not an editable workspace executable. Guest NAT is restricted;
    # neither remote MCP endpoint nor provider inference is contacted.
    if number==1 or args.upgrade_engine:
     mock = ('import json,sys;send=lambda i,r:print(json.dumps(dict(jsonrpc="2.0",id=i,result=r)),flush=True);'
             'init=json.loads(sys.stdin.readline());send(init["id"],{"protocolVersion":"2025-03-26","capabilities":{"tools":{}}});'
             'json.loads(sys.stdin.readline());req=json.loads(sys.stdin.readline());'
             'send(req["id"],{"tools":[{"name":"fixture_echo","inputSchema":{"type":"object"}}]} if req["method"]=="tools/list" else {"content":[{"type":"text","text":req["params"]["arguments"]["message"]}]})')
     doc=api("GET","/desktop/mcp")
     assert doc["available"],"MCP unexpectedly unavailable in guest"
     api("PUT","/desktop/mcp",{"servers":[{"id":"qa-local-fixture","command":"/usr/bin/python3","args":["-u","-c",mock],"enabled":True}],"revision":doc["revision"],"confirmed_removals":[]})
    caps=api("GET","/execution/capabilities")
    by_name={x["name"]:x for x in caps["tools"]}
    assert {"mcp_list","mcp_call"}.issubset(by_name)
    assert "qa-local-fixture" in by_name["mcp_list"]["input_schema"]["properties"]["server"]["enum"]
    assert "fixture_echo" in execute("mcp_list",{"server":"qa-local-fixture"},True)
    assert "ACCORD_MCP_FIXTURE" in execute("mcp_call",{"server":"qa-local-fixture","tool":"fixture_echo","arguments":{"message":"ACCORD_MCP_FIXTURE"}},True)
    print(f"PASS boot{number}: actual execution-only trust gate, file write/read, restricted command, Git status, one-use approval, local stdio MCP list/call, session/model/provider API absent",flush=True)
   elif number==1:
    conn=api("POST","/desktop/connections",{"name":"QA local dummy endpoint (never called)",
      "base_url":"http://127.0.0.1:19999/v1","protocol":"open_ai_chat_completions",
      "model_ids":["fixture-model"],"api_key":"fixture-only-not-a-real-key"})
    connection_id=conn["id"]
    assert connection_id
    session_id=api("POST","/sessions",{"connection_id":connection_id,"model":"fixture-model","name":"QA persistence marker"})["id"]
    assert session_id
   else:
    detail=api("GET",f"/sessions/{session_id}")
    assert detail["id"]==session_id and detail["connection_id"]==connection_id
   print(f"PASS boot{number}: authenticated API/version, admin auth required, {'execution-only broker' if broker else 'created session' if number==1 else 'persisted prior session'}",flush=True)
   # Graceful shutdown from QMP; no forced disk replacement.
   with socket.create_connection(("127.0.0.1",qp),timeout=5) as q:
    f=q.makefile("rwb")
    json.loads(f.readline())
    f.write(b'{"execute":"qmp_capabilities"}\n');f.flush()
    while True:
     m=json.loads(f.readline())
     if "return" in m:break
    f.write(b'{"execute":"system_powerdown"}\n');f.flush()
    try:vm.wait(timeout=90)
    except subprocess.TimeoutExpired:raise RuntimeError("Guest did not perform graceful shutdown")
    assert vm.returncode==0,vm.returncode
   print(f"PASS boot{number}: graceful VM shutdown",flush=True)
   if args.fastboot_check and (number>1 or args.prepared_image):
    serial=(folder/"console.log").read_text(errors="replace")
    assert "ACCORD_BOOT: fast-launcher" in serial,"Persistent fast launcher not observed"
    assert "cloud-init v." not in serial.lower(),"Cloud-init unexpectedly ran on fast boot"
    print(f"PASS boot{number}: persistent local launcher, no cloud-init execution",flush=True)
 finally:
  if vm and vm.poll() is None:
   vm.terminate()
   try:vm.wait(timeout=10)
   except subprocess.TimeoutExpired:vm.kill();vm.wait()
  if rx is not None:os.close(rx)
  if tx is not None:os.close(tx)
boot(1)
if args.upgrade_engine:
    original_metadata=legacy_metadata() if args.execution_broker else None
    previous_digest=digest
    if args.wait_upgrade_engine:
     until=time.monotonic()+120
     while not args.upgrade_engine.is_file() and time.monotonic()<until:time.sleep(1)
    engine=args.upgrade_engine.resolve(strict=True)
    digest=hashlib.file_digest(engine.open("rb"),"sha256").hexdigest()
    assert digest!=previous_digest,"Upgrade requires different engine bytes"
    engine_hash.write_text(digest+"  accordcode-linux-aarch64\n")
    replacement=work/"seed-engine-upgrade.img"
    create_seed(assets,replacement)
    expected_bootstrap=hashlib.file_digest((assets/"bootstrap.py").open("rb"),"sha256").hexdigest()
    os.replace(replacement,seed)
    print("In-place engine upgrade: old SHA-256",previous_digest,"new SHA-256",digest,"same mutable disk/instance/keyring/session",flush=True)
if args.fastboot_check and args.repair_helper:
 boot(2)
if args.repair_helper:
 patched=work/"repair-assets";shutil.copytree(assets,patched)
 # Test-only harmless change, no change to engine, instance-id, disk or credentials.
 with (patched/"bootstrap.py").open("ab") as f:f.write(b"\n# same-engine repair fixture\n")
 expected_bootstrap=hashlib.file_digest((patched/"bootstrap.py").open("rb"),"sha256").hexdigest()
 replacement=work/"seed-repair.img"
 create_seed(patched,replacement)
 os.replace(replacement,seed)
 print("Repair fixture: replaced seed using same disk/instance and unchanged engine, new bootstrap digest:",expected_bootstrap,flush=True)
boot(3 if args.fastboot_check and args.repair_helper else 2)
if args.execution_broker and args.upgrade_engine:
 assert legacy_metadata()==original_metadata,"Legacy chat metadata modified during execution-only migration"
 print("PASS old session and connection metadata are byte-identical after execution-only migration; inaccessible through broker",flush=True)
print("PASS: full ARM64 production provisioning, real authenticated API, persistent reboot"+(", and same-engine helper repair." if args.repair_helper else ", in-place engine upgrade." if args.upgrade_engine else "."),flush=True)
