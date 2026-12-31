package su.accordcode.work;

import java.util.Locale;

/** Converts the VM serial console to bounded, fixed boot-stage diagnostics.
 * Never retains a raw guest log line itself. Early candidate kernel lines
 * go only to the bounded EarlyKernelLog filter; authoritative guest progress
 * still comes from the private bootstrap protocol. */
final class GuestBootConsole {
    enum Stage {
        FIRMWARE("Starting Debian firmware…"),
        LOADER("Debian EFI kernel loader starting…"),
        KERNEL("Starting Debian kernel…"),
        ROOT_MOUNTED("Debian root filesystem mounted…"),
        SYSTEMD("Debian system services starting…"),
        CLOUD_INIT("Debian initial boot configuration…"),
        CLOUD_INIT_LOCAL("Debian local setup…"),
        CLOUD_INIT_NETWORK("Debian network setup…"),
        CLOUD_INIT_CONFIG("Debian user/config setup…"),
        CLOUD_INIT_FINAL("Debian final setup…"),
        PROVISIONING("Debian provisioning service starting…");
        final String label;
        Stage(String label){this.label=label;}
    }
    enum Issue {
        KERNEL_PANIC("Linux failed: the guest kernel reported a boot failure."),
        ROOT_FILESYSTEM("Linux failed: the guest could not mount its root filesystem."),
        HOST_VM("Linux failed: QEMU reported a startup failure."),
        VIRTIO_PORT("Linux failed: the guest bootstrap port is missing or unavailable."),
        STORAGE("Linux failed: insufficient storage reported during guest startup.");
        final String label;
        Issue(String label){this.label=label;}
    }
    enum Evidence { VIRTIO_SERIAL_DRIVER, VIRTIO_BLOCK_DRIVER, INIT_PROCESS, CLOUD_INIT_DATASOURCE, BOOTCMD, BOOTSTRAP_PORT_READY }
    interface Sink {
        void stage(Stage stage);
        void issue(Issue issue);
        default void evidence(Evidence evidence){}
        default void kernelLine(String line){}
    }
    private static final int MAX_LINE=768;
    private final char[] line=new char[MAX_LINE];
    private int len;
    private boolean truncated;
    private Stage current=Stage.FIRMWARE;
    private Issue last;
    private final java.util.EnumSet<Evidence> seen=java.util.EnumSet.noneOf(Evidence.class);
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
    private void evidence(Evidence event){if(seen.add(event))sink.evidence(event);}
    private void parse(String raw){
        String s=raw.toLowerCase(Locale.ROOT);
        if(current.ordinal()<Stage.SYSTEMD.ordinal())sink.kernelLine(raw);
        if(s.equals("accord_boot: bootcmd"))evidence(Evidence.BOOTCMD);
        if(s.equals("accord_boot: port-ready"))evidence(Evidence.BOOTSTRAP_PORT_READY);
        if(s.equals("accord_boot: port-missing")||s.equals("accord_boot: port-permission"))issue(Issue.VIRTIO_PORT);
        if(s.contains("kernel panic - not syncing"))issue(Issue.KERNEL_PANIC);
        if(s.contains("vfs: unable to mount root fs")||s.contains("unable to mount root filesystem"))issue(Issue.ROOT_FILESYSTEM);
        if((s.startsWith("qemu-system-aarch64:")||s.startsWith("libaccordqemu.so:")||s.startsWith("qemu:"))&&(s.contains("could not open")||s.contains("failed to initialize")||
                s.contains("permission denied")||s.contains("failed to allocate")))issue(Issue.HOST_VM);
        if(s.contains("no space left on device")&&(s.contains("qemu")||s.contains("blk")||s.contains("ext4")||s.contains("dpkg")))issue(Issue.STORAGE);
        if(s.contains("efi stub: booting linux")||s.contains("starting kernel"))stage(Stage.LOADER);
        if(s.contains("linux version "))stage(Stage.KERNEL);
        if(s.contains("vfs: mounted root")||s.contains("ext4-fs")&&s.contains("mounted filesystem"))stage(Stage.ROOT_MOUNTED);
        if(s.contains("virtio_console")||s.contains("virtio-serial"))evidence(Evidence.VIRTIO_SERIAL_DRIVER);
        if(s.contains("virtio_blk")||s.contains("virtio-blk"))evidence(Evidence.VIRTIO_BLOCK_DRIVER);
        if(s.contains("run /sbin/init as init process")||s.contains("run /init as init process"))evidence(Evidence.INIT_PROCESS);
        if(s.contains("datasource")&&s.contains("nocloud"))evidence(Evidence.CLOUD_INIT_DATASOURCE);
        if(s.contains("systemd[1]:")||s.contains("welcome to debian"))stage(Stage.SYSTEMD);
        if((s.contains("cloud-init v.")||s.contains("cloud-init["))&&(s.contains("running")||s.contains("finished"))){
            stage(Stage.CLOUD_INIT);
            if(s.contains("'init-local'"))stage(Stage.CLOUD_INIT_LOCAL);
            else if(s.contains("'init'"))stage(Stage.CLOUD_INIT_NETWORK);
            else if(s.contains("'modules:config'"))stage(Stage.CLOUD_INIT_CONFIG);
            else if(s.contains("'modules:final'"))stage(Stage.CLOUD_INIT_FINAL);
        }
        if(s.equals("accord_boot: fast-launcher"))stage(Stage.PROVISIONING);
        if((s.contains("accordcode-provision")||s.contains("accordcode-offline-install"))&&
                (s.contains("starting")||s.contains("started")))stage(Stage.PROVISIONING);
    }
}
