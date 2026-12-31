package su.accordcode.work;
import java.nio.charset.StandardCharsets;
import java.util.*;
public final class GuestBootConsoleTest{
    static int checks;
    static void check(boolean value){checks++;if(!value)throw new AssertionError();}
    public static void main(String[] args){
        List<GuestBootConsole.Stage> stages=new ArrayList<>();
        List<GuestBootConsole.Issue> issues=new ArrayList<>();
        List<GuestBootConsole.Evidence> evidence=new ArrayList<>();
        GuestBootConsole c=new GuestBootConsole(new GuestBootConsole.Sink(){
            public void stage(GuestBootConsole.Stage s){stages.add(s);}
            public void issue(GuestBootConsole.Issue i){issues.add(i);}
            public void evidence(GuestBootConsole.Evidence e){evidence.add(e);}
        });
        feed(c,"EDK II booting...\r\n");
        check(stages.isEmpty());
        feed(c,"[    0.0] Lin");
        feed(c,"ux version 6.12.0\r\n");
        check(stages.equals(List.of(GuestBootConsole.Stage.KERNEL)));
        feed(c,"[ 2] systemd[1]: Starting basic system\n");
        feed(c,"[ 1] Linux version old\n");
        check(stages.equals(List.of(GuestBootConsole.Stage.KERNEL,GuestBootConsole.Stage.SYSTEMD)));
        feed(c,"Cloud-init v. 25.1 running 'init' at 00:00 UTC\n");
        feed(c,"[ OK ] Starting accordcode-provision.service\n");
        check(stages.equals(List.of(GuestBootConsole.Stage.KERNEL,GuestBootConsole.Stage.SYSTEMD,GuestBootConsole.Stage.CLOUD_INIT,GuestBootConsole.Stage.CLOUD_INIT_NETWORK,GuestBootConsole.Stage.PROVISIONING)));
        feed(c,"Bearer example-sensitive-placeholder\n"+"x".repeat(2500)+"kernel panic - not syncing\n");
        check(issues.isEmpty()); // Long/unrelated output never published.
        feed(c,"Kernel panic - not syncing: fatal\r\nKernel panic - not syncing: repeat\n");
        check(issues.equals(List.of(GuestBootConsole.Issue.KERNEL_PANIC)));
        feed(c,"qemu-system-aarch64: could not open disk\n");
        check(issues.get(1)==GuestBootConsole.Issue.HOST_VM);
        feed(c,"VFS: unable to mount root fs\n");
        check(issues.get(2)==GuestBootConsole.Issue.ROOT_FILESYSTEM);
        feed(c,"dpkg: No space left on device\n");
        check(issues.get(3)==GuestBootConsole.Issue.STORAGE);
        check(stages.size()==5&&issues.size()==4);
        feed(c,"[0.02] virtio_console: initialized\n[0.03] virtio_console: repeated\nACCORD_BOOT: bootcmd\nACCORD_BOOT: port-ready\n");
        check(evidence.equals(List.of(GuestBootConsole.Evidence.VIRTIO_SERIAL_DRIVER,GuestBootConsole.Evidence.BOOTCMD,GuestBootConsole.Evidence.BOOTSTRAP_PORT_READY)));
        feed(c,"ACCORD_BOOT: port-permission\n");
        check(issues.get(4)==GuestBootConsole.Issue.VIRTIO_PORT);
        System.out.println("GUEST_BOOT_CONSOLE_TEST_OK "+checks);
    }
    static void feed(GuestBootConsole c,String s){byte[] b=s.getBytes(StandardCharsets.US_ASCII);c.accept(b,b.length);}
}
