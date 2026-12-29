package su.accordcode.work;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.*;
import java.util.regex.*;

/** Exact signed manager payload, independent of optional CLI downloads. */
final class HarnessSeed {
    static final String[] NAMES={"harness.py","harness_pty.py","harness.sha256"};
    static Map<String,Long> limits(){
        Map<String,Long> m=new LinkedHashMap<>();
        m.put(NAMES[0],65536L);m.put(NAMES[1],65536L);m.put(NAMES[2],4096L);return m;
    }
    static void verify(Map<String,File> inputs)throws IOException{
        File sums=inputs.get(NAMES[2]);
        if(sums==null||!sums.isFile()||sums.length()>4096)throw invalid();
        Matcher match=Pattern.compile("([0-9a-f]{64})  harness\\.py\\n([0-9a-f]{64})  harness_pty\\.py\\n")
            .matcher(new String(Files.readAllBytes(sums.toPath()),StandardCharsets.US_ASCII));
        if(!match.matches())throw invalid();
        for(int i=0;i<2;i++){
            File f=inputs.get(NAMES[i]);
            if(f==null||!f.isFile()||f.length()==0||f.length()>65536)throw invalid();
            try{if(!RuntimeFiles.digest(f,"SHA-256").equals(match.group(i+1)))throw invalid();}
            catch(Exception e){throw invalid();}
        }
    }
    private static IOException invalid(){return new IOException("Linux failed: bundled harness manager checksum mismatch; original disk preserved.");}
}
