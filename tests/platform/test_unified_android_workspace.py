#!/usr/bin/env python3
"""Actual native Java phone model transport with a real paired Rust workspace.
No paid APIs or credentials; model is a test-only loopback HTTPS fixture.
"""
import json, os, subprocess,tempfile,urllib.request,urllib.error
from pathlib import Path
ROOT=Path(__file__).resolve().parents[2]
def main():
    sdk=Path(os.environ["ANDROID_SDK_ROOT"])/"platforms/android-35/android.jar"
    j=Path(os.environ["JSON_JAR"])
    source=ROOT/"android/app/src/main/java/su/accordcode/work"
    with tempfile.TemporaryDirectory(prefix="unified-phone-workspace-") as t:
        temp=Path(t);root=temp/"workspace";storage=temp/"engine";phone=temp/"phone";home=temp/"home";classes=temp/"classes"
        for x in (root,storage,phone,home,classes):x.mkdir(mode=0o700)
        admin="fixture-admin-token-unified-0123456789"
        env=dict(os.environ,HOME=str(home),XDG_CONFIG_HOME=str(home/".config"),XDG_DATA_HOME=str(home/".local/share"))
        process=subprocess.Popen([os.environ["ACCORDCODE_BIN"],"serve","--execution-only","--storage",str(storage),"--cwd",str(root),"--port","0","--token",admin],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        try:
            for line in process.stdout:
                if line.startswith("ACCORDCODE_SERVER_URL="):origin=line.strip().split("=",1)[1];break
            else:raise RuntimeError("execution daemon failed to start")
            def request(path,body=None,token=admin,method=None):
                h={"Content-Type":"application/json"}
                if token:h["Authorization"]="Bearer "+token
                req=urllib.request.Request(origin+"/api/v1"+path,headers=h,data=json.dumps(body).encode() if body is not None else None,method=method)
                with urllib.request.urlopen(req,timeout=10) as res:return json.load(res)
            request("/desktop/workspace",{"trust":True})
            code=request("/devices/pairing",{})["code"]
            pair=request("/devices/pair",{"code":code,"name":"Fixture phone"},None)
            request("/devices/"+pair["device_id"]+"/approve",{"allow_files":True})
            tokenfile=temp/"pair-token";tokenfile.write_text(pair["token"]);tokenfile.chmod(0o600)
            cert=temp/"tls-fixture.p12";subprocess.run(["keytool","-genkeypair","-alias","localhost","-keyalg","RSA","-keysize","2048","-validity","2","-dname","CN=localhost","-ext","SAN=dns:localhost","-storetype","PKCS12","-keystore",str(cert),"-storepass","fixture-pass","-keypass","fixture-pass"],check=True,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            sources=[source/n for n in ("PhoneChatRepository.java","PhoneChatStore.java","PhoneChatClient.java","WorkspaceExecutionClient.java","Endpoint.java","ApiClient.java")]
            codec=ROOT/"android/app/src/main/java/dev/accordcode/inference"
            sources+=list(codec.glob("*.java"))
            tests=("UnifiedPhoneWorkspaceIntegration","NativeProtocolRealWorkspaceIntegration")
            subprocess.run(["javac","-cp",f"{sdk}:{j}","-d",str(classes),*map(str,sources),*[str(ROOT/"android/tests"/(test+".java")) for test in tests]],check=True)
            for test in tests:
                subprocess.run(["java","--add-modules","jdk.httpserver","-cp",f"{classes}:{j}","su.accordcode.work."+test,str(root),str(phone),origin,str(tokenfile),str(cert)],check=True,timeout=90)
            session_dir=storage/"sessions"
            assert not session_dir.exists() or not list(session_dir.rglob("*.json*"))
            print("ok workspace did not store phone sessions")
            assert not any(b"unified-phone-provider-fixture-secret" in f.read_bytes() for f in storage.rglob("*") if f.is_file() and f.stat().st_size<1024*1024)
            print("ok workspace did not store model API key")
        finally:
            process.terminate();process.wait(timeout=10)
if __name__=="__main__":main()
