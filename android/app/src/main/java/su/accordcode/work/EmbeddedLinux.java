package su.accordcode.work;

import android.content.Context;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.os.Build;
import android.os.StatFs;
import android.content.SharedPreferences;
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.SecureRandom;
import java.util.*;
import java.util.concurrent.TimeUnit;
import org.json.JSONObject;

/** App-private VM lifecycle. No downloaded executable is ever run on the Android host. */
final class EmbeddedLinux {
    static final String LOCAL_ID="embedded-linux";
    static final String PROJECT="workspace";
    static final long MAX_IMAGE=900*1024*1024L;
    static final long MAX_ENGINE=64*1024*1024L;
    private static final String[] GUEST={"user-data","provision.sh","accordcode-embedded.service","bootstrap.py"};
    private static final SecureRandom RNG=new SecureRandom();
    private static EmbeddedLinux instance;
    static synchronized EmbeddedLinux get(Context c){if(instance==null)instance=new EmbeddedLinux(c.getApplicationContext());return instance;}
    final Context context;final File root, disk,seed,nativeDir,data,socket,qmpSocket;
    volatile String status="Linux is stopped.";
    volatile int percent=-1;
    volatile boolean busy,ready,stopping;
    volatile String token;
    private volatile Process qemu;
    private volatile LocalSocket bootstrap;
    private EmbeddedLinux(Context c){
        context=c;root=new File(c.getFilesDir(),"linux");disk=new File(root,"disk.qcow2");seed=new File(root,"seed.img");
        nativeDir=new File(c.getApplicationInfo().nativeLibraryDir);data=new File(root,"qemu-data");
        socket=new File(c.getFilesDir(),"boot.sock");qmpSocket=new File(c.getFilesDir(),"qmp.sock");
    }
    boolean available(){
        if(!(Arrays.asList(Build.SUPPORTED_ABIS).contains("arm64-v8a")||Arrays.asList(Build.SUPPORTED_ABIS).contains("x86_64"))||
            !new File(nativeDir,"libaccordqemu.so").canExecute()||!new File(nativeDir,"libaccordqemuimg.so").canExecute())return false;
        try(InputStream i=context.getAssets().open("qemu-data/edk2-aarch64-code.fd");InputStream j=context.getAssets().open("embedded-guest/user-data")){return i.read()!=-1&&j.read()!=-1;}
        catch(IOException e){return false;}
    }
    boolean installed(){return disk.isFile()&&seed.isFile();}
    static String secret(){byte[] b=new byte[32];RNG.nextBytes(b);return RuntimeFiles.hex(b);}
    private void cancelled()throws IOException{if(stopping||Thread.currentThread().isInterrupted())throw new IOException("Linux setup cancelled.");}
    private void report(String state,int amount){status=state;percent=amount;}
    private RuntimeFiles.Progress progress(String label){
        return (done,total)->{cancelled();report(label+" · "+(done/1048576)+" MiB"+(total>0?" / "+(total/1048576)+" MiB":""),total>0?(int)(done*100/total):-1);};
    }
    synchronized boolean start(Runnable ended){
        if(busy||ready)return false;
        if(!available()){status="Embedded runtime is missing from this APK or unsupported by this phone.";return false;}
        busy=true;ready=false;stopping=false;token=null;report("Preparing Linux…",-1);
        Thread t=new Thread(()->{try{setup();boot();report("Linux stopped.",-1);}
            catch(Exception e){report(stopping?"Linux stopped.":safeError(e),-1);}
            finally{if(stopping){Process running=qemu;if(running!=null&&running.isAlive())try{running.waitFor(24,TimeUnit.SECONDS);}catch(InterruptedException ignored){}}stopProcess();qemu=null;bootstrap=null;busy=false;ready=false;token=null;ended.run();}},"accordcode-linux");
        t.start();return true;
    }
    private static String safeError(Exception e){
        // Exception messages from filesystem/guest/HTTP may contain private paths or arbitrary text.
        if(e instanceof UnknownHostException)return "Download failed: DNS could not resolve the Linux download server. Check Internet access and retry.";
        if(e instanceof SocketTimeoutException)return "Download or Linux setup timed out. Check Internet access and retry.";
        String m=e.getMessage();
        if(m!=null&&(m.startsWith("Download ")||m.startsWith("Missing trusted")||m.startsWith("Ambiguous artifact")||m.startsWith("Linux needs")||m.startsWith("Linux failed")||m.startsWith("Guest did not")||m.startsWith("Local port")||m.startsWith("Secure Linux keyring")))return m;
        return "Linux setup failed ("+e.getClass().getSimpleName()+"). Retry without deleting projects.";
    }
    synchronized void stop(){
        if(stopping)return;stopping=true;report("Stopping Linux safely…",-1);
        LocalSocket s=bootstrap;if(s!=null){try{s.close();}catch(IOException ignored){}}
        // The boot thread owns cleanup. Request ACPI powerdown while VM is still running.
        Process p=qemu;
        if(p!=null&&p.isAlive()){
            try(LocalSocket qmp=new LocalSocket()){
                qmp.connect(new LocalSocketAddress(qmpSocket.getAbsolutePath(),LocalSocketAddress.Namespace.FILESYSTEM));qmp.setSoTimeout(3000);
                InputStream in=qmp.getInputStream();OutputStream out=qmp.getOutputStream();
                qmpMessage(in);
                out.write("{\"execute\":\"qmp_capabilities\"}\n".getBytes(StandardCharsets.UTF_8));out.flush();qmpReply(in);
                out.write("{\"execute\":\"system_powerdown\"}\n".getBytes(StandardCharsets.UTF_8));out.flush();qmpReply(in);
                p.waitFor(20,TimeUnit.SECONDS);
            }catch(Exception ignored){}
            if(p.isAlive()){report("Linux did not respond to shutdown; stopping VM.",-1);stopProcess();}
        }
    }
    private JSONObject qmpMessage(InputStream in)throws Exception{
        ByteArrayOutputStream bytes=new ByteArrayOutputStream();
        for(int n;(n=in.read())!=-1;){if(n=='\n')return new JSONObject(new String(bytes.toByteArray(),StandardCharsets.UTF_8));
            if(bytes.size()>16384)throw new IOException("Invalid QMP reply");bytes.write(n);}
        throw new EOFException();
    }
    private void qmpReply(InputStream in)throws Exception{
        for(int i=0;i<12;i++){JSONObject reply=qmpMessage(in);if(reply.has("return"))return;if(reply.has("error"))throw new IOException("QMP command failed");}
        throw new IOException("No QMP reply");
    }
    private void stopProcess(){
        LocalSocket s=bootstrap;if(s!=null){try{s.close();}catch(IOException ignored){}}
        Process p=qemu;if(p!=null){p.destroy();try{if(!p.waitFor(4,TimeUnit.SECONDS))p.destroyForcibly();}catch(InterruptedException e){p.destroyForcibly();Thread.currentThread().interrupt();}}
        ready=false;
    }
    private String keyring()throws Exception{
        SharedPreferences prefs=context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE);
        Endpoint endpoint=Endpoint.parse(ConnectionPolicy.LOCAL_ORIGIN);
        String stored=prefs.getString("keyring",null);
        if(stored!=null){try{return Vault.decrypt("embedded-keyring",endpoint,new JSONObject(stored));}
            catch(Exception e){throw new IOException("Secure Linux keyring is unavailable. Existing disk was preserved.");}}
        if(disk.isFile())throw new IOException("Secure Linux keyring missing. Existing disk was preserved.");
        String generated=secret();String encoded=Vault.encrypt("embedded-keyring",endpoint,generated).toString();
        if(!prefs.edit().putString("keyring",encoded).commit())throw new IOException("Secure Linux keyring could not be saved.");return generated;
    }
    private void mkdir(File d)throws IOException{if(!d.isDirectory()&&!d.mkdirs())throw new IOException("Could not create directory");}
    private ProcessBuilder command(String bin,String... args){
        ArrayList<String> cmd=new ArrayList<>();cmd.add(new File(nativeDir,bin).getAbsolutePath());Collections.addAll(cmd,args);
        ProcessBuilder builder=new ProcessBuilder(cmd);builder.directory(root);
        builder.environment().put("LD_LIBRARY_PATH",nativeDir.getAbsolutePath());builder.environment().put("HOME",root.getAbsolutePath());builder.environment().put("TMPDIR",root.getAbsolutePath());
        builder.redirectErrorStream(true);return builder;
    }
    private void drain(Process p){Thread t=new Thread(()->{try(InputStream in=p.getInputStream()){byte[] b=new byte[8192];while(in.read(b)!=-1){}}catch(IOException ignored){}},"linux-output");t.setDaemon(true);t.start();}
    private void resize(File f)throws Exception{
        Process p=command("libaccordqemuimg.so","resize","-f","qcow2",f.getAbsolutePath(),"8G").start();drain(p);
        if(!p.waitFor(60,TimeUnit.SECONDS)||p.exitValue()!=0){p.destroyForcibly();throw new IOException("Linux failed to prepare its virtual disk.");}
    }
    private void copyAsset(String src,File dst)throws IOException{
        String[] files=context.getAssets().list(src);
        if(files!=null&&files.length>0){mkdir(dst);for(String f:files){cancelled();copyAsset(src+"/"+f,new File(dst,f));}return;}
        try(InputStream in=context.getAssets().open(src);FileOutputStream out=new FileOutputStream(dst)){byte[] b=new byte[65536];for(int n;(n=in.read(b))!=-1;){cancelled();out.write(b,0,n);}}
    }
    private void write(File file,String value)throws IOException{try(FileOutputStream out=new FileOutputStream(file)){out.write(value.getBytes(StandardCharsets.UTF_8));out.getFD().sync();}}
    private void setup()throws Exception{
        mkdir(root);keyring();cancelled();
        report("Preparing built-in virtual machine…",-1);copyAsset("qemu-data",data);
        if(disk.isFile()){
            if(!seed.isFile())throw new IOException("Linux failed: bootstrap seed is missing. Existing disk was preserved.");
            return;
        }
        // A sparse 8GiB virtual disk grows on demand; initial install still requires safe headroom.
        if(new StatFs(root.getPath()).getAvailableBytes()<2L*1024*1024*1024)throw new IOException("Linux needs at least 2 GiB free space to install.");
        File base=new File(root,"base.qcow2"), archive=new File(root,"engine.tar.gz"),stage=new File(root,"seed-staging");
        report("Verifying Debian download…",-1);
        String imageHash=RuntimeFiles.checksum(RuntimeFiles.manifest(RuntimeFiles.DEBIAN+"SHA512SUMS"),RuntimeFiles.IMAGE,128);
        RuntimeFiles.download(RuntimeFiles.DEBIAN+RuntimeFiles.IMAGE,base,"SHA-512",imageHash,MAX_IMAGE,progress("Downloading Debian"));
        cancelled();report("Verifying AccordCode release…",-1);mkdir(stage);
        File engine=new File(stage,"accordcode-linux-aarch64");
        boolean packaged=Arrays.asList(context.getAssets().list("embedded-guest")).contains(engine.getName());
        if(packaged){
            copyAsset("embedded-guest/"+engine.getName(),engine);
            File packagedSums=new File(stage,"packaged.sha256");
            copyAsset("embedded-guest/engine.sha256",packagedSums);
            String expected=RuntimeFiles.checksum(new String(Files.readAllBytes(packagedSums.toPath()),StandardCharsets.US_ASCII),engine.getName(),64);
            if(!RuntimeFiles.digest(engine,"SHA-256").equals(expected))throw new IOException("Download checksum mismatch.");
            packagedSums.delete();
        }else{
            String releaseHash=RuntimeFiles.checksum(RuntimeFiles.manifest(RuntimeFiles.RELEASE+RuntimeFiles.MANIFEST),RuntimeFiles.ENGINE,64);
            RuntimeFiles.download(RuntimeFiles.RELEASE+RuntimeFiles.ENGINE,archive,"SHA-256",releaseHash,MAX_ENGINE,progress("Downloading AccordCode"));
            RuntimeFiles.extractEngine(archive,engine);
        }
        cancelled();report("Preparing first boot…",-1);
        Map<String,File> inputs=new LinkedHashMap<>();
        for(String name:GUEST){File f=new File(stage,name);copyAsset("embedded-guest/"+name,f);inputs.put(name,f);}
        SharedPreferences prefs=context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE);
        String id=prefs.getString("instance-id",null);
        if(id==null){id=UUID.randomUUID().toString();if(!prefs.edit().putString("instance-id",id).commit())throw new IOException("Cannot save VM identity.");}
        File metadata=new File(stage,"meta-data");write(metadata,"instance-id: "+id+"\nlocal-hostname: accordcode\n");inputs.put("meta-data",metadata);
        File sums=new File(stage,"engine.sha256");write(sums,RuntimeFiles.digest(engine,"SHA-256")+"  accordcode-linux-aarch64\n");inputs.put("engine.sha256",sums);inputs.put(engine.getName(),engine);
        File tempSeed=new File(root,"seed.partial");Cidata.create(tempSeed,inputs);RuntimeFiles.replace(tempSeed,seed);
        cancelled();File tempDisk=new File(root,"disk.partial");
        Files.copy(base.toPath(),tempDisk.toPath(),java.nio.file.StandardCopyOption.REPLACE_EXISTING);
        resize(tempDisk);cancelled();RuntimeFiles.replace(tempDisk,disk);
        // Retain only mutable disk and seed; no plaintext credentials were inserted in either.
        base.delete();archive.delete();for(File f:stage.listFiles())f.delete();stage.delete();
    }
    private JSONObject readMessage(InputStream in)throws Exception{
        ByteArrayOutputStream out=new ByteArrayOutputStream();
        for(int n;(n=in.read())!=-1;){if(n=='\n'){JSONObject m=new JSONObject(new String(out.toByteArray(),StandardCharsets.UTF_8));if(m.optInt("version")!=1)throw new IOException("Guest protocol version mismatch.");return m;}if(out.size()>=1024)throw new IOException("Invalid guest reply.");out.write(n);}
        throw new IOException("Guest bootstrap closed.");
    }
    private void writeResolver() throws IOException {
        // Relocated packaged libslirp reads ./resolv.conf from the private
        // QEMU working directory. Use only the currently active network's
        // advertised resolvers, never replace them with an arbitrary service.
        LinkedHashSet<String> addresses=new LinkedHashSet<>();
        ConnectivityManager manager=context.getSystemService(ConnectivityManager.class);
        if(manager!=null){
            Network network=manager.getActiveNetwork();
            LinkProperties properties=network==null?null:manager.getLinkProperties(network);
            if(properties!=null)for(InetAddress address:properties.getDnsServers()){
                String host=address.getHostAddress();
                if(!address.isAnyLocalAddress()&&!address.isMulticastAddress()&&!address.isLinkLocalAddress()&&!address.isLoopbackAddress()&&!host.contains("%"))addresses.add(host);
                if(addresses.size()>=4)break;
            }
        }
        StringBuilder text=new StringBuilder("# Active Android network resolvers\n");
        for(String address:addresses)text.append("nameserver ").append(address).append("\n");
        write(new File(root,"resolv.conf"),text.toString());
    }
    private void boot()throws Exception{
        cancelled();report("Starting Debian…",-1);
        writeResolver();
        try(ServerSocket probe=new ServerSocket()){probe.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"),8787));}
        catch(IOException e){throw new IOException("Local port 8787 is already occupied. Stop the other Linux engine first.");}
        if((socket.exists()&&!socket.delete())||(qmpSocket.exists()&&!qmpSocket.delete()))throw new IOException("Linux failed to remove stale bootstrap socket.");
        String password=keyring();String bootToken=secret();
        android.app.ActivityManager am=(android.app.ActivityManager)context.getSystemService(Context.ACTIVITY_SERVICE);
        android.app.ActivityManager.MemoryInfo memory=new android.app.ActivityManager.MemoryInfo();am.getMemoryInfo(memory);
        String guestMemory=memory.totalMem>=6L*1024*1024*1024?"1536":memory.totalMem>=3L*1024*1024*1024?"1024":"768";
        qemu=command("libaccordqemu.so","-machine","virt","-accel","tcg,split-wx=on","-cpu","max","-smp","2","-m",guestMemory,"-nodefaults","-nographic","-no-reboot",
            "-L",data.getAbsolutePath(),"-bios",new File(data,"edk2-aarch64-code.fd").getAbsolutePath(),
            "-drive","if=none,format=qcow2,id=root,file="+disk.getAbsolutePath(),"-device","virtio-blk-device,drive=root",
            "-drive","if=none,format=raw,readonly=on,id=seed,file="+seed.getAbsolutePath(),"-device","virtio-blk-device,drive=seed",
            "-netdev","user,id=n0,hostfwd=tcp:127.0.0.1:8787-:8788","-device","virtio-net-device,netdev=n0",
            "-chardev","socket,id=bootstrap,path="+socket.getAbsolutePath()+",server=on,wait=off","-device","virtio-serial-device",
            "-device","virtserialport,chardev=bootstrap,name=accordcode.bootstrap","-serial","none","-monitor","none","-qmp","unix:"+qmpSocket.getAbsolutePath()+",server=on,wait=off").start();
        drain(qemu);
        long deadline=System.currentTimeMillis()+20*60*1000L;
        LocalSocket s=null;
        while(System.currentTimeMillis()<deadline){cancelled();if(!qemu.isAlive())throw new IOException("Linux failed to boot.");
            try{s=new LocalSocket();s.connect(new LocalSocketAddress(socket.getAbsolutePath(),LocalSocketAddress.Namespace.FILESYSTEM));break;}catch(IOException e){if(s!=null)s.close();s=null;Thread.sleep(1000);}
        }
        if(s==null)throw new IOException("Guest did not open its bootstrap channel.");
        bootstrap=s;s.setSoTimeout(1200000);InputStream in=s.getInputStream();OutputStream out=s.getOutputStream();
        report("Installing Linux environment · first boot can take several minutes",-1);
        JSONObject m=readMessage(in);if(!"ready".equals(m.optString("status")))throw new IOException("Guest did not become ready.");
        cancelled();JSONObject request=new JSONObject().put("version",1).put("token",bootToken).put("keyring",password).put("project",PROJECT);
        out.write((request.toString()+"\n").getBytes(StandardCharsets.UTF_8));out.flush();password=null;
        for(int duplicate=0;duplicate<40;duplicate++){m=readMessage(in);if(!"ready".equals(m.optString("status")))break;}if(!"accepted".equals(m.optString("status")))throw new IOException("Guest did not accept its bootstrap credentials.");
        m=readMessage(in);if(!"running".equals(m.optString("status")))throw new IOException("Linux failed to start AccordCode.");
        report("Checking local engine…",-1);
        ApiClient api=new ApiClient(Endpoint.parse(ConnectionPolicy.LOCAL_ORIGIN));boolean verified=false;
        for(int tries=0;tries<15&&!verified;tries++){cancelled();try{api.verifyServer();JSONObject me=api.get("/devices/me",bootToken);verified="approved".equals(me.optString("status"))&&"admin".equals(me.optString("role"));}catch(Exception ignored){}if(!verified)Thread.sleep(1000);}
        if(!verified)throw new IOException("Linux failed its authenticated health check.");
        cancelled();token=bootToken;ready=true;busy=false;report("Linux is ready.",100);
        while(qemu.isAlive())Thread.sleep(1000);
    }
}
