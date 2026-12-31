package su.accordcode.work;
import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Map;
public final class SeedSupportHashTest {
    static int checks;
    static void ok(boolean b){if(!b)throw new AssertionError("Seed support #"+checks);checks++;}
    public static void main(String[] args)throws Exception{
        String[] names={"bootstrap.py","harness.py"};
        Map<String,byte[]> assets=new HashMap<>();
        assets.put(names[0],"fixed".getBytes(StandardCharsets.UTF_8));
        assets.put(names[1],"old".getBytes(StandardCharsets.UTF_8));
        SeedSupportHash.Source source=name->new ByteArrayInputStream(assets.get(name));
        String old=SeedSupportHash.compute(names,source);
        ok(old.matches("[0-9a-f]{64}"));ok(!SeedSupportHash.changed(old,SeedSupportHash.compute(names,source)));
        ok(SeedSupportHash.changed(null,old));
        assets.put(names[1],"new".getBytes(StandardCharsets.UTF_8));
        ok(SeedSupportHash.changed(old,SeedSupportHash.compute(names,source)));
        assets.put(names[1],new byte[1024*1024+1]);
        try{SeedSupportHash.compute(names,source);throw new AssertionError("Oversized support accepted");}
        catch(IOException expected){checks++;}
        System.out.println("ANDROID_SEED_SUPPORT_HASH_TEST_OK "+checks);
    }
}
