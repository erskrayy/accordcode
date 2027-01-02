package su.accordcode.work;

import android.content.Context;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.os.Build;
import android.os.StatFs;
import android.os.PowerManager;
import android.os.SystemClock;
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
    private static final String[] LEGACY_GUEST={"user-data","provision.sh","accordcode-embedded.service","bootstrap.py"};
    private static final String[] GUEST={"user-data","provision.sh","accordcode-embedded.service","bootstrap.py","harness.py","harness_pty.py","harness.sha256","network-config"};
    private static final SecureRandom RNG=new SecureRandom();
    private static final int GRACEFUL_SHUTDOWN_SECONDS=60;
    private static EmbeddedLinux instance;
    static synchronized EmbeddedLinux get(Context c){if(instance==null)instance=new EmbeddedLinux(c.getApplicationContext());return instance;}
    final Context context;final File root, disk,seed,nativeDir,data,socket,qmpSocket;
    volatile String status="Linux is stopped.";
    volatile int percent=-1;
    volatile boolean busy,ready,stopping;
    volatile String token;
    final HarnessJobs harnessJobs;
    private volatile Process qemu;
    private volatile LinuxFailure.Stage stage=LinuxFailure.Stage.STORAGE;
    private volatile long attemptAt,stageAt;
    private volatile LinuxFailure.Stage timeoutStage;
    private volatile Thread worker;
    private volatile PinnedDownload.Transfer downloads;
    private boolean forcedStop;
    private volatile LocalSocket bootstrap;
    private volatile AndroidDnsRelay dnsRelay;
    private volatile PowerManager.WakeLock setupWakeLock;
    private volatile boolean initialSetup,repairRequested,guestPhaseReceived;
    private String targetEngine,expectedBootstrap;
    private boolean upgradePending,upgradeAttested,previousAttestationSeen;
    private volatile String bootConsolePhase;
    private volatile long bootConsoleAt;
    private volatile String bootConsoleError;
    private volatile BootDiagnostics bootDiagnostics;
    private volatile EarlyKernelLog earlyKernelLog;
    private File earlyKernelFile(){return new File(root,"boot-kernel.log");}
    private File bootDiagnosticsFile(){return new File(root,"boot-diagnostics.txt");}
    boolean hasBootDiagnostics(){return bootDiagnosticsFile().isFile();}
    String bootDiagnosticsText(){
        String trace;try{trace=BootDiagnostics.read(bootDiagnosticsFile());}catch(IOException e){return "No Linux boot diagnostics available.";}
        try{String kernel=EarlyKernelLog.read(earlyKernelFile());if(!kernel.isEmpty())trace+="\nFiltered early kernel console:\n"+kernel;}catch(IOException ignored){}
        return trace;
    }
    private void bootEvent(Enum<?> e){BootDiagnostics d=bootDiagnostics;if(d!=null)d.event(e,SystemClock.elapsedRealtime());}
    /** Called only by the bounded console milestone detector, never raw output. */
    void reportBootConsole(String stage){
        // Fixed fatal kernel/virtio observations are useful even if an earlier
        // structured phase was received. Never let ordinary serial milestones
        // replace authoritative guest protocol progress.
        String text;
        switch(stage){
            case "firmware":text="Starting virtual firmware";break;
            case "loader":text="Debian EFI kernel loader starting";break;
            case "kernel":text="Debian kernel starting";break;
            case "root":text="Debian root filesystem mounted";break;
            case "systemd":text="Debian system services starting";break;
            case "cloud-init":text="Debian cloud-init";break;
            case "cloud-init-local":text="Debian local setup";break;
            case "cloud-init-network":text="Debian network setup";break;
            case "cloud-init-config":text="Debian user setup";break;
            case "cloud-init-final":text="Debian final setup";break;
            case "provisioning":text="Debian provisioning service starting";break;
            case "panic":bootConsoleError="Debian kernel reported a boot failure";return;
            case "rootfs":bootConsoleError="Debian kernel could not mount its root filesystem";return;
            case "vm-error":bootConsoleError="QEMU reported a virtual machine startup error";return;
            case "port":bootConsoleError="Debian could not open its private bootstrap port";return;
            case "storage":bootConsoleError="insufficient storage reported during guest boot";return;
            default:return;
        }
        if(guestPhaseReceived)return;
        if(!text.equals(bootConsolePhase)){bootConsolePhase=text;bootConsoleAt=SystemClock.elapsedRealtime();}
    }
    private File repairAttestationMarker(){return new File(root,"bootstrap-repair-pending.sha256");}
    private RepairAttestation readRepairAttestation()throws IOException{
        File f=repairAttestationMarker();if(!f.isFile())return null;
        if(f.length()!=130)throw new IOException("Linux failed: invalid pending bootstrap repair; existing disk preserved.");
        return RepairAttestation.parse(new String(Files.readAllBytes(f.toPath()),StandardCharsets.US_ASCII));
    }
    private void writeRepairAttestation(String engine,String bootstrap)throws IOException{
        File part=new File(root,"bootstrap-repair-pending.partial");
        write(part,new RepairAttestation(engine,bootstrap).encode());RuntimeFiles.replace(part,repairAttestationMarker());
    }
    private File readyMarker(){return new File(root,"guest-ready-v3");}
    private File seedMarker(){return new File(root,"seed-v3.sha256");}
    private File fastBootSeedMarker(){return new File(root,"seed-fastboot-v1.sha256");}
    private File seedBackup(){return new File(root,"seed-before-v3.img");}
    private File upgradeBackup(){return new File(root,"seed-before-engine-upgrade.img");}
    private File upgradeMarker(){return new File(root,"engine-upgrade-pending.sha256");}
    private File seededEngineMarker(){return new File(root,"seed-engine.sha256");}
    private File readyEngineMarker(){return new File(root,"ready-engine.sha256");}
    private File seededSupportMarker(){return new File(root,"seed-support-v1.sha256");}
    private String readHashMarker(File f)throws IOException{
        if(!f.isFile())return null;
        if(f.length()>128)throw new IOException("Linux failed: invalid engine upgrade state; existing disk preserved.");
        String h=new String(Files.readAllBytes(f.toPath()),StandardCharsets.US_ASCII).trim();
        if(!h.matches("[0-9a-f]{64}"))throw new IOException("Linux failed: invalid engine upgrade state; existing disk preserved.");
        return h;
    }
    private void writeHashMarker(File f,String h)throws IOException{
        File part=new File(root,f.getName()+".partial");
        write(part,h+"\n");RuntimeFiles.replace(part,f);
    }
    private String bundledEngineHash()throws IOException{
        try(InputStream in=context.getAssets().open("embedded-guest/engine.sha256")){
            ByteArrayOutputStream data=new ByteArrayOutputStream();byte[] b=new byte[256];
            for(int n;(n=in.read(b))!=-1;){if(data.size()+n>4096)throw new IOException("Linux failed: invalid bundled engine checksum.");data.write(b,0,n);}
            return RuntimeFiles.checksum(data.toString("US-ASCII"),"accordcode-linux-aarch64",64);
        }
    }
    private String bundledBootstrapHash()throws Exception{
        java.security.MessageDigest digest=java.security.MessageDigest.getInstance("SHA-256");
        try(InputStream in=context.getAssets().open("embedded-guest/bootstrap.py")){
            byte[] buffer=new byte[8192];int total=0;
            for(int n;(n=in.read(buffer))!=-1;){total+=n;if(total>1024*1024)throw new IOException("Linux failed: invalid bundled bootstrap size.");digest.update(buffer,0,n);}
        }
        return RuntimeFiles.hex(digest.digest());
    }
    private String bundledSupportHash()throws IOException{
        return SeedSupportHash.compute(GUEST,name->context.getAssets().open("embedded-guest/"+name));
    }
    private boolean supportChanged()throws IOException{
        return SeedSupportHash.changed(readHashMarker(seededSupportMarker()),bundledSupportHash());
    }
    private boolean requiresEngineSetup(){
        if(existingLegacy())return false;
        try{return repairAttestationMarker().isFile()||upgradeMarker().isFile()||!fastBootSeedMarker().isFile()||supportChanged()||!bundledEngineHash().equals(readHashMarker(readyEngineMarker()));}
        catch(IOException failure){return true;}
    }
    boolean setupActive(){return initialSetup&&busy&&!ready&&!stopping;}
    boolean canRepair(){return installed()&&!existingLegacy()&&!busy&&!ready&&!stopping;}
    synchronized boolean requestRepair(){if(!canRepair())return false;repairRequested=true;return true;}
    private void keepSetupAwake(){
        if(!initialSetup)return;
        try{PowerManager manager=context.getSystemService(PowerManager.class);if(manager==null)return;
            PowerManager.WakeLock lock=manager.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK,"AccordCode:LinuxSetup");
            lock.setReferenceCounted(false);lock.acquire(LinuxBootBudget.SETUP_TOTAL);setupWakeLock=lock;
        }catch(RuntimeException ignored){}
    }
    private void releaseSetupWakeLock(){
        PowerManager.WakeLock lock=setupWakeLock;setupWakeLock=null;
        if(lock!=null)try{if(lock.isHeld())lock.release();}catch(RuntimeException ignored){}
    }
    private EmbeddedLinux(Context c){
        // The journal lives outside backups and the Linux disk; resetting the VM never
        // clears its unresolved operations. Use a directory fd for durable rename on Android.
        harnessJobs=new HarnessJobs(c.getNoBackupFilesDir(),dir->{
            try{
                java.io.FileDescriptor fd=android.system.Os.open(dir.getAbsolutePath(),
                    android.system.OsConstants.O_RDONLY,0);
                try{
                    if(!android.system.OsConstants.S_ISDIR(android.system.Os.fstat(fd).st_mode))
                        throw new IOException("Invalid installer journal directory");
                    android.system.Os.fsync(fd);
                }finally{android.system.Os.close(fd);}
            }catch(android.system.ErrnoException e){throw new IOException("Cannot sync installer journal",e);}
        });
        context=c;root=new File(c.getFilesDir(),"linux");disk=new File(root,"disk.qcow2");seed=new File(root,"seed.img");
        nativeDir=new File(c.getApplicationInfo().nativeLibraryDir);data=new File(root,"qemu-data");
        socket=new File(c.getFilesDir(),"boot.sock");qmpSocket=new File(c.getFilesDir(),"qmp.sock");
        String saved=StartupPrefs.string(c.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).getAll(),"last-safe-failure",null);if(saved!=null&&!saved.isEmpty())status=saved;
    }
    boolean available(){
        if(!(Arrays.asList(Build.SUPPORTED_ABIS).contains("arm64-v8a")||Arrays.asList(Build.SUPPORTED_ABIS).contains("x86_64"))||
            !new File(nativeDir,"libaccordqemu.so").canExecute()||!new File(nativeDir,"libaccordqemuimg.so").canExecute())return false;
        try(InputStream i=context.getAssets().open("qemu-data/edk2-aarch64-code.fd");InputStream j=context.getAssets().open("embedded-guest/user-data")){
            if(i.read()==-1||j.read()==-1)return false;
            if(disk.isFile())return true; // Do not block previously installed environments because a new seed is missing.
            runtimeManifest();
            try(InputStream engine=context.getAssets().open("embedded-guest/accordcode-linux-aarch64");InputStream sums=context.getAssets().open("embedded-guest/engine.sha256")){return engine.read()!=-1&&sums.read()!=-1;}
        }catch(Exception e){return false;}
    }
    boolean installed(){return disk.isFile()&&seed.isFile();}
    boolean autoStartEnabled(){
        return LinuxServicePolicy.defaultAutoStart(readyMarker().isFile(),context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).getAll());
    }
    boolean setAutoStartEnabled(boolean enabled){return context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).edit().putBoolean("auto-start",enabled).commit();}
    synchronized boolean canAutoStart(){
        return LinuxServicePolicy.canAutoStart(installed(),readyMarker().isFile(),autoStartEnabled(),
            busy||ready||stopping,context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).contains("last-safe-failure"))&&available();
    }
    boolean existingLegacy(){return disk.isFile()&&!new File(root,"runtime-v2").isFile();}
    private RuntimeManifest runtimeManifest()throws Exception{
        try(InputStream in=context.getAssets().open(RuntimeManifest.ASSET)){return RuntimeManifest.read(in);}
    }
    private PreparedImage preparedImage(RuntimeManifest manifest,String engine)throws IOException{
        String[] entries=context.getAssets().list("embedded-guest");
        if(entries==null||!Arrays.asList(entries).contains("fast-image.manifest"))return null;
        try(InputStream stream=context.getAssets().open(PreparedImage.MANIFEST)){
            return PreparedImage.parse(stream,manifest.image.hash,engine,RuntimeManifest.MAX_IMAGE);
        }
    }
    private void stagePreparedImage(File base,PreparedImage image)throws Exception{
        if(base.isFile()&&base.length()==image.size&&hash(base,"SHA-512").equals(image.sha512))return;
        File partial=new File(base.getParentFile(),"fast-image.partial");
        partial.delete();
        java.security.MessageDigest digest=java.security.MessageDigest.getInstance("SHA-512");
        long done=0;byte[] buffer=new byte[256*1024];
        try{
            RuntimeFiles.Progress update=progress("Preparing local Debian image");
            try(InputStream in=context.getAssets().open(PreparedImage.ASSET);FileOutputStream out=new FileOutputStream(partial)){
                for(int n;(n=in.read(buffer))!=-1;){
                    cancelled();done+=n;if(done>image.size)throw new IOException("Bundled Linux image size mismatch.");
                    digest.update(buffer,0,n);out.write(buffer,0,n);
                    update.report(done,image.size);
                }
                out.getFD().sync();
            }
            if(done!=image.size||!RuntimeFiles.hex(digest.digest()).equals(image.sha512))
                throw new IOException("Bundled Linux image checksum mismatch.");
            RuntimeFiles.replace(partial,base);
        }finally{partial.delete();}
    }
    private static long storageBudget(long image,long packages,boolean prepared,long retained){
        return Math.max(2L*1024*1024*1024,image*(prepared?1:2)+packages*3+256*RuntimeManifest.MIB)-retained;
    }
    String installSummary(){
        try{
            RuntimeManifest manifest=runtimeManifest();
            PreparedImage prepared=preparedImage(manifest,bundledEngineHash());
            long bytes=prepared==null?manifest.image.size+manifest.packageBytes:0;
            long image=prepared==null?manifest.image.size:prepared.size;
            long required=storageBudget(image,manifest.packageBytes,prepared!=null,0);
            android.app.ActivityManager.MemoryInfo memory=memoryInfo();
            int cap=VmMemoryPolicy.maximumSafe(memory.totalMem,memory.availMem,memory.threshold);
            int ram=VmMemoryPolicy.selected(memorySetting(),memory.totalMem,cap);
            return "Fresh install · "+bytes+" B to download"+(prepared==null?"":" (bundled)")+"\nFree space required: "+required+" B\nVirtual disk limit: 8 GiB\nGuest RAM: "+(ram==0?"—":ram+" MiB");
        }catch(Exception e){return "Linux setup unavailable: verified runtime files missing.";}
    }
    static String secret(){byte[] b=new byte[32];RNG.nextBytes(b);return RuntimeFiles.hex(b);}
    private void cancelled()throws IOException{
        if(timeoutStage!=null)throw new SocketTimeoutException("Linux startup stage exceeded its deadline");
        if(stopping||Thread.currentThread().isInterrupted())throw new IOException("Linux setup cancelled.");
        if(stage==LinuxFailure.Stage.RUNNING||ready)return;
        long now=SystemClock.elapsedRealtime();
        if(startupExpired(now)){
            bootEvent(BootDiagnostics.Event.HARD_LIMIT);timeoutStage=stage;
            throw new SocketTimeoutException("Linux startup stage exceeded its deadline");
        }
    }
    private boolean startupExpired(long now){
        long limit=stage==LinuxFailure.Stage.WAIT_GUEST?LinuxBootBudget.guest(initialSetup):LinuxBootBudget.stage(stage);
        return LinuxBootBudget.expired(now,attemptAt,LinuxBootBudget.total(initialSetup))||
            LinuxBootBudget.expired(now,stageAt,limit);
    }
    /** Called by the native FGS ticker, including when a platform I/O read has
     * not returned to the worker. Never start a second worker or delete a disk. */
    void checkStartupDeadline(){
        PinnedDownload.Transfer transfer;LocalSocket channel;Thread task;
        synchronized(this){
            if(!busy||ready||stopping||timeoutStage!=null||!startupExpired(SystemClock.elapsedRealtime()))return;
            timeoutStage=stage;bootEvent(BootDiagnostics.Event.HARD_LIMIT);
            context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).edit().putString("last-safe-failure",LinuxFailure.safe(timeoutStage,new SocketTimeoutException("Startup timed out"))).apply();
            transfer=downloads;channel=bootstrap;task=worker;
        }
        // Disconnect may itself perform I/O; never block main/UI thread.
        Thread abort=new Thread(()->{
            if(task!=null)task.interrupt();
            if(channel!=null)try{channel.close();}catch(IOException ignored){}
            if(transfer!=null)transfer.cancel();
        },"linux-startup-deadline");
        abort.start();
    }
    private void report(String state,int amount){status=state;percent=amount;}
    String displayStatus(){
        if(!busy||ready||stopping)return status;
        LinuxFailure.Stage expired=timeoutStage;
        if(expired!=null)return "Linux startup timed out ["+expired.code+"]. Cancelling safely; existing disk preserved. If Android does not release the process, Force stop the app, not Clear storage.";
        long now=SystemClock.elapsedRealtime();
        LinuxFailure.Stage current=stage;
        long stageLimit=current==LinuxFailure.Stage.WAIT_GUEST?LinuxBootBudget.guest(initialSetup):LinuxBootBudget.stage(current);
        long limit=Math.min(stageLimit,Math.max(0,LinuxBootBudget.total(initialSetup)-(stageAt-attemptAt)));
        return status+" · "+current.code+" "+GuestProtocol.elapsed(now-stageAt)+" / "+GuestProtocol.elapsed(limit);
    }
    synchronized void foregroundStartRefused(){
        if(busy||ready||stopping)return; // never replace a live worker's progress
        repairRequested=false;
        report(LinuxServicePolicy.FOREGROUND_REFUSED,-1);
        try{context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).edit()
            .putString("last-safe-failure",status).apply();}catch(RuntimeException ignored){}
    }
    private synchronized void stage(LinuxFailure.Stage next){stageAt=SystemClock.elapsedRealtime();stage=next;bootEvent(next);}
    private RuntimeFiles.Progress progress(String label){
        return (done,total)->{cancelled();report(label+" · "+done+" / "+(total>0?Long.toString(total):"—")+" B",total>0?(int)(done*100/total):-1);};
    }
    synchronized boolean start(Runnable ended){
        if(busy||ready||stopping)return false;
        if(!available()){status="Embedded runtime is missing from this APK or unsupported by this phone.";return false;}
        busy=true;ready=false;stopping=false;forcedStop=false;token=null;timeoutStage=null;attemptAt=stageAt=SystemClock.elapsedRealtime();stage=LinuxFailure.Stage.RECOVER;harnessJobs.reset(null);downloads=new PinnedDownload.Transfer(this::cancelled);
        initialSetup=!readyMarker().isFile()||repairRequested||requiresEngineSetup();targetEngine=null;expectedBootstrap=null;upgradePending=false;upgradeAttested=false;previousAttestationSeen=false;guestPhaseReceived=false;bootDiagnostics=null;earlyKernelLog=null;bootConsolePhase=null;bootConsoleAt=0;bootConsoleError=null;keepSetupAwake();report("Preparing Linux…",-1);
        Thread t=new Thread(()->{
            String failure=null;
            try{mkdir(root);bootDiagnostics=new BootDiagnostics(bootDiagnosticsFile(),attemptAt);earlyKernelLog=new EarlyKernelLog(earlyKernelFile());stage(LinuxFailure.Stage.RECOVER);recoverPreviousVm();stage(LinuxFailure.Stage.STORAGE);setup();boot();}
            catch(Exception e){if(!stopping||timeoutStage!=null){LinuxFailure.Stage expired=timeoutStage;failure=LinuxFailure.safe(expired==null?stage:expired,expired==null?e:new SocketTimeoutException("Startup timed out"));context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).edit().putString("last-safe-failure",failure).apply();}}
            finally{
                // One owner (this worker) performs shutdown. Stop merely requests
                // cancellation; it never holds a monitor while waiting for QEMU.
                boolean userStopped=stopping;
                Process p=qemu;boolean hadVm=p!=null;
                synchronized(this){
                    if(p!=null&&p.isAlive()){stopping=true;busy=true;}
                    ready=false;token=null;harnessJobs.reset(null);releaseSetupWakeLock();
                }
                LocalSocket channel=bootstrap;
                if(channel!=null)try{channel.close();}catch(IOException ignored){}
                if(p!=null&&p.isAlive())shutdownOwnedVm(p,failure);
                bootEvent(BootDiagnostics.Event.STOPPED);
                synchronized(this){
                    if(failure!=null)report(failure+(forcedStop?" Guest was forcibly stopped; uncommitted writes may have been lost.":""),-1);
                    else if(forcedStop)report("Linux stopped after a forced shutdown. Uncommitted guest writes may have been lost.",-1);
                    else if(userStopped&&!hadVm)report("Linux setup stopped. Saved downloads and projects are preserved.",-1);
                    else report("Linux stopped.",-1);
                    if(dnsRelay!=null){dnsRelay.close();dnsRelay=null;}
                    qemu=null;bootstrap=null;downloads=null;timeoutStage=null;worker=null;busy=false;ready=false;stopping=false;token=null;harnessJobs.reset(null);initialSetup=false;repairRequested=false;releaseSetupWakeLock();
                }
                ended.run();
            }}, "accordcode-linux");
        try{worker=t;t.start();return true;}
        catch(RuntimeException e){worker=null;releaseSetupWakeLock();busy=false;initialSetup=false;repairRequested=false;downloads=null;report("Linux failed: Android could not start the VM worker.",-1);return false;}
    }
    void stop(){stop(true);}
    void stopFromServiceDestroy(){stop(false);}
    private void stop(boolean userRequested){
        final PinnedDownload.Transfer transfer;
        synchronized(this){
            if(stopping||(!busy&&!ready&&qemu==null))return;
            stopping=true;releaseSetupWakeLock();transfer=downloads;
            if(userRequested)context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).edit().putBoolean("auto-start",false).apply();
            report(qemu==null?"Cancelling Linux setup · saved files will be kept":"Stop requested · preparing graceful guest shutdown",-1);
        }
        if(transfer!=null)transfer.cancel();
        // The bootstrap reader polls in bounded intervals, and the running VM
        // loop observes this flag. Do not race the worker with socket close or
        // a second QMP shutdown request here.
    }
    private void shutdownOwnedVm(Process p,String failure){
        String prefix=failure==null?"":failure+" ";
        boolean requested=false;
        for(int attempt=0;attempt<4&&p.isAlive();attempt++){
            report(prefix+"Requesting graceful Linux shutdown ("+(attempt+1)+"/4)…",-1);
            try{requestPowerdown();requested=true;break;}
            catch(Exception ignored){try{Thread.sleep(500);}catch(InterruptedException interrupted){/* complete cleanup */}}
        }
        // Keep the established 60-second budget even if the QMP request fails:
        // a guest may still be committing dpkg changes or have accepted a
        // powerdown that did not return a reply.
        long deadline=SystemClock.elapsedRealtime()+GRACEFUL_SHUTDOWN_SECONDS*1000L;
        while(p.isAlive()&&SystemClock.elapsedRealtime()<deadline){
            long remaining=Math.max(0,(deadline-SystemClock.elapsedRealtime()+999)/1000);
            report(prefix+(requested?"Graceful Linux shutdown":"Waiting for Linux shutdown")+" · "+remaining+"s remaining",-1);
            try{p.waitFor(1,TimeUnit.SECONDS);}catch(InterruptedException ignored){}
        }
        if(p.isAlive()){
            forcedStop=true;
            report(prefix+"Guest did not shut down gracefully. Stopping the owned VM; uncommitted writes may be lost.",-1);
            p.destroy();
            try{p.waitFor(4,TimeUnit.SECONDS);}catch(InterruptedException ignored){}
            if(p.isAlive())p.destroyForcibly();
        }
        // Do not clear the process reference or notification while Android
        // still reports it as alive (for example, uninterruptible host I/O).
        while(p.isAlive()){
            report(prefix+"Android has not released the Linux process. Wait; if it stays stuck, use Android App info → Force stop (not Clear storage).",-1);
            try{p.waitFor(1,TimeUnit.SECONDS);}catch(InterruptedException ignored){}
        }
    }
    private void requestPowerdown() throws Exception {
        try(LocalSocket qmp=new LocalSocket()){
            qmp.connect(new LocalSocketAddress(qmpSocket.getAbsolutePath(),LocalSocketAddress.Namespace.FILESYSTEM));
            QmpProtocol.powerdown(LocalSocketPoll.input(qmp,3000,5000),qmp.getOutputStream());
        }
    }
    private boolean previousQmpListening(){
        if(!qmpSocket.exists())return false;
        try(LocalSocket qmp=new LocalSocket()){
            qmp.connect(new LocalSocketAddress(qmpSocket.getAbsolutePath(),LocalSocketAddress.Namespace.FILESYSTEM));
            return true;
        }catch(IOException e){return false;}
    }
    private void recoverPreviousVm()throws Exception{
        // Android can kill the Java app independently of its native QEMU child.
        // Recover before touching firmware, sockets or disk; never kill a PID or
        // a foreign process just because it listens on the public loopback port.
        if(!previousQmpListening())return;
        report("Stopping previous local Linux safely…",-1);
        boolean sent=false;
        for(int attempt=0;attempt<3;attempt++){
            cancelled();
            try{requestPowerdown();sent=true;break;}catch(Exception ignored){if(!previousQmpListening())return;Thread.sleep(500);}
        }
        if(!sent)throw new IOException("Linux failed to stop a previous VM safely. Close AccordCode and retry; existing disk was preserved.");
        long deadline=android.os.SystemClock.elapsedRealtime()+GRACEFUL_SHUTDOWN_SECONDS*1000L;
        while(android.os.SystemClock.elapsedRealtime()<deadline){
            cancelled();report("Stopping previous local Linux safely · "+Math.max(0,(deadline-SystemClock.elapsedRealtime()+999)/1000)+"s remaining",-1);
            if(!previousQmpListening())return;
            Thread.sleep(1000);
        }
        throw new IOException("Linux failed to stop a previous VM safely. Close AccordCode and retry; existing disk was preserved.");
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
    private void drainGuestBoot(Process p){
        GuestBootConsole console=new GuestBootConsole(new GuestBootConsole.Sink(){
            public void stage(GuestBootConsole.Stage stage){
                bootEvent(stage);
                switch(stage){
                    case FIRMWARE:reportBootConsole("firmware");break;
                    case LOADER:reportBootConsole("loader");break;
                    case KERNEL:reportBootConsole("kernel");break;
                    case ROOT_MOUNTED:reportBootConsole("root");break;
                    case SYSTEMD:reportBootConsole("systemd");break;
                    case CLOUD_INIT:reportBootConsole("cloud-init");break;
                    case CLOUD_INIT_LOCAL:reportBootConsole("cloud-init-local");break;
                    case CLOUD_INIT_NETWORK:reportBootConsole("cloud-init-network");break;
                    case CLOUD_INIT_CONFIG:reportBootConsole("cloud-init-config");break;
                    case CLOUD_INIT_FINAL:reportBootConsole("cloud-init-final");break;
                    case PROVISIONING:reportBootConsole("provisioning");break;
                }
            }
            public void issue(GuestBootConsole.Issue issue){
                bootEvent(issue);
                switch(issue){
                    case KERNEL_PANIC:reportBootConsole("panic");break;
                    case ROOT_FILESYSTEM:reportBootConsole("rootfs");break;
                    case HOST_VM:reportBootConsole("vm-error");break;
                    case VIRTIO_PORT:reportBootConsole("port");break;
                    case STORAGE:reportBootConsole("storage");break;
                }
            }
            public void kernelLine(String line){EarlyKernelLog log=earlyKernelLog;if(!guestPhaseReceived&&log!=null)log.line(line);}
            public void evidence(GuestBootConsole.Evidence evidence){
                bootEvent(evidence);
                // Each evidence is emitted once; repeated kernel/chardev output
                // cannot keep a stalled boot alive indefinitely.
                bootConsoleAt=SystemClock.elapsedRealtime();
            }
        });
        Thread t=new Thread(()->{
            try(InputStream in=p.getInputStream()){
                byte[] buffer=new byte[8192];
                for(int n;(n=in.read(buffer))!=-1;){
                    if(!ready&&!stopping&&qemu==p)console.accept(buffer,n);
                }
            }catch(IOException ignored){}
        },"linux-boot-console");
        t.setDaemon(true);t.start();
    }
    private void resize(File f)throws Exception{
        Process p=command("libaccordqemuimg.so","resize","-f","qcow2",f.getAbsolutePath(),"8G").start();drain(p);
        try{
            long deadline=SystemClock.elapsedRealtime()+60000;
            while(p.isAlive()&&SystemClock.elapsedRealtime()<deadline){cancelled();p.waitFor(1,TimeUnit.SECONDS);}
            cancelled();if(p.isAlive()||p.exitValue()!=0)throw new IOException("Linux failed to prepare its virtual disk.");
        }finally{if(p.isAlive()){p.destroyForcibly();try{p.waitFor(5,TimeUnit.SECONDS);}catch(InterruptedException ignored){}}}
    }
    private String hash(File f,String algorithm)throws Exception{return RuntimeFiles.digest(f,algorithm,(a,b)->cancelled());}
    private void copyAsset(String src,File dst)throws IOException{
        String[] files=context.getAssets().list(src);
        if(files!=null&&files.length>0){mkdir(dst);for(String f:files){cancelled();copyAsset(src+"/"+f,new File(dst,f));}return;}
        try(InputStream in=context.getAssets().open(src);FileOutputStream out=new FileOutputStream(dst)){byte[] b=new byte[65536];for(int n;(n=in.read(b))!=-1;){cancelled();out.write(b,0,n);}}
    }
    private void write(File file,String value)throws IOException{try(FileOutputStream out=new FileOutputStream(file)){out.write(value.getBytes(StandardCharsets.UTF_8));out.getFD().sync();}}
    private void copyFile(File src,File dest,String phase)throws Exception{
        long total=src.length(),done=0;
        try(InputStream in=new FileInputStream(src);FileOutputStream out=new FileOutputStream(dest)){
            byte[] b=new byte[128*1024];
            for(int n;(n=in.read(b))!=-1;){cancelled();out.write(b,0,n);done+=n;progress(phase).report(done,total);}out.getFD().sync();
        }
        if(done!=total)throw new IOException("Linux failed to copy its verified disk.");cancelled();
    }
    private void repairSeed(boolean migrate)throws Exception{
        stage(LinuxFailure.Stage.VERIFY_SEED);RuntimeManifest manifest=runtimeManifest();
        String imageMarker=new String(Files.readAllBytes(new File(root,"runtime-v2").toPath()),StandardCharsets.US_ASCII).trim();
        if(!manifest.image.hash.equals(imageMarker))throw new IOException("Linux failed: old Linux image version differs from this repair bundle. Existing environment preserved.");
        String id=context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).getString("instance-id",null);
        if(id==null||!id.matches("[A-Za-z0-9-]{1,128}"))throw new IOException("Linux failed: existing Linux seed identity is unavailable. Original disk preserved.");
        report("Validating existing verified bootstrap seed…",-1);
        long repairBudget=manifest.packageBytes*2+128*RuntimeManifest.MIB;
        if(new StatFs(root.getPath()).getAvailableBytes()<repairBudget)throw new IOException("Linux needs "+repairBudget+" B free to rebuild its bootstrap safely.");
        File stage=new File(root,"seed-repair-v3");mkdir(stage);
        File replacement=new File(root,"seed-repair.partial");
        Map<String,Long> limits=new LinkedHashMap<>();
        for(String name:LEGACY_GUEST)limits.put(name,1024L*1024);
        limits.put("meta-data",4096L);limits.put("engine.sha256",4096L);limits.put("accordcode-linux-aarch64",64L*1024*1024);
        limits.put(RuntimeManifest.PACKAGE_JSON,1024L*1024);limits.put(RuntimeManifest.PACKAGE_TAR,RuntimeManifest.MAX_PACKAGES+1024*1024);
        Map<String,File> extracts=new LinkedHashMap<>();
        for(String name:new String[]{"meta-data","engine.sha256","accordcode-linux-aarch64",RuntimeManifest.PACKAGE_JSON,RuntimeManifest.PACKAGE_TAR})extracts.put(name,new File(stage,name));
        try{
            SeedReader.extract(seed,extracts,limits,Arrays.asList(HarnessSeed.limits(),Collections.singletonMap("network-config",4096L)),progress("Reading existing bootstrap seed"));
            String metadata=new String(Files.readAllBytes(extracts.get("meta-data").toPath()),StandardCharsets.UTF_8);
            if(!metadata.equals("instance-id: "+id+"\nlocal-hostname: accordcode\n"))throw new IOException("Linux failed: existing seed identity mismatch; original disk preserved.");
            if(!Arrays.equals(Files.readAllBytes(extracts.get(RuntimeManifest.PACKAGE_JSON).toPath()),manifest.bytes))throw new IOException("Linux failed: existing offline manifest mismatch; original disk preserved.");
            SeedPackageVerifier.verify(extracts.get(RuntimeManifest.PACKAGE_TAR),manifest,progress("Checking all saved offline packages"));
            File existingEngine=extracts.get("accordcode-linux-aarch64");
            String oldHash=RuntimeFiles.checksum(new String(Files.readAllBytes(extracts.get("engine.sha256").toPath()),StandardCharsets.US_ASCII),existingEngine.getName(),64);
            cancelled();if(!hash(existingEngine,"SHA-256").equals(oldHash))throw new IOException("Linux failed: existing seed engine checksum mismatch; original disk preserved.");
            File packagedEngine=new File(stage,"packaged-engine"),packagedHash=new File(stage,"packaged-engine.sha256");
            copyAsset("embedded-guest/accordcode-linux-aarch64",packagedEngine);copyAsset("embedded-guest/engine.sha256",packagedHash);
            String trustedHash=RuntimeFiles.checksum(new String(Files.readAllBytes(packagedHash.toPath()),StandardCharsets.US_ASCII),existingEngine.getName(),64);
            if(!hash(packagedEngine,"SHA-256").equals(trustedHash)||!trustedHash.equals(targetEngine)||!EngineUpgrade.trustedPrevious(oldHash,trustedHash))
                throw new IOException("Linux failed: existing or bundled engine does not match a verified release; original disk and seed preserved.");
            if(!migrate&&!trustedHash.equals(oldHash))throw new IOException("Linux failed: previous engine requires verified upgrade; original disk preserved.");
            Map<String,File> inputs=new LinkedHashMap<>();
            for(String name:GUEST){File f=new File(stage,name);copyAsset("embedded-guest/"+name,f);inputs.put(name,f);}
            HarnessSeed.verify(inputs);
            inputs.putAll(extracts);
            // Only the engine and guest bootstrap code change; the same verified
            // Debian archive, manifest and cloud-init instance identity are kept.
            inputs.put("accordcode-linux-aarch64",packagedEngine);inputs.put("engine.sha256",packagedHash);
            stage(LinuxFailure.Stage.BUILD_SEED);Cidata.create(replacement,inputs,progress("Rebuilding verified Linux bootstrap"));
            cancelled();report("Checking repaired bootstrap image…",-1);
            limits.putAll(HarnessSeed.limits());limits.put("network-config",4096L);
            SeedReader.extract(replacement,Collections.emptyMap(),limits,(a,b)->cancelled());
            String sha=hash(replacement,"SHA-256");cancelled();
            File backup=migrate?upgradeBackup():seedBackup();
            if(!backup.exists()){
                try{Files.createLink(backup.toPath(),seed.toPath());}
                catch(Exception linkUnavailable){
                    if(new StatFs(root.getPath()).getAvailableBytes()<seed.length()+64*RuntimeManifest.MIB)
                        throw new IOException("Linux needs more free storage to preserve the old bootstrap seed safely.");
                    File copy=new File(root,"seed-backup.partial");
                    try{copyFile(seed,copy,"Backing up original bootstrap seed");
                        if(!hash(seed,"SHA-256").equals(hash(copy,"SHA-256")))throw new IOException("Linux failed: bootstrap backup verification failed.");
                        RuntimeFiles.replace(copy,backup);
                    }finally{copy.delete();}
                }
            }
            cancelled();File marker=new File(root,"seed-v3.partial");write(marker,sha+"\n");
            // Pending must be durable before replacing the seed. A cancelled or
            // killed Android process resumes migration rather than accepting old ready.
            if(migrate){writeHashMarker(upgradeMarker(),trustedHash);upgradePending=true;}
            // Even same-engine Repair must survive process death before seed
            // replacement/guest health. Any pending marker forces re-verification
            // and a rebuild on next start; a stale old service cannot get credentials.
            writeRepairAttestation(trustedHash,bundledBootstrapHash());
            RuntimeFiles.replace(replacement,seed);RuntimeFiles.replace(marker,seedMarker());
            writeHashMarker(seededEngineMarker(),trustedHash);writeHashMarker(fastBootSeedMarker(),sha);
            writeHashMarker(seededSupportMarker(),bundledSupportHash());
            report(migrate?"Engine upgrade prepared · original disk and keyring preserved":"Repaired Linux bootstrap · original disk and keyring preserved",-1);
        }finally{
            replacement.delete();File[] files=stage.listFiles();if(files!=null)for(File file:files)if(file.isFile())file.delete();stage.delete();
        }
    }
    private void setup()throws Exception{
        mkdir(root);keyring();cancelled();
        report("Preparing built-in virtual machine…",-1);copyAsset("qemu-data",data);
        if(disk.isFile()){
            if(!seed.isFile())throw new IOException("Linux failed: bootstrap seed is missing. Existing disk was preserved.");
            // A preview or older stable guest has already stored projects, keyring,
            // engine and cloud-init state. Never replay a seed or replace that disk.
            if(existingLegacy()){report("Starting existing Linux environment (preserved from preview)…",-1);return;}
            targetEngine=bundledEngineHash();
            String pending=readHashMarker(upgradeMarker()),seeded=readHashMarker(seededEngineMarker());
            RepairAttestation repairPending=readRepairAttestation();
            if(repairPending!=null&&!EngineUpgrade.trustedPrevious(repairPending.engine,targetEngine))
                throw new IOException("Linux failed: unrecognized pending bootstrap repair engine; existing disk preserved.");
            boolean rebuild=EngineUpgrade.needsSeedRebuild(pending,seeded,targetEngine);
            // 1.0.4 and earlier have no engine-specific marker. Validate their
            // precise released seed and rebuild once, without replacing their disk.
            boolean migrate=pending!=null||!targetEngine.equals(seeded);
            upgradePending=migrate;
            boolean supportChanged=supportChanged();
            if(migrate&&(rebuild||repairRequested||repairPending!=null||supportChanged))repairSeed(true);
            else if(!migrate&&(repairRequested||repairPending!=null||supportChanged||!fastBootSeedMarker().isFile()||(!readyMarker().isFile()&&!seedMarker().isFile())))repairSeed(false);
            return;
        }
        targetEngine=bundledEngineHash();
        RuntimeManifest manifest=runtimeManifest();
        PreparedImage prepared=preparedImage(manifest,targetEngine);
        long imageSize=prepared==null?manifest.image.size:prepared.size;
        File cache=new File(root,"downloads-v2"), stage=new File(root,"seed-staging-v2");mkdir(cache);mkdir(stage);
        // Only generated, uncommitted install outputs are cleaned. Keep resumable
        // image/package bytes. A pre-existing mutable disk returned above.
        new File(root,"disk.partial").delete();new File(root,"seed.partial").delete();
        File[] stale=stage.listFiles();if(stale!=null)for(File file:stale)if(file.isFile())file.delete();
        File base=new File(cache,prepared==null?manifest.image.filename:"debian-fast-"+prepared.sha512.substring(0,16)+".qcow2"),pkgDir=new File(cache,"packages");mkdir(pkgDir);
        // Conservative initial budget; account for resumable verified/prefix data to
        // avoid blocking a retry simply because its own download consumed storage.
        long retained=base.isFile()?Math.min(base.length(),imageSize):prepared==null?Math.min(PinnedDownload.partial(base,manifest.image.hash).length(),imageSize):0;
        for(RuntimeManifest.Artifact pkg:manifest.packages){
            File f=new File(pkgDir,pkg.filename);
            retained+=f.isFile()?Math.min(f.length(),pkg.size):Math.min(PinnedDownload.partial(f,pkg.hash).length(),pkg.size);
        }
        long required=storageBudget(imageSize,manifest.packageBytes,prepared!=null,retained);
        if(new StatFs(root.getPath()).getAvailableBytes()<required)throw new IOException("Linux needs "+required+" B free space to continue setup.");
        stage(LinuxFailure.Stage.DOWNLOAD_IMAGE);report("Downloading verified Debian image…",-1);
        PinnedDownload.Transfer transfer=downloads;
        if(prepared==null)transfer.fetch(manifest.image.url,base,manifest.image.algorithm,manifest.image.hash,manifest.image.size,progress("Debian image"));
        else{report("Preparing local Debian image…",-1);stagePreparedImage(base,prepared);}
        cancelled();stage(LinuxFailure.Stage.DOWNLOAD_PACKAGES);
        LinkedHashMap<String,File> packages=new LinkedHashMap<>();
        File packageTar=new File(stage,RuntimeManifest.PACKAGE_TAR),tarPart=new File(stage,RuntimeManifest.PACKAGE_TAR+".partial");
        if(prepared!=null){
            report("Verifying bundled Debian packages…",-1);
            try{
                long total=0,max=manifest.packageBytes+1024*1024;
                try(InputStream in=context.getAssets().open(PreparedImage.PACKAGES);FileOutputStream out=new FileOutputStream(tarPart)){
                    byte[] block=new byte[128*1024];for(int n;(n=in.read(block))!=-1;){
                        cancelled();total+=n;if(total>max)throw new IOException("Bundled Debian packages exceed verified size.");out.write(block,0,n);
                    }out.getFD().sync();
                }
                SeedPackageVerifier.verify(tarPart,manifest,progress("Verifying local packages"));
                RuntimeFiles.replace(tarPart,packageTar);
            }finally{tarPart.delete();}
        }else{
            report("Downloading verified offline dependencies…",-1);
            long complete=0;int index=0;
            for(RuntimeManifest.Artifact pkg:manifest.packages){
                cancelled();File file=new File(pkgDir,pkg.filename);final long prior=complete;final int number=++index;
                RuntimeFiles.Progress packageProgress=(done,total)->{
                    cancelled();report("Linux packages "+number+"/"+manifest.packages.size()+" · "+(prior+done)+" / "+manifest.packageBytes+" B",(int)((prior+done)*100/manifest.packageBytes));};
                try{transfer.fetch(pkg.url,file,pkg.algorithm,pkg.hash,pkg.size,packageProgress);}
                catch(PinnedDownload.Unavailable unavailable){if(pkg.fallback==null)throw unavailable;transfer.fetch(pkg.fallback,file,pkg.algorithm,pkg.hash,pkg.size,packageProgress);}
                packages.put(pkg.filename,file);complete+=pkg.size;
            }
            stage(LinuxFailure.Stage.BUILD_SEED);report("Preparing offline Linux packages…",-1);
            PackageTar.create(tarPart,packages,progress("Preparing offline packages"));RuntimeFiles.replace(tarPart,packageTar);
        }
        stage(LinuxFailure.Stage.BUILD_SEED);
        File packageManifest=new File(stage,RuntimeManifest.PACKAGE_JSON);
        try(FileOutputStream out=new FileOutputStream(packageManifest)){out.write(manifest.bytes);out.getFD().sync();}
        cancelled();report("Verifying bundled AccordCode engine…",-1);
        File engine=new File(stage,"accordcode-linux-aarch64"),packagedSums=new File(stage,"packaged.sha256");
        copyAsset("embedded-guest/"+engine.getName(),engine);copyAsset("embedded-guest/engine.sha256",packagedSums);
        String expected=RuntimeFiles.checksum(new String(Files.readAllBytes(packagedSums.toPath()),StandardCharsets.US_ASCII),engine.getName(),64);
        if(!hash(engine,"SHA-256").equals(expected)||!expected.equals(targetEngine))throw new IOException("Linux failed: bundled engine checksum mismatch.");
        packagedSums.delete();
        cancelled();report("Preparing first boot…",-1);
        Map<String,File> inputs=new LinkedHashMap<>();
        for(String name:GUEST){File f=new File(stage,name);copyAsset("embedded-guest/"+name,f);inputs.put(name,f);}
        HarnessSeed.verify(inputs);
        SharedPreferences prefs=context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE);
        String id=prefs.getString("instance-id",null);
        if(id==null){id=UUID.randomUUID().toString();if(!prefs.edit().putString("instance-id",id).commit())throw new IOException("Cannot save VM identity.");}
        File metadata=new File(stage,"meta-data");write(metadata,"instance-id: "+id+"\nlocal-hostname: accordcode\n");inputs.put("meta-data",metadata);
        File sums=new File(stage,"engine.sha256");write(sums,hash(engine,"SHA-256")+"  accordcode-linux-aarch64\n");inputs.put("engine.sha256",sums);inputs.put(engine.getName(),engine);
        inputs.put(RuntimeManifest.PACKAGE_JSON,packageManifest);inputs.put(RuntimeManifest.PACKAGE_TAR,packageTar);
        File tempSeed=new File(root,"seed.partial");Cidata.create(tempSeed,inputs,progress("Preparing verified Linux seed"));
        String seedHash=hash(tempSeed,"SHA-256");cancelled();
        File seedVersion=new File(root,"seed-v3.partial");write(seedVersion,seedHash+"\n");RuntimeFiles.replace(tempSeed,seed);RuntimeFiles.replace(seedVersion,seedMarker());
        cancelled();File tempDisk=new File(root,"disk.partial");
        stage(LinuxFailure.Stage.COPY_DISK);
        if(prepared==null)copyFile(base,tempDisk,"Preparing private virtual disk");
        else RuntimeFiles.replace(base,tempDisk);
        resize(tempDisk);cancelled();
        File marker=new File(root,"runtime-v2.partial");write(marker,manifest.image.hash+"\n");RuntimeFiles.replace(marker,new File(root,"runtime-v2"));
        if(prepared!=null){File provenance=new File(root,"prepared-image.partial");write(provenance,prepared.sha512+"\n");RuntimeFiles.replace(provenance,new File(root,"prepared-image.sha512"));}
        RuntimeFiles.replace(tempDisk,disk);
        writeHashMarker(seededEngineMarker(),targetEngine);writeHashMarker(fastBootSeedMarker(),seedHash);
        writeHashMarker(seededSupportMarker(),bundledSupportHash());
        // Commit point: no code path replaces the mutable disk thereafter. The
        // package bundle remains in seed for a failed/retried first guest boot.
        base.delete();for(File file:packages.values())file.delete();pkgDir.delete();cache.delete();for(File f:stage.listFiles())f.delete();stage.delete();
    }
    private final class GuestWait {
        final long began=SystemClock.elapsedRealtime(),deadline=began+LinuxBootBudget.guest(initialSetup);
        final LinuxBootBudget.Progress evidence=new LinuxBootBudget.Progress(began);
        long last=began;
        String phase="QEMU running · waiting for Debian guest";
        int progress=-1;
        String lastLoggedPhase;
    }
    private void showGuestWait(GuestWait wait){
        long now=SystemClock.elapsedRealtime();
        if(!guestPhaseReceived&&bootConsolePhase!=null){wait.phase=bootConsolePhase;wait.last=Math.max(wait.last,bootConsoleAt);}
        report(wait.phase+" · "+GuestProtocol.elapsed(now-wait.began)+(now-wait.last>60000?" · no new guest signal "+GuestProtocol.elapsed(now-wait.last):""),wait.progress);
    }
    private JSONObject awaitGuest(InputStream in,GuestProtocol.Reader reader,GuestWait wait,String expected,boolean skipReady)throws Exception{
        int duplicates=0;
        for(;;){
            cancelled();if(qemu==null||!qemu.isAlive()){bootEvent(BootDiagnostics.Event.VM_EXIT);throw new IOException("Linux failed: QEMU exited before the Debian guest was ready. Existing disk preserved.");}
            long now=SystemClock.elapsedRealtime();
            if(bootConsoleError!=null)throw new IOException("Linux failed: "+bootConsoleError+". Original disk preserved.");
            if(!guestPhaseReceived)wait.last=Math.max(wait.last,bootConsoleAt);
            if(now>=wait.deadline){bootEvent(BootDiagnostics.Event.HARD_LIMIT);throw new IOException("Linux failed: Debian startup exceeded its "+(LinuxBootBudget.guest(initialSetup)/60000)+"-minute limit. Retry or copy diagnostics; existing disk preserved.");}
            long silence=LinuxBootBudget.silence(wait.lastLoggedPhase);
            if(now-wait.last>=silence){
                bootEvent(BootDiagnostics.Event.SILENCE_LIMIT);
                String last=guestPhaseReceived?wait.phase:bootConsolePhase==null?"QEMU firmware/socket startup":bootConsolePhase;
                throw new IOException("Linux failed: no new Debian activity for "+(silence/60000)+" minutes. Last stage: "+last+". Copy Linux diagnostics and retry Repair bootstrap; existing disk preserved.");
            }
            showGuestWait(wait);
            JSONObject m=reader.next(in);if(m==null)continue;
            String state=m.optString("status");
            if("progress".equals(state)){
                if("engine-upgrade-ready".equals(m.optString("phase"))){
                    if(EngineUpgrade.isPreviousAttestation(m,targetEngine,upgradePending,upgradeAttested)){
                        if(!previousAttestationSeen){previousAttestationSeen=true;guestPhaseReceived=true;wait.phase="Waiting for the previous engine to stop and update";wait.progress=-1;wait.last=SystemClock.elapsedRealtime();}
                        continue;
                    }
                    EngineUpgrade.verifyAttestation(m,targetEngine);
                    if(expectedBootstrap!=null&&!expectedBootstrap.equals(m.optString("bootstrap_sha256"))){
                        // Same-version support repair can race an earlier service
                        // announcing the correct engine but stale guest script.
                        if(!previousAttestationSeen){previousAttestationSeen=true;guestPhaseReceived=true;wait.phase="Waiting for verified repaired bootstrap";wait.progress=-1;wait.last=SystemClock.elapsedRealtime();}
                        continue;
                    }
                    upgradeAttested=true;
                }
                guestPhaseReceived=true;
                String label=GuestProtocol.description(m),phase=m.optString("phase");
                if(!phase.equals(wait.lastLoggedPhase)){bootEvent(BootDiagnostics.phase(phase));wait.lastLoggedPhase=phase;}
                wait.phase=label;wait.progress=GuestProtocol.progress(m);if(wait.evidence.observe(phase,wait.progress,SystemClock.elapsedRealtime()))wait.last=wait.evidence.last();continue;
            }
            if("failed".equals(state)){bootEvent(BootDiagnostics.Event.GUEST_FAILED);throw GuestProtocol.failure(m);}
            if(expected.equals(state)){
                // A successful old guest can announce ready before provisioning
                // starts. Never send the new boot credentials to that old engine.
                if("ready".equals(expected)&&upgradePending&&!upgradeAttested)continue;
                guestPhaseReceived=true;wait.last=SystemClock.elapsedRealtime();
                if("ready".equals(state))bootEvent(BootDiagnostics.Event.GUEST_READY);
                if("accepted".equals(state))bootEvent(BootDiagnostics.Event.GUEST_ACCEPTED);
                if("running".equals(state))bootEvent(BootDiagnostics.Event.GUEST_RUNNING);
                return m;
            }
            if(skipReady&&"ready".equals(state)&&++duplicates<=40)continue;
            throw new IOException("Linux failed: unexpected guest bootstrap status; original disk preserved.");
        }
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
    private android.app.ActivityManager.MemoryInfo memoryInfo(){
        android.app.ActivityManager manager=(android.app.ActivityManager)context.getSystemService(Context.ACTIVITY_SERVICE);
        android.app.ActivityManager.MemoryInfo info=new android.app.ActivityManager.MemoryInfo();
        if(manager!=null)manager.getMemoryInfo(info);
        return info;
    }
    int maximumSafeMemory(){android.app.ActivityManager.MemoryInfo m=memoryInfo();return VmMemoryPolicy.maximumSafe(m.totalMem,m.availMem,m.threshold);}
    int[] memoryChoices(){return VmMemoryPolicy.choices(maximumSafeMemory());}
    int memorySetting(){return context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).getInt("vm-memory-mib",0);}
    boolean fullAccessSetting(){
        return Boolean.TRUE.equals(context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).getAll().get("full-access"));
    }
    synchronized boolean setFullAccessSetting(boolean enabled){
        if(busy||ready||stopping||enabled&&existingLegacy())return false;
        return context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).edit().putBoolean("full-access",enabled).commit();
    }
    synchronized boolean setMemorySetting(int mib){
        if(busy||ready||stopping||!VmMemoryPolicy.validChoice(mib,maximumSafeMemory()))return false;
        return context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).edit().putInt("vm-memory-mib",mib).commit();
    }
    private void boot()throws Exception{
        cancelled();stage(LinuxFailure.Stage.START_QEMU);report("Starting Debian…",-1);
        if(!existingLegacy()&&(repairRequested||upgradePending||repairAttestationMarker().isFile())){
            expectedBootstrap=bundledBootstrapHash();
            RepairAttestation repairPending=readRepairAttestation();
            if(repairPending!=null&&(!targetEngine.equals(repairPending.engine)||!expectedBootstrap.equals(repairPending.bootstrap)))
                throw new IOException("Linux failed: pending bootstrap repair does not match verified seed; existing disk preserved.");
            upgradePending=true; // gate same-engine legacy readiness during support repair
        }
        writeResolver();
        dnsRelay=AndroidDnsRelay.tryStart(context);
        try(ServerSocket probe=new ServerSocket()){probe.bind(new InetSocketAddress(InetAddress.getByName("127.0.0.1"),8787));}
        catch(IOException e){throw new IOException("Local port 8787 is already occupied. Stop the other Linux engine first.");}
        if(previousQmpListening())throw new IOException("Linux failed to stop a previous VM safely. Existing disk was preserved.");
        if((socket.exists()&&!socket.delete())||(qmpSocket.exists()&&!qmpSocket.delete()))throw new IOException("Linux failed to remove stale bootstrap socket.");
        String password=keyring();String bootToken=secret();
        android.app.ActivityManager.MemoryInfo memory=memoryInfo();
        int requestedMemory=memorySetting();
        int cap=VmMemoryPolicy.maximumSafe(memory.totalMem,memory.availMem,memory.threshold);
        int guestMemory=VmMemoryPolicy.selected(requestedMemory,memory.totalMem,cap);
        if(guestMemory==0){bootEvent(BootDiagnostics.Event.DEVICE_MEMORY_LOW);throw new IOException("Linux failed: insufficient available RAM for the selected VM memory. Close other apps or choose Automatic / a lower memory setting. Existing disk preserved.");}
        boolean legacy=existingLegacy();
        bootEvent(legacy?BootDiagnostics.Event.START_LEGACY:BootDiagnostics.Event.START_COMPAT);
        synchronized(this){
            cancelled();
            qemu=command("libaccordqemu.so",VmBootConfig.args(data,disk,seed,socket,qmpSocket,guestMemory,legacy)).start();
        }
        reportBootConsole("firmware");drainGuestBoot(qemu);
        stage(LinuxFailure.Stage.CONNECT_BOOTSTRAP);GuestWait wait=new GuestWait();long deadline=wait.began+60000;
        LocalSocket s=null;
        while(SystemClock.elapsedRealtime()<deadline){cancelled();if(!qemu.isAlive())throw new IOException("Linux failed: QEMU exited before opening its bootstrap socket.");
            report("Starting QEMU bootstrap socket · "+GuestProtocol.elapsed(SystemClock.elapsedRealtime()-wait.began),-1);
            try{s=new LocalSocket();s.connect(new LocalSocketAddress(socket.getAbsolutePath(),LocalSocketAddress.Namespace.FILESYSTEM));break;}catch(IOException e){if(s!=null)s.close();s=null;Thread.sleep(1000);}
        }
        if(s==null)throw new IOException("Linux failed: QEMU did not open its bootstrap socket within one minute.");
        bootEvent(BootDiagnostics.Event.SOCKET_CONNECTED);
        bootstrap=s;InputStream in=LocalSocketPoll.input(s,1000);OutputStream out=s.getOutputStream();
        GuestProtocol.Reader reader=new GuestProtocol.Reader();
        stage(LinuxFailure.Stage.WAIT_GUEST);awaitGuest(in,reader,wait,"ready",false);
        cancelled();stage(LinuxFailure.Stage.SEND_CREDENTIALS);wait.phase="Debian guest ready · negotiating secure connection";wait.progress=-1;showGuestWait(wait);
        JSONObject request=new JSONObject().put("version",1).put("token",bootToken).put("keyring",password).put("project",PROJECT);
        // The private native owner confirmation is the only sender of this opt-in.
        // Absent remains the legacy restricted wire shape.
        if(fullAccessSetting()&&!legacy)request.put("full_access",true);
        out.write((request.toString()+"\n").getBytes(StandardCharsets.UTF_8));out.flush();password=null;bootEvent(BootDiagnostics.Event.CREDENTIALS_SENT);
        awaitGuest(in,reader,wait,"accepted",true);
        wait.phase="Starting secure keyring and AccordCode engine";wait.progress=-1;
        stage(LinuxFailure.Stage.WAIT_ENGINE);awaitGuest(in,reader,wait,"running",false);
        stage(LinuxFailure.Stage.HEALTH);report("Checking local engine…",-1);
        ApiClient api=new ApiClient(Endpoint.parse(ConnectionPolicy.LOCAL_ORIGIN));boolean verified=false;
        for(int tries=0;tries<15&&!verified;tries++){cancelled();try{JSONObject info=api.verifyServer();JSONObject me=api.get("/devices/me",bootToken);verified=EngineUpgrade.acceptVersion(targetEngine,info.optString("version"))&&"approved".equals(me.optString("status"))&&"admin".equals(me.optString("role"));}catch(Exception ignored){}if(!verified)Thread.sleep(1000);}
        if(!verified)throw new IOException("Linux failed its authenticated health check.");
        bootEvent(BootDiagnostics.Event.HEALTH_OK);
        synchronized(this){
            cancelled();if(!qemu.isAlive())throw new IOException("Linux stopped before it was ready.");
            try{
                write(readyMarker(),"authenticated-ready\n");
                if(targetEngine!=null){writeHashMarker(readyEngineMarker(),targetEngine);Files.deleteIfExists(upgradeMarker().toPath());upgradeBackup().delete();}
                Files.deleteIfExists(repairAttestationMarker().toPath());
                seedBackup().delete();
            }catch(IOException ignored){/* Keep backup and pending if readiness cannot be persisted. */}
            context.getSharedPreferences("embedded-linux",Context.MODE_PRIVATE).edit().remove("last-safe-failure").apply();
            initialSetup=false;releaseSetupWakeLock();harnessJobs.reset(bootToken);token=bootToken;ready=true;busy=false;report(existingLegacy()?"Linux is ready · existing preview environment preserved.":"Linux is ready.",100);
        }
        stage(LinuxFailure.Stage.RUNNING);while(qemu.isAlive()){cancelled();Thread.sleep(1000);}
        if(!stopping&&qemu.exitValue()!=0)throw new IOException("Linux failed: QEMU exited unexpectedly while Linux was running.");
    }
}
