package su.accordcode.work;
import java.io.File;
public final class BootDiagnosticsTest {
    static int checks;
    static void ok(boolean x){checks++;if(!x)throw new AssertionError("check "+checks);}
    public static void main(String[] a)throws Exception{
        File file=new File(a[0],"boot-log.txt");
        BootDiagnostics d=new BootDiagnostics(file,100);
        d.event(BootDiagnostics.Event.START_COMPAT,101);
        d.event(GuestBootConsole.Stage.KERNEL,200);
        d.event(GuestBootConsole.Evidence.VIRTIO_SERIAL_DRIVER,201);
        d.event(java.util.concurrent.TimeUnit.DAYS,202);
        String log=BootDiagnostics.read(file);
        ok(log.contains("START_COMPAT")&&log.contains("KERNEL")&&log.contains("VIRTIO_SERIAL_DRIVER"));
        ok(!log.contains("DAYS"));
        for(int i=0;i<3000;i++)d.event(BootDiagnostics.Event.GUEST_PROGRESS,500+i);
        ok(file.length()<=BootDiagnostics.MAX_BYTES);
        new BootDiagnostics(file,0).event(BootDiagnostics.Event.DEVICE_MEMORY_LOW,1);
        ok(!BootDiagnostics.read(file).contains("START_COMPAT"));
        ok(BootDiagnostics.read(file).contains("DEVICE_MEMORY_LOW"));
        System.out.println("BOOT_DIAGNOSTICS_TEST_OK "+checks);
    }
}
