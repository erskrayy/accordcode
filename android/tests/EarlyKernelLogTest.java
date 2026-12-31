package su.accordcode.work;
import java.io.*;
public final class EarlyKernelLogTest {
    static int n;static void ok(boolean b){n++;if(!b)throw new AssertionError("check "+n);}
    public static void main(String[] a)throws Exception{
        ok(EarlyKernelLog.filtered("[    0.000000] Linux version 6.12.1")!=null);
        ok(EarlyKernelLog.filtered("[    1.121] virtio_blk virtio0: [vda] 1000 blocks")!=null);
        ok(EarlyKernelLog.filtered("[    2.312] EXT4-fs (vda1): mounted filesystem")!=null);
        ok(EarlyKernelLog.filtered("[    3.222] Kernel command line: token=secret")==null);
        ok(EarlyKernelLog.filtered("[    1.111] virtio_console token=fixture-secret")==null);
        ok(EarlyKernelLog.filtered("[    1.111] virtio_console 0123456789abcdef0123456789abcdef").contains("[redacted]"));
        ok(EarlyKernelLog.filtered("secret root shell output")==null);
        File f=new File(a[0],"early-kernel.txt");EarlyKernelLog log=new EarlyKernelLog(f);
        for(int i=0;i<3000;i++)log.line("[    1.121] virtio_blk virtio0: [vda] 1000 blocks");
        ok(f.length()<=EarlyKernelLog.MAX_BYTES&&EarlyKernelLog.read(f).contains("virtio_blk"));
        System.out.println("EARLY_KERNEL_LOG_TEST_OK "+n);
    }
}
