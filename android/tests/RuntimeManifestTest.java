package su.accordcode.work;

import java.io.*;
import java.nio.file.*;
import java.nio.charset.StandardCharsets;
import org.json.*;

public final class RuntimeManifestTest {
    static int count;
    static void ok(boolean result){count++;if(!result)throw new AssertionError("check "+count);}
    static void rejected(JSONObject m)throws Exception{try{new RuntimeManifest(m.toString().getBytes(StandardCharsets.UTF_8));throw new AssertionError("accepted invalid manifest");}catch(IOException e){count++;}}
    static String chars(int n,String s){return String.join("",java.util.Collections.nCopies(n,s));}
    public static void main(String[] args)throws Exception{
        JSONObject image=new JSONObject().put("url","https://cloud.debian.org/images/cloud/trixie/20261217-2695/debian-13-genericcloud-arm64-20261217-2695.qcow2")
            .put("sha512",chars(128,"a")).put("size",339214336);
        JSONObject pkg=new JSONObject().put("filename","example_1_arm64.deb").put("sha256",chars(64,"b"))
            .put("url","https://deb.debian.org/debian/pool/main/e/example/example_1_arm64.deb").put("size",1234);
        JSONObject m=new JSONObject().put("version",1).put("architecture","arm64").put("image",image).put("packages",new JSONArray().put(pkg));
        RuntimeManifest manifest=new RuntimeManifest(m.toString().getBytes(StandardCharsets.UTF_8));ok(manifest.image.size==339214336&&manifest.packageBytes==1234&&manifest.packages.size()==1);
        String path=image.getString("url");image.put("url","https://cloud.debian.org/images/cloud/trixie/latest/debian-13-genericcloud-arm64.qcow2");rejected(m);image.put("url",path);
        String url=pkg.getString("url");pkg.put("url","http://deb.debian.org/debian/pool/main/e/example/example_1_arm64.deb");rejected(m);pkg.put("url",url);
        pkg.put("filename","../example_1_arm64.deb");rejected(m);pkg.put("filename","example_1_arm64.deb");
        m.put("packages",new JSONArray().put(pkg).put(pkg));rejected(m);m.put("packages",new JSONArray().put(pkg));
        pkg.put("fallback_url","https://evil.example/file/"+chars(40,"a"));rejected(m);
        pkg.put("fallback_url","https://snapshot.debian.org/file/"+chars(40,"a"));ok(new RuntimeManifest(m.toString().getBytes(StandardCharsets.UTF_8)).packages.get(0).fallback!=null);
        if(args.length>0){manifest=new RuntimeManifest(Files.readAllBytes(Paths.get(args[0])));System.out.println("Actual manifest: "+manifest.packages.size()+" packages, "+manifest.packageBytes+" bytes");ok(manifest.packages.size()>10);}
        System.out.println("RUNTIME_MANIFEST_TEST_OK "+count);
    }
}
