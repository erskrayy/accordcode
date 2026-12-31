package su.accordcode.work;

import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;

/** Fingerprint the complete signed bootstrap support set, not just the engine. */
final class SeedSupportHash {
    interface Source {InputStream open(String name)throws IOException;}
    private SeedSupportHash(){}
    static String compute(String[] names,Source source)throws IOException{
        try{
            MessageDigest combined=MessageDigest.getInstance("SHA-256");
            byte[] buf=new byte[8192];
            for(String name:names){
                MessageDigest file=MessageDigest.getInstance("SHA-256");
                int total=0;
                try(InputStream in=source.open(name)){
                    for(int n;(n=in.read(buf))!=-1;){
                        total+=n;if(total>1024*1024)throw new IOException("Linux failed: bundled support exceeds size limit.");
                        file.update(buf,0,n);
                    }
                }
                combined.update(name.getBytes(StandardCharsets.US_ASCII));combined.update((byte)0);
                combined.update(file.digest());
            }
            return RuntimeFiles.hex(combined.digest());
        }catch(NoSuchAlgorithmException impossible){throw new IOException("Linux failed: SHA-256 unavailable.",impossible);}
    }
    static boolean changed(String seeded,String bundled){return !bundled.equals(seeded);}
}
