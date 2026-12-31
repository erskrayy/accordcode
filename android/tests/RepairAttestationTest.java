package su.accordcode.work;
import java.io.IOException;
public final class RepairAttestationTest {
    public static void main(String[] a)throws Exception{
        String engine=String.join("",java.util.Collections.nCopies(64,"a")),bootstrap=String.join("",java.util.Collections.nCopies(64,"b"));
        RepairAttestation r=new RepairAttestation(engine,bootstrap),parsed=RepairAttestation.parse(r.encode());
        if(!parsed.engine.equals(engine)||!parsed.bootstrap.equals(bootstrap)||r.encode().length()!=130)throw new AssertionError();
        for(String bad:new String[]{"",engine,engine+"\n",engine+"\n"+bootstrap+"\nextra"}){
            try{RepairAttestation.parse(bad);throw new AssertionError();}catch(IOException expected){}
        }
        System.out.println("REPAIR_ATTESTATION_TEST_OK 5");
    }
}
