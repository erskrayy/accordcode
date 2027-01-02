package su.accordcode.work;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.Locale;

/** Local, capped and secret-free boot trace. Only enum-derived records are
 * accepted: neither raw serial data nor any token, keyring, paths or arbitrary
 * guest/user content reaches this file or its explicit copy action. */
final class BootDiagnostics {
    static final int MAX_BYTES=32*1024;
    enum Event { START_COMPAT, START_LEGACY, SOCKET_CONNECTED, CREDENTIALS_SENT,
        GUEST_PROGRESS, GUEST_READY, GUEST_ACCEPTED, GUEST_RUNNING, HEALTH_OK, GUEST_FAILED,
        PHASE_BOOT, PHASE_MOUNT_SEED, PHASE_VERIFY_PACKAGES, PHASE_INSTALL_PACKAGES,
        PHASE_CONFIGURE_ENGINE, PHASE_START_KEYRING, PHASE_START_ENGINE,
        PHASE_UPGRADE_ENGINE, PHASE_UPGRADE_ATTESTED,
        VM_EXIT, SILENCE_LIMIT, HARD_LIMIT, STOPPED, DEVICE_MEMORY_LOW }
    private final File file;
    private final long began;
    BootDiagnostics(File file,long now){
        this.file=file;began=now;
        try(FileOutputStream ignored=new FileOutputStream(file,false)){}
        catch(IOException ignored){}
    }
    synchronized void event(Enum<?> e,long now){
        if(!(e instanceof Event||e instanceof LinuxFailure.Stage||e instanceof GuestBootConsole.Stage||e instanceof GuestBootConsole.Issue||e instanceof GuestBootConsole.Evidence))return;
        String line=String.format(Locale.ROOT,"%8d ms  %s\n",Math.max(0,now-began),e.name());
        byte[] bytes=line.getBytes(StandardCharsets.US_ASCII);
        try{
            if(file.length()+bytes.length>MAX_BYTES)return;
            try(FileOutputStream out=new FileOutputStream(file,true)){out.write(bytes);}
        }catch(IOException ignored){} // Diagnostics must not stop a recoverable boot.
    }
    static Event phase(String name){
        switch(name){
            case "boot":return Event.PHASE_BOOT;
            case "mount-seed":return Event.PHASE_MOUNT_SEED;
            case "verifying-packages":return Event.PHASE_VERIFY_PACKAGES;
            case "installing-packages":return Event.PHASE_INSTALL_PACKAGES;
            case "configuring-engine":return Event.PHASE_CONFIGURE_ENGINE;
            case "starting-keyring":return Event.PHASE_START_KEYRING;
            case "starting-engine":return Event.PHASE_START_ENGINE;
            case "upgrading-engine":return Event.PHASE_UPGRADE_ENGINE;
            case "engine-upgrade-ready":return Event.PHASE_UPGRADE_ATTESTED;
            default:return Event.GUEST_PROGRESS;
        }
    }
    static String read(File file)throws IOException{
        try(InputStream in=new FileInputStream(file);ByteArrayOutputStream out=new ByteArrayOutputStream()){
            byte[] buf=new byte[1024];for(int n;(n=in.read(buf))!=-1;){if(out.size()+n>MAX_BYTES)throw new IOException("Invalid diagnostic size");out.write(buf,0,n);}
            return new String(out.toByteArray(),StandardCharsets.US_ASCII);
        }
    }
}
