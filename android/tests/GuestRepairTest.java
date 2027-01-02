package su.accordcode.work;

import org.json.*;
import java.io.*;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.security.MessageDigest;
import java.util.*;

public final class GuestRepairTest {
    private static int checks;
    private static void ok(boolean v){checks++;if(!v)throw new AssertionError("check "+checks);}
    interface Test{void run()throws Exception;}
    static void reject(Test t)throws Exception{try{t.run();throw new AssertionError("expected rejection");}catch(IOException expected){checks++;}}
    static void protocol()throws Exception{
        JSONObject msg=new JSONObject("{\"version\":1,\"status\":\"progress\",\"phase\":\"verifying-packages\",\"done\":3,\"total\":106}");
        ok(GuestProtocol.description(msg).endsWith("3/106"));ok(GuestProtocol.progress(msg)==2);
        msg.put("phase","installing-packages").put("done",32).put("total",100);ok(GuestProtocol.description(msg).endsWith("32%"));
        msg.put("total",106);reject(()->GuestProtocol.progress(msg));msg.put("total",100).put("done",-1);reject(()->GuestProtocol.progress(msg));
        msg.put("phase","arbitrary untrusted output");reject(()->GuestProtocol.description(msg));
        ok(GuestProtocol.failure(new JSONObject().put("code","bundle")).getMessage().contains("integrity"));
        ok(!GuestProtocol.failure(new JSONObject().put("code","attacker text")).getMessage().contains("attacker"));
        String target=String.join("",Collections.nCopies(64,"b"));
        ok(EngineUpgrade.needsSeedRebuild(null,null,target));
        ok(EngineUpgrade.needsSeedRebuild(EngineUpgrade.PREVIOUS_105_SHA,EngineUpgrade.PREVIOUS_105_SHA,target));
        ok(EngineUpgrade.needsSeedRebuild(target,EngineUpgrade.PREVIOUS_SHA,target));
        ok(!EngineUpgrade.needsSeedRebuild(target,target,target));
        ok(!EngineUpgrade.needsSeedRebuild(null,target,target));
        reject(()->EngineUpgrade.needsSeedRebuild(String.join("",Collections.nCopies(64,"c")),target,target));
        ok(EngineUpgrade.trustedPrevious(EngineUpgrade.PREVIOUS_SHA,target));
        ok(EngineUpgrade.trustedPrevious(EngineUpgrade.PREVIOUS_105_SHA,target));
        ok(EngineUpgrade.trustedPrevious(EngineUpgrade.PREVIOUS_107_SHA,target));
        ok(EngineUpgrade.trustedPrevious(EngineUpgrade.PREVIOUS_001_SHA,target));
        ok(EngineUpgrade.trustedPrevious(EngineUpgrade.PREVIOUS_HARNESS_QA_SHA,target));
        ok(EngineUpgrade.trustedPrevious(EngineUpgrade.PREVIOUS_FINAL_QA_SHA,target));
        ok(EngineUpgrade.trustedPrevious(EngineUpgrade.PREVIOUS_DUO_QA_SHA,target));
        ok(EngineUpgrade.trustedPrevious(EngineUpgrade.PREVIOUS_DUO_10018_SHA,target));
        ok(EngineUpgrade.trustedPrevious(EngineUpgrade.PREVIOUS_10020_QA_SHA,target));
        ok(EngineUpgrade.trustedPrevious(EngineUpgrade.PREVIOUS_10027_QA_SHA,target));
        ok(EngineUpgrade.trustedPrevious(EngineUpgrade.PREVIOUS_10030_QA_SHA,target));
        ok(EngineUpgrade.trustedPrevious(EngineUpgrade.PREVIOUS_10035_QA_SHA,target));
        ok(EngineUpgrade.needsSeedRebuild(EngineUpgrade.PREVIOUS_10035_QA_SHA,EngineUpgrade.PREVIOUS_10035_QA_SHA,target));
        ok(EngineUpgrade.isPreviousAttestation(new JSONObject().put("engine_sha256",EngineUpgrade.PREVIOUS_10035_QA_SHA),target,true,false));
        ok(EngineUpgrade.needsSeedRebuild(EngineUpgrade.PREVIOUS_10030_QA_SHA,EngineUpgrade.PREVIOUS_10030_QA_SHA,target));
        ok(EngineUpgrade.needsSeedRebuild(EngineUpgrade.PREVIOUS_DUO_10018_SHA,EngineUpgrade.PREVIOUS_DUO_10018_SHA,target));
        ok(EngineUpgrade.needsSeedRebuild(EngineUpgrade.PREVIOUS_DUO_QA_SHA,EngineUpgrade.PREVIOUS_DUO_QA_SHA,target));
        ok(EngineUpgrade.needsSeedRebuild(EngineUpgrade.PREVIOUS_FINAL_QA_SHA,EngineUpgrade.PREVIOUS_FINAL_QA_SHA,target));
        ok(GuestProtocol.failure(new JSONObject().put("code","port")).getMessage().contains("bootstrap port"));
        ok(!EngineUpgrade.acceptVersion(target,"0.1.8"));
        ok(EngineUpgrade.trustedPrevious(target,target));
        ok(!EngineUpgrade.trustedPrevious("untrusted",target));
        JSONObject attestation=new JSONObject().put("version",1).put("status","progress").put("phase","engine-upgrade-ready").put("engine_sha256",target);
        EngineUpgrade.verifyAttestation(attestation,target);checks++;
        JSONObject oldAttestation=new JSONObject().put("phase","engine-upgrade-ready").put("engine_sha256",EngineUpgrade.PREVIOUS_105_SHA);
        ok(EngineUpgrade.isPreviousAttestation(oldAttestation,target,true,false));
        ok(!EngineUpgrade.isPreviousAttestation(oldAttestation,target,false,false));
        ok(!EngineUpgrade.isPreviousAttestation(oldAttestation,target,true,true));
        ok(!EngineUpgrade.isPreviousAttestation(attestation,target,true,false));
        ok(!EngineUpgrade.isPreviousAttestation(new JSONObject().put("engine_sha256",String.join("",Collections.nCopies(64,"c"))),target,true,false));
        reject(()->EngineUpgrade.verifyAttestation(oldAttestation,target));
        ok(GuestProtocol.description(attestation).contains("Verified engine update"));
        reject(()->EngineUpgrade.verifyAttestation(attestation,EngineUpgrade.PREVIOUS_SHA));
        ok(!EngineUpgrade.acceptVersion(target,"0.1.7")&&EngineUpgrade.acceptVersion(target,"0.0.1"));
        ok(EngineUpgrade.acceptVersion(null,"0.1.7"));
        ok(GuestProtocol.failure(new JSONObject().put("code","upgrade")).getMessage().contains("rollback"));
        byte[] line="{\"version\":1,\"status\":\"ready\"}\n".getBytes(StandardCharsets.UTF_8);
        GuestProtocol.Reader reader=new GuestProtocol.Reader();
        InputStream split=new InputStream(){int at;boolean stopped;public int read()throws IOException{
            if(at==6&&!stopped){stopped=true;throw new SocketTimeoutException();}return at==line.length?-1:line[at++];}};
        ok(reader.next(split)==null);ok("ready".equals(reader.next(split).getString("status")));
        reject(()->new GuestProtocol.Reader().next(new ByteArrayInputStream(new byte[2048])));
        reject(()->new GuestProtocol.Reader().next(new ByteArrayInputStream("{\"version\":2}\n".getBytes(StandardCharsets.UTF_8))));
    }
    static void seed(File dir)throws Exception{
        File pkgA=new File(dir,"a_1_arm64.deb"),pkgB=new File(dir,"b_2_arm64.deb");
        Files.write(pkgA.toPath(),"fake package a".getBytes(StandardCharsets.UTF_8));Files.write(pkgB.toPath(),"fake package b".getBytes(StandardCharsets.UTF_8));
        LinkedHashMap<String,File> packages=new LinkedHashMap<>();packages.put(pkgA.getName(),pkgA);packages.put(pkgB.getName(),pkgB);
        JSONArray entries=new JSONArray();
        for(File f:packages.values())entries.put(new JSONObject().put("filename",f.getName()).put("url","https://deb.debian.org/debian/pool/main/"+f.getName())
            .put("size",f.length()).put("sha256",RuntimeFiles.digest(f,"SHA-256")));
        String fakeHash=String.join("",Collections.nCopies(128,"a"));
        JSONObject manifest=new JSONObject().put("version",1).put("architecture","arm64").put("image",new JSONObject()
            .put("url","https://cloud.debian.org/images/cloud/trixie/20261217-2695/debian-13-genericcloud-arm64-20261217-2695.qcow2")
            .put("sha512",fakeHash).put("size",12345)).put("packages",entries);
        File tar=new File(dir,"debian-packages.tar");PackageTar.create(tar,packages,(a,b)->{});
        RuntimeManifest parsed=new RuntimeManifest(manifest.toString().getBytes(StandardCharsets.UTF_8));
        SeedPackageVerifier.verify(tar,parsed,(a,b)->{});checks++;
        LinkedHashMap<String,File> files=new LinkedHashMap<>();Map<String,Long> limits=new LinkedHashMap<>(), targetLimits=new LinkedHashMap<>();
        for(String n:new String[]{"user-data","meta-data","provision.sh","accordcode-embedded.service","bootstrap.py","engine.sha256","accordcode-linux-aarch64","debian-packages.json"}){
            File f=new File(dir,n);Files.write(f.toPath(),(n.equals("debian-packages.json")?manifest.toString():n).getBytes(StandardCharsets.UTF_8));files.put(n,f);limits.put(n,65536L);
        }
        files.put(tar.getName(),tar);limits.put(tar.getName(),1048576L);
        File seed=new File(dir,"seed.img");Cidata.create(seed,files);
        Map<String,File> out=new LinkedHashMap<>();for(String n:files.keySet())out.put(n,new File(dir,"recovered-"+n));
        SeedReader.extract(seed,out,limits,(a,b)->{});for(String n:files.keySet())ok(Arrays.equals(Files.readAllBytes(files.get(n).toPath()),Files.readAllBytes(out.get(n).toPath())));
        SeedPackageVerifier.verify(out.get(tar.getName()),parsed,(a,b)->{});checks++;
        // Corrupted package byte must fail against the bundled signed pins.
        try(RandomAccessFile f=new RandomAccessFile(out.get(tar.getName()),"rw")){f.seek(512);f.write(9);}
        reject(()->SeedPackageVerifier.verify(out.get(tar.getName()),parsed,(a,b)->{}));
        // Inconsistent mirrored FAT must be rejected and not mounted.
        try(RandomAccessFile f=new RandomAccessFile(seed,"rw")){f.seek(512+4);f.write(9);}
        reject(()->SeedReader.extract(seed,out,limits,(a,b)->{}));
        // Root long-name corruption fails closed.
        Cidata.create(seed,files);
        try(RandomAccessFile f=new RandomAccessFile(seed,"rw")){f.seek((long)Cidata.ROOT*512+32+13);int v=f.read();f.seek(f.getFilePointer()-1);f.write(v^1);}
        reject(()->SeedReader.extract(seed,out,limits,(a,b)->{}));
        // Rebuilt verified seed accepts original package/archive data.
        Cidata.create(seed,files);SeedReader.extract(seed,Collections.emptyMap(),limits,(a,b)->{});checks++;
    }
    static void harness(File dir)throws Exception{
        Map<String,File> files=new LinkedHashMap<>();Map<String,Long> required=new LinkedHashMap<>();
        File base=new File(dir,"meta-data");Files.write(base.toPath(),new byte[]{1});files.put("meta-data",base);required.put("meta-data",4096L);
        File seed=new File(dir,"harness-seed.img");
        Cidata.create(seed,files);SeedReader.extract(seed,Collections.emptyMap(),required,HarnessSeed.limits(),(a,b)->{});checks++;
        StringBuilder sums=new StringBuilder();
        for(String name:new String[]{"harness.py","harness_pty.py"}){
            File f=new File(dir,name);Files.write(f.toPath(),name.getBytes(StandardCharsets.US_ASCII));
            files.put(name,f);sums.append(RuntimeFiles.digest(f,"SHA-256")).append("  ").append(name).append("\n");
        }
        File manifest=new File(dir,"harness.sha256");Files.write(manifest.toPath(),sums.toString().getBytes(StandardCharsets.US_ASCII));files.put("harness.sha256",manifest);
        HarnessSeed.verify(files);checks++;
        Cidata.create(seed,files);SeedReader.extract(seed,Collections.emptyMap(),required,HarnessSeed.limits(),(a,b)->{});checks++;
        List<Map<String,Long>> groups=Arrays.asList(HarnessSeed.limits(),Collections.singletonMap("network-config",4096L));
        SeedReader.extract(seed,Collections.emptyMap(),required,groups,(a,b)->{});checks++;
        File net=new File(dir,"network-config");Files.write(net.toPath(),new byte[]{1});files.put("network-config",net);
        Cidata.create(seed,files);SeedReader.extract(seed,Collections.emptyMap(),required,groups,(a,b)->{});checks++;
        Map<String,File> networkOnly=new LinkedHashMap<>();networkOnly.put("meta-data",base);networkOnly.put("network-config",net);
        Cidata.create(seed,networkOnly);SeedReader.extract(seed,Collections.emptyMap(),required,groups,(a,b)->{});checks++;
        files.remove("network-config");
        Files.write(files.get("harness.py").toPath(),new byte[]{2});reject(()->HarnessSeed.verify(files));
        files.remove("harness.py");Cidata.create(seed,files);reject(()->SeedReader.extract(seed,Collections.emptyMap(),required,HarnessSeed.limits(),(a,b)->{}));
    }
    public static void main(String[] args)throws Exception{
        protocol();seed(new File(args[0]));harness(new File(args[0]));System.out.println("GUEST_REPAIR_TEST_OK "+checks);
    }
}
