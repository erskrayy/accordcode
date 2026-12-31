package su.accordcode.work;
import java.util.Arrays;
public final class VmMemoryPolicyTest {
    static final long M=1024L*1024; static int checks;
    static void ok(boolean x){if(!x)throw new AssertionError("check "+checks);checks++;}
    public static void main(String[] a){
        ok(VmMemoryPolicy.automatic(2*1024*M)==768);ok(VmMemoryPolicy.automatic(4*1024*M)==1024);ok(VmMemoryPolicy.automatic(8*1024*M)==1536);
        ok(VmMemoryPolicy.maximumSafe(8*1024*M,6*1024*M,256*M)==4608);
        ok(VmMemoryPolicy.maximumSafe(12*1024*M,8*1024*M,512*M)==6144);
        ok(VmMemoryPolicy.maximumSafe(8*1024*M,1500*M,512*M)==0);
        ok(VmMemoryPolicy.maximumSafe(8*1024*M,5*1024*M,2*1024*M)==2048);
        ok(VmMemoryPolicy.maximumSafe(-1,1,0)==0);
        ok(Arrays.equals(VmMemoryPolicy.choices(0),new int[]{0}));
        ok(Arrays.equals(VmMemoryPolicy.choices(2048),new int[]{0,768,1024,1536,2048}));
        ok(VmMemoryPolicy.validChoice(0,0));ok(!VmMemoryPolicy.validChoice(4096,3072));ok(!VmMemoryPolicy.validChoice(-1,4096));ok(!VmMemoryPolicy.validChoice(2000,4096));ok(VmMemoryPolicy.validChoice(4096,4096));
        ok(VmMemoryPolicy.selected(0,8*1024*M,1024)==1024);
        ok(VmMemoryPolicy.selected(0,8*1024*M,0)==0);
        ok(VmMemoryPolicy.selected(2048,8*1024*M,1536)==0);
        ok(VmMemoryPolicy.selected(2048,8*1024*M,2048)==2048);
        System.out.println("VM_MEMORY_POLICY_TEST_OK "+checks);
    }
}
