package su.accordcode.work;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.*;

/** USTAR of regular flat Debian package files only; deterministic, no links. */
final class PackageTar {
    static void octal(byte[] h,int offset,int width,long n)throws IOException{
        String s=Long.toOctalString(n);if(s.length()>=width)throw new IOException("Debian package archive field too large.");
        Arrays.fill(h,offset,offset+width-1,(byte)'0');byte[] b=s.getBytes(StandardCharsets.US_ASCII);System.arraycopy(b,0,h,offset+width-1-b.length,b.length);h[offset+width-1]=0;
    }
    static void create(File output,LinkedHashMap<String,File> files,RuntimeFiles.Progress progress)throws IOException{
        long total=0;for(File f:files.values())total+=f.length();long done=0;byte[] block=new byte[128*1024];
        try(FileOutputStream out=new FileOutputStream(output)){
            for(Map.Entry<String,File> e:files.entrySet()){
                String filename=e.getKey();File f=e.getValue();long length=f.length();
                if(!filename.matches("[A-Za-z0-9][A-Za-z0-9.+_~%:-]{0,94}\\.deb")||!f.isFile())throw new IOException("Invalid Debian archive member.");
                byte[] h=new byte[512];Cidata.ascii(h,0,filename);octal(h,100,8,0644);octal(h,108,8,0);octal(h,116,8,0);octal(h,124,12,length);octal(h,136,12,0);
                Arrays.fill(h,148,156,(byte)' ');h[156]='0';Cidata.ascii(h,257,"ustar");Cidata.ascii(h,263,"00");
                long sum=0;for(byte b:h)sum+=(b&255);octal(h,148,7,sum);h[155]=' ';
                out.write(h);
                try(InputStream in=new FileInputStream(f)){long actual=0;for(int n;(n=in.read(block))!=-1;){actual+=n;if(actual>length)throw new IOException("Debian package changed during assembly.");out.write(block,0,n);done+=n;progress.report(done,total);}if(actual!=length)throw new IOException("Debian package changed during assembly.");}
                out.write(new byte[(int)((512-length%512)%512)]);
            }
            out.write(new byte[1024]);out.getFD().sync();
        }
    }
}
