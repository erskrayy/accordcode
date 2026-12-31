package su.accordcode.work;
import java.io.IOException;

/** The stopped VM's verified seed may have been swapped just before Android
 * process death. Keep both expected support+engine hashes durable until health. */
final class RepairAttestation {
    final String engine,bootstrap;
    RepairAttestation(String engine,String bootstrap)throws IOException{
        if(engine==null||bootstrap==null||!engine.matches("[0-9a-f]{64}")||!bootstrap.matches("[0-9a-f]{64}"))throw new IOException("Linux failed: invalid pending bootstrap repair; existing disk preserved.");
        this.engine=engine;this.bootstrap=bootstrap;
    }
    String encode(){return engine+"\n"+bootstrap+"\n";}
    static RepairAttestation parse(String value)throws IOException{
        if(value==null||!value.matches("[0-9a-f]{64}\n[0-9a-f]{64}\n"))throw new IOException("Linux failed: invalid pending bootstrap repair; existing disk preserved.");
        return new RepairAttestation(value.substring(0,64),value.substring(65,129));
    }
}
