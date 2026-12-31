package su.accordcode.work;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.Locale;
import java.util.regex.Pattern;

/** Best-effort early PL011 diagnostics for the UEFI boot. Accept only timestamped
 * kernel subsystem lines before PID 1/guest protocol; never read virtio JSON,
 * shell/engine/provider output or command-line data. Local private file only. */
final class EarlyKernelLog {
    static final int MAX_BYTES=64*1024;
    private static final Pattern KERNEL_LINE=Pattern.compile("^\\[\\s*[0-9]+\\.[0-9]+\\]\\s+(?:linux version |machine model:|efi: |psci: |gic:|gicv[23]:|cpu features:|memory:|smp:|virtio_blk |virtio_console |vfs: mounted root|vfs: unable to mount root|ext4-fs |run /sbin/init as init process|run /init as init process|kernel panic - not syncing).*$",Pattern.CASE_INSENSITIVE);
    private static final Pattern LONG_HEX=Pattern.compile("(?i)\\b[0-9a-f]{32,}\\b");
    private final File file;
    EarlyKernelLog(File f){file=f;try(FileOutputStream ignored=new FileOutputStream(f,false)){}catch(IOException ignored){}}
    static String filtered(String line){
        if(line==null||line.length()>768||!KERNEL_LINE.matcher(line).matches())return null;
        String lower=line.toLowerCase(Locale.ROOT);
        for(String sensitive:new String[]{"token", "password", "passwd", "keyring", "secret", "bearer", "command line", "cmdline", "authorization", "https://", "http://", "private key"})
            if(lower.contains(sensitive))return null;
        for(int i=0;i<line.length();i++){char c=line.charAt(i);if(c<32||c>126)return null;}
        return LONG_HEX.matcher(line).replaceAll("[redacted]");
    }
    synchronized void line(String raw){
        String safe=filtered(raw);if(safe==null)return;
        byte[] bytes=(safe+"\n").getBytes(StandardCharsets.US_ASCII);
        try{if(file.length()+bytes.length>MAX_BYTES)return;try(FileOutputStream out=new FileOutputStream(file,true)){out.write(bytes);}}catch(IOException ignored){}
    }
    static String read(File file)throws IOException{
        try(InputStream in=new FileInputStream(file);ByteArrayOutputStream out=new ByteArrayOutputStream()){
            byte[] b=new byte[1024];for(int n;(n=in.read(b))!=-1;){if(out.size()+n>MAX_BYTES)throw new IOException("Invalid kernel diagnostic size");out.write(b,0,n);}
            return new String(out.toByteArray(),StandardCharsets.US_ASCII);
        }
    }
}
