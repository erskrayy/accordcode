package su.accordcode.work;

import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.regex.*;

/** Optional, signed-APK private Debian template, built from the pinned
 * official base and matching engine. No network-supplied manifest. */
final class PreparedImage {
    static final String MANIFEST="embedded-guest/fast-image.manifest";
    static final String ASSET="embedded-guest/fast-image.qcow2";
    static final String PACKAGES="embedded-guest/fast-packages.tar";
    final String sha512;
    final long size;
    private PreparedImage(String hash,long bytes){sha512=hash;size=bytes;}
    static PreparedImage parse(InputStream input,String baseHash,String engineHash,long max)throws IOException{
        ByteArrayOutputStream buf=new ByteArrayOutputStream();
        byte[] block=new byte[256];
        for(int n;(n=input.read(block))!=-1;){
            if(buf.size()+n>2048)throw invalid();
            buf.write(block,0,n);
        }
        Matcher m=Pattern.compile("version=1\\nbase=([0-9a-f]{128})\\nengine=([0-9a-f]{64})\\nsha512=([0-9a-f]{128})\\nsize=([1-9][0-9]{0,10})\\n")
            .matcher(new String(buf.toByteArray(),StandardCharsets.US_ASCII));
        if(!m.matches()||!baseHash.equals(m.group(1))||!engineHash.equals(m.group(2)))throw invalid();
        try{
            long size=Long.parseLong(m.group(4));
            if(size<=0||size>max)throw invalid();
            return new PreparedImage(m.group(3),size);
        }catch(NumberFormatException e){throw invalid();}
    }
    private static IOException invalid(){return new IOException("Invalid bundled fast Linux image.");}
}
