package su.accordcode.work;

import java.io.*;
import java.security.MessageDigest;
import java.util.*;

/** Re-read the seed's USTAR package closure against APK-pinned metadata. */
final class SeedPackageVerifier {
    static void verify(File archive,RuntimeManifest manifest,RuntimeFiles.Progress progress)throws Exception{
        Map<String,RuntimeManifest.Artifact> remaining=new HashMap<>();
        for(RuntimeManifest.Artifact p:manifest.packages)remaining.put(p.filename,p);
        long done=0;byte[] h=new byte[512],buffer=new byte[65536];
        try(InputStream in=new BufferedInputStream(new FileInputStream(archive))){
            for(int count=0;count<=manifest.packages.size();count++){
                RuntimeFiles.readFully(in,h,h.length);
                boolean zero=true;for(byte b:h)if(b!=0){zero=false;break;}
                if(zero){
                    RuntimeFiles.readFully(in,h,h.length);for(byte b:h)if(b!=0)throw invalid();
                    if(in.read()!=-1||!remaining.isEmpty())throw invalid();return;
                }
                String name=RuntimeFiles.field(h,0,100),magic=RuntimeFiles.field(h,257,6);RuntimeManifest.Artifact p=remaining.remove(name);
                if(p==null||h[156]!='0'||!"ustar".equals(magic)||!RuntimeFiles.field(h,345,155).isEmpty())throw invalid();
                long size,sum;
                try{size=Long.parseLong(RuntimeFiles.field(h,124,12),8);sum=Long.parseLong(RuntimeFiles.field(h,148,8),8);}catch(NumberFormatException e){throw invalid();}
                Arrays.fill(h,148,156,(byte)' ');long actual=0;for(byte b:h)actual+=(b&255);
                if(size!=p.size||sum!=actual)throw invalid();
                MessageDigest md=MessageDigest.getInstance("SHA-256");
                long left=size;
                while(left>0){int n=(int)Math.min(left,buffer.length);RuntimeFiles.readFully(in,buffer,n);md.update(buffer,0,n);left-=n;done+=n;progress.report(done,manifest.packageBytes);}
                if(!RuntimeFiles.hex(md.digest()).equals(p.hash))throw invalid();
                int pad=(int)((512-size%512)%512);RuntimeFiles.readFully(in,buffer,pad);for(int i=0;i<pad;i++)if(buffer[i]!=0)throw invalid();
            }
        }
        throw invalid();
    }
    private static IOException invalid(){return new IOException("Linux failed: existing offline package bundle did not match the APK's verified manifest; original disk and seed preserved.");}
}
