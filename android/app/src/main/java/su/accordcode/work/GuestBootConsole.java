package su.accordcode.work;

import java.util.Locale;

/** Converts the VM serial console to bounded, fixed boot-stage diagnostics.
 * Never retains, displays or exports a raw guest log line. The authenticated
 * bootstrap protocol is authoritative once a guest progress message arrives. */
final class GuestBootConsole {
    enum Stage {
        FIRMWARE("Starting Debian firmware…"),
        KERNEL("Starting Debian kernel…"),
        SYSTEMD("Debian system services starting…"),
        CLOUD_INIT("Debian initial boot configuration…"),
        PROVISIONING("Debian provisioning service starting…");
        final String label;
        Stage(String label){this.label=label;}
    }
    enum Issue {
        KERNEL_PANIC("Linux failed: the guest kernel reported a boot failure."),
        ROOT_FILESYSTEM("Linux failed: the guest could not mount its root filesystem."),
        HOST_VM("Linux failed: QEMU reported a startup failure."),
        STORAGE("Linux failed: insufficient storage reported during guest startup.");
        final String label;
        Issue(String label){this.label=label;}
    }
    interface Sink {
        void stage(Stage stage);
        void issue(Issue issue);
    }
    private static final int MAX_LINE=768;
    private final char[] line=new char[MAX_LINE];
    private int len;
    private boolean truncated;
    private Stage current=Stage.FIRMWARE;
    private Issue last;
    private final Sink sink;
    GuestBootConsole(Sink sink){this.sink=sink;}
    void accept(byte[] bytes,int count){
        for(int i=0;i<Math.min(bytes.length,Math.max(0,count));i++){
            int c=bytes[i]&255;
            if(c=='\r'||c=='\n'){
                if(len>0&&!truncated)parse(new String(line,0,len));
                len=0;truncated=false;
                continue;
            }
            // Logs may contain ANSI controls or non-ASCII. Only ASCII markers
            // are needed. Oversize lines are ignored, not copied or truncated.
            if(c<32||c>126)continue;
            if(len<line.length)line[len++]=(char)c;else truncated=true;
        }
    }
    private void stage(Stage next){
        if(next.ordinal()>current.ordinal()){current=next;sink.stage(next);}
    }
    private void issue(Issue next){
        if(next!=last){last=next;sink.issue(next);}
    }
    private void parse(String raw){
        String s=raw.toLowerCase(Locale.ROOT);
        if(s.contains("kernel panic - not syncing"))issue(Issue.KERNEL_PANIC);
        if(s.contains("vfs: unable to mount root fs")||s.contains("unable to mount root filesystem"))issue(Issue.ROOT_FILESYSTEM);
        if(s.startsWith("qemu-system-aarch64:")&&(s.contains("could not open")||s.contains("failed to initialize")||
                s.contains("permission denied")||s.contains("failed to allocate")))issue(Issue.HOST_VM);
        if(s.contains("no space left on device")&&(s.contains("qemu")||s.contains("blk")||s.contains("ext4")||s.contains("dpkg")))issue(Issue.STORAGE);
        if(s.contains("linux version ")||s.contains("efi stub: booting linux")||s.contains("starting kernel"))stage(Stage.KERNEL);
        if(s.contains("systemd[1]:")||s.contains("welcome to debian"))stage(Stage.SYSTEMD);
        if((s.contains("cloud-init v.")||s.contains("cloud-init["))&&(s.contains("running")||s.contains("finished")))stage(Stage.CLOUD_INIT);
        if((s.contains("accordcode-provision")||s.contains("accordcode-offline-install"))&&
                (s.contains("starting")||s.contains("started")))stage(Stage.PROVISIONING);
    }
}
